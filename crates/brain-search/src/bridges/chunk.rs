//! The corpus bridge (DESIGN-v1 §8.5, §9): records reach the vector
//! space as chunk rows — the snippet text is inlined because it IS the
//! payload — and the chunks table is also the POSITIONAL index
//! (`chunk_index` + `breadcrumb`), so a hit knows where it sits and the
//! agent can navigate without blowing its context: `outline` to size a
//! section, `context` to bleed out around a snippet, `section` to read
//! one heading's chunks, plus `record` / `evidence` / `chain` for the
//! record itself.

use async_trait::async_trait;
use brain_core::chunk::TokenCounter;
use brain_core::record::Kind;
use brain_core::{ChunkRange, Pointer};
use brain_store::knowledge::ChunkText;
use brain_store::{ChunkHit, RecordRow, SearchSpec, ShadowEntry};
use serde_json::{json, Value};

use crate::bridge::{Bridge, FollowOpts, Found, Space};
use crate::bridges::budget::{chunks_within, fit, json_cost, prefix_within, DEFAULT_FOLLOW_BUDGET};
use crate::bridges::view::VIEW_KIND;
use crate::envelope::{
    bounded_lead_note, dedupe_leads, lead_cost, Envelope, Follow, Lead, Payload, MAX_BACKLINKS,
    MAX_TOPIC_NEIGHBORS,
};
use crate::error::{invalid, not_found, Result};
use crate::think::AttachedBrain;

pub struct ChunkBridge;

/// A hit lives for one query only. A page can fetch its backfill in two
/// Lance queries per partition, without retaining results across writes.
struct Match {
    hit: ChunkHit,
    page: std::sync::OnceLock<(RecordRow, usize)>,
}

impl Match {
    fn boxed(hit: ChunkHit) -> Box<Self> {
        Box::new(Self {
            hit,
            page: Default::default(),
        })
    }
}

pub(crate) async fn prepare_page(
    stores: &[AttachedBrain<'_>],
    candidates: &[(usize, &Found)],
) -> Result<()> {
    let mut pages = std::collections::BTreeMap::<usize, Vec<&Match>>::new();
    for &(i, found) in candidates {
        if let Some(m) = found.detail.downcast_ref::<Match>() {
            pages.entry(i).or_default().push(m);
        }
    }
    for (i, page) in pages {
        if page.len() < 2 {
            continue;
        }
        let ids: Vec<_> = page.iter().map(|m| m.hit.version_id.clone()).collect();
        let k = stores[i].knowledge;
        let (records, counts) =
            tokio::try_join!(k.fetch_records(&ids), k.version_chunk_counts(&ids))?;
        for record in records {
            if let Some(m) = page.iter().find(|m| m.hit.version_id == record.version_id) {
                let total = counts.get(&record.version_id).copied().unwrap_or_default();
                let _ = m.page.set((record, total));
            }
        }
    }
    Ok(())
}

pub const VIEWS: &[&str] = &[
    "context",
    "section",
    "outline",
    "record",
    "evidence",
    "chain",
    "backlinks",
];

/// `flagged_raw` from the kind's contract; unknown kinds (possible only in
/// hand-edited partitions) default to flagged.
pub(crate) fn kind_flagged_raw(kind: &str) -> bool {
    serde_json::from_value::<Kind>(Value::String(kind.to_string()))
        .map(|k| k.semantics().flagged_raw)
        .unwrap_or(true)
}

pub(crate) fn entity_of(pointer: &Pointer) -> Result<&str> {
    match pointer {
        Pointer::Record { entity, .. } | Pointer::Chunk { entity, .. } => Ok(entity),
        other => Err(invalid(format!(
            "the corpus bridge follows record and chunk pointers, not {}",
            other.source()
        ))),
    }
}

/// Resolve a pointer's entity to its live shadow entry.
pub(crate) fn resolve(brain: &AttachedBrain<'_>, entity: &str) -> Result<ShadowEntry> {
    brain
        .partition
        .resolve(entity)?
        .ok_or_else(|| not_found(format!("no record {entity:?} in brain {}", brain.brain)))
}

/// The kind of an entity's current version — `None` when the entity is
/// unknown (the bridge that follows it reports that loudly).
pub(crate) async fn current_kind(
    brain: &AttachedBrain<'_>,
    entity: &str,
) -> Result<Option<String>> {
    let Some(shadow) = brain.partition.resolve(entity)? else {
        return Ok(None);
    };
    Ok(brain
        .knowledge
        .fetch_records(std::slice::from_ref(&shadow.current_version_id))
        .await?
        .into_iter()
        .next()
        .map(|r| r.kind))
}

pub(crate) async fn current_record(
    brain: &AttachedBrain<'_>,
    shadow: &ShadowEntry,
) -> Result<RecordRow> {
    brain
        .knowledge
        .fetch_records(std::slice::from_ref(&shadow.current_version_id))
        .await?
        .into_iter()
        .next()
        .ok_or_else(|| not_found(format!("version {} vanished", shadow.current_version_id)))
}

fn chunk_json(brain: &AttachedBrain<'_>, entity: &str, c: &ChunkText) -> Value {
    json!({
        "ref": Pointer::chunk(brain.brain.clone(), entity, ChunkRange::single(c.chunk_index.max(0) as u32)).to_string(),
        "index": c.chunk_index,
        "breadcrumb": c.breadcrumb,
        "text": c.text,
    })
}

/// Emit `chunks` in order under the budget; returns (emitted, cost,
/// truncated_at_index_within_input).
fn page_chunks<'a>(
    chunks: impl Iterator<Item = &'a ChunkText>,
    budget: usize,
) -> (Vec<&'a ChunkText>, usize, bool) {
    let mut out = Vec::new();
    let mut spent = 0usize;
    for c in chunks {
        let cost = TokenCounter::count_accounted(&c.text) + 8;
        if spent + cost > budget && !out.is_empty() {
            return (out, spent, true);
        }
        spent += cost;
        out.push(c);
    }
    (out, spent, false)
}

/// Everything that cites a record, across `stores`: the records whose
/// current version links to it (the link index) and the ledger items that
/// reference it (`item_refs`). Seen from a `chunk`, the citations covering
/// it come first, tightest span first; the other records and the items then
/// take turns, so that neither kind crowds the other out of a capped list.
pub fn backlinks_of(
    stores: &[AttachedBrain<'_>],
    store_idx: usize,
    entity: &str,
    chunk: Option<u32>,
) -> Result<Vec<Lead>> {
    let own = &stores[store_idx];
    // Links, citations and item refs are persisted canonically: look them
    // up under the canonical spelling, hand out local pointers. An item
    // ref may also carry the local spelling it was written with.
    let canonical_ref = Pointer::record(own.canonical.clone(), entity).to_string();
    let spellings = [
        canonical_ref.clone(),
        Pointer::record(own.brain.clone(), entity).to_string(),
    ];
    let mut covering: Vec<(u32, Lead)> = Vec::new();
    let mut records = Vec::new();
    let mut items = Vec::new();
    for s in stores {
        for b in s.partition.backlinks_at(&canonical_ref, chunk)? {
            let target = Pointer::record(s.brain.clone(), &b.from_entity).to_string();
            let lead = |note: &str| Lead {
                kind: "backlink",
                target,
                note: bounded_lead_note(note),
            };
            match b.covers {
                Some((a, z)) => covering.push((z - a, lead(&format!("{} #{a}-{z}", b.rel)))),
                None => records.push(lead(&b.rel)),
            }
        }
        for id in s.partition.ledger().citing_items(&spellings)? {
            items.push(Lead {
                kind: "backlink",
                target: Pointer::item(s.brain.clone(), id).to_string(),
                note: "item ref".into(),
            });
        }
    }
    covering.sort_by_key(|(width, _)| *width);
    let mut back: Vec<Lead> = covering.into_iter().map(|(_, lead)| lead).collect();
    let (mut items, mut records) = (items.into_iter(), records.into_iter());
    loop {
        let turn = [items.next(), records.next()];
        if turn.iter().all(Option::is_none) {
            break;
        }
        back.extend(turn.into_iter().flatten());
    }
    Ok(dedupe_leads(back))
}

/// Leads from the derived indexes: outgoing links, backlinks, and
/// shared-topic neighbors — refs only; titles are one follow away. Every
/// ATTACHED partition's indexes are consulted: a record or item in brain B
/// that cites an A result is a lead the merged response must carry. Seen
/// from a `chunk`, the citations covering it come first (§8.5 ascent: a
/// snippet's own chapter summary leads, and its note names the span).
pub(crate) fn leads_for(
    stores: &[AttachedBrain<'_>],
    store_idx: usize,
    record: &RecordRow,
    chunk: Option<u32>,
) -> Result<Vec<Lead>> {
    let mut leads = Vec::new();
    for (rel, to_ref) in &record.links {
        leads.push(Lead {
            kind: "link",
            target: to_ref.clone(),
            note: rel.clone(),
        });
    }
    let self_ref = Pointer::record(stores[store_idx].brain.clone(), &record.entity_id).to_string();
    // Citations from EVERY attached brain are gathered before capping.
    let back = backlinks_of(stores, store_idx, &record.entity_id, chunk)?;
    leads.extend(back.into_iter().take(MAX_BACKLINKS));
    // Topic neighbors dedup by target BEFORE the cap: two shared topics
    // must not let one neighbor consume two slots.
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    'topics: for topic in &record.topics {
        for s in stores {
            for member in s.partition.topic_members(topic)? {
                let target = Pointer::record(s.brain.clone(), &member).to_string();
                if target == self_ref || seen.contains(&target) {
                    continue;
                }
                if seen.len() >= MAX_TOPIC_NEIGHBORS {
                    break 'topics;
                }
                seen.insert(target.clone());
                leads.push(Lead {
                    kind: "topic-neighbor",
                    target,
                    note: topic.clone(),
                });
            }
        }
    }
    Ok(leads)
}

/// The writer stamp stored on a version, as the value it encodes.
fn origin_value(origin: &str) -> Value {
    serde_json::from_str(origin).unwrap_or_else(|_| Value::String(origin.to_string()))
}

/// The `record` and `evidence` views: the current version, what it cites
/// and what cites it, under the budget. `record` adds the body and gives
/// the lists at most half of the budget, so a long body still arrives;
/// `evidence` pages the record's own citations (links, then evidence) from
/// `offset`.
async fn record_view(
    space: &Space<'_>,
    brain_idx: usize,
    record_ptr: &Pointer,
    shadow: &ShadowEntry,
    with_body: bool,
    opts: &FollowOpts,
) -> Result<Value> {
    let brain = &space.stores[brain_idx];
    let rec = current_record(brain, shadow).await?;
    let budget = opts.budget_tokens.unwrap_or(DEFAULT_FOLLOW_BUDGET).max(1);
    let query: Option<Value> = rec
        .query
        .as_deref()
        .map(|q| serde_json::from_str(q).unwrap_or(Value::Null));
    // The reason and a view's query are returned whole.
    let mut cost = rec
        .reason
        .as_deref()
        .map_or(0, TokenCounter::count_accounted)
        + query.as_ref().map_or(0, json_cost);
    let list_room = if with_body { budget / 2 } else { budget }.saturating_sub(cost);

    let back = backlinks_of(space.stores, brain_idx, &shadow.entity_id, None)?;
    let first = &back[..back.len().min(MAX_BACKLINKS)];
    let (back_shown, spent) = fit(first, list_room, false, lead_cost);
    cost += spent;

    let links: Vec<Value> = rec.links.iter().map(|link| json!(link)).collect();
    let evidence: Vec<Value> = serde_json::from_str(&rec.evidence).unwrap_or_default();
    let offset = if with_body { 0 } else { opts.offset };
    let citations: Vec<&Value> = links.iter().chain(&evidence).skip(offset).collect();
    // A page without a body must advance even when one entry is over budget.
    let (cited, cited_cost) = fit(
        &citations,
        list_room.saturating_sub(spent),
        !with_body,
        |entry| json_cost(entry),
    );
    cost += cited_cost;
    let next_citation = (cited.len() < citations.len()).then_some(offset + cited.len());
    let links_shown: Vec<&Value> = links.iter().skip(offset).take(cited.len()).collect();
    let evidence_shown: Vec<&Value> = evidence
        .iter()
        .skip(offset.saturating_sub(links.len()))
        .take(cited.len() - links_shown.len())
        .collect();

    let mut out = json!({
        "ref": record_ptr.to_string(),
        "title": rec.title,
        "kind": rec.kind,
        "tier": rec.tier,
        "topics": rec.topics,
        "tags": rec.tags,
        "confidence": rec.confidence,
        "needs_evidence": rec.needs_evidence,
        "rev": rec.rev,
        "created_at": rec.created_at,
        "reason": rec.reason,
        "tombstoned": shadow.tombstoned,
        "links": links_shown,
        "links_total": links.len(),
        "evidence": evidence_shown,
        "evidence_total": evidence.len(),
        "backlinks": back_shown,
        "backlinks_total": back.len(),
    });
    if back_shown.len() < back.len() {
        // Where the `backlinks` view resumes.
        out["backlinks_next_offset"] = json!(back_shown.len());
    }
    if shadow.tombstoned {
        out["forgotten"] = json!({
            "reason": rec.reason,
            "at": rec.created_at,
            "origin": origin_value(&rec.origin),
        });
    }
    if let Some(query) = query {
        out["query"] = query;
    }
    let mut truncated = next_citation.is_some();
    if with_body {
        // A tombstone does not repeat the body; history holds it.
        let full = if rec.tombstone && rec.body.is_empty() {
            brain
                .knowledge
                .entity_versions(&shadow.entity_id)
                .await?
                .into_iter()
                .rev()
                .find(|r| !r.tombstone)
                .map(|r| r.body)
                .unwrap_or_default()
        } else {
            rec.body.clone()
        };
        let body = prefix_within(&full, budget.saturating_sub(cost));
        cost += TokenCounter::count_accounted(body);
        out["body"] = json!(body);
        out["next"] = Value::Null;
        if body.len() < full.len() {
            truncated = true;
            // The rest is read in chunks. A forgotten record has none, and
            // a view record's pointers follow to its query's result: both
            // are read whole under a larger budget.
            let chunks = if rec.kind == VIEW_KIND {
                Vec::new()
            } else {
                brain
                    .knowledge
                    .version_chunks(&shadow.current_version_id)
                    .await?
            };
            if let Some(last) = chunks.len().checked_sub(1) {
                let from = chunks_within(body, &chunks).min(last);
                out["next"] = json!(Pointer::chunk(
                    brain.brain.clone(),
                    entity_of(record_ptr)?,
                    ChunkRange::span(from as u32, last as u32),
                )
                .to_string());
            }
        }
        if let Some(next) = next_citation {
            out["citations_next_offset"] = json!(next);
        }
    } else {
        out["next_offset"] = json!(next_citation);
    }
    out["truncated"] = json!(truncated);
    out["cost"] = json!(cost);
    Ok(out)
}

/// The `backlinks` view: the full citing set, paged from `offset`.
fn backlinks_view(
    space: &Space<'_>,
    brain_idx: usize,
    record_ptr: &Pointer,
    shadow: &ShadowEntry,
    opts: &FollowOpts,
) -> Result<Value> {
    let budget = opts.budget_tokens.unwrap_or(DEFAULT_FOLLOW_BUDGET).max(1);
    let back = backlinks_of(space.stores, brain_idx, &shadow.entity_id, None)?;
    let rest = &back[opts.offset.min(back.len())..];
    let (shown, cost) = fit(rest, budget, true, lead_cost);
    let next_offset = (shown.len() < rest.len()).then_some(opts.offset + shown.len());
    Ok(json!({
        "ref": record_ptr.to_string(),
        "tombstoned": shadow.tombstoned,
        "backlinks": shown,
        "backlinks_total": back.len(),
        "searched": space.stores.iter().map(|s| s.brain.to_string()).collect::<Vec<_>>(),
        "cost": cost,
        "truncated": next_offset.is_some(),
        "next_offset": next_offset,
    }))
}

#[async_trait]
impl Bridge for ChunkBridge {
    fn views(&self) -> &'static [&'static str] {
        VIEWS
    }

    async fn find(
        &self,
        brain: &AttachedBrain<'_>,
        query_dense: &[f32],
        spec: &SearchSpec,
    ) -> Result<Vec<Found>> {
        // A `where` selects rows, and view descriptors belong to the view
        // bridge: the two bridges share the chunks table without finding
        // the same row twice.
        if spec.rows.is_some() || spec.kind.as_deref() == Some(VIEW_KIND) {
            return Ok(vec![]);
        }
        let spec = SearchSpec {
            k: spec.k.max(1),
            window_floor: brain.window_floor.clone(),
            exclude_kind: Some(VIEW_KIND.to_string()),
            ..spec.clone()
        };
        let mut out = Vec::new();
        for mut hit in brain.knowledge.search_chunks(query_dense, &spec).await? {
            // Residual shadow filter: only the crash window between a
            // records append and its chunk delete can put a stale or
            // tombstoned version here (§8).
            match brain.partition.resolve(&hit.entity_id)? {
                Some(s) if !s.tombstoned && s.current_version_id == hit.version_id => {}
                _ => continue,
            }
            out.push(Found {
                pointer: Pointer::chunk(
                    brain.brain.clone(),
                    &hit.entity_id,
                    ChunkRange::single(hit.chunk_index.max(0) as u32),
                ),
                distance: hit.distance,
                matrix: hit
                    .colbert
                    .take()
                    .map(|b| (b, hit.colbert_tokens.max(0) as usize)),
                at: hit.created_at.clone(),
                sparse: None,
                group: hit.entity_id.clone(),
                detail: Match::boxed(hit),
            });
        }
        Ok(out)
    }

    async fn find_lexical(
        &self,
        brain: &AttachedBrain<'_>,
        query: &str,
        spec: &SearchSpec,
    ) -> Result<Vec<Found>> {
        if spec.rows.is_some() || spec.kind.as_deref() == Some(VIEW_KIND) {
            return Ok(vec![]);
        }
        if crate::sparse::tokenize(query).is_empty() {
            return Ok(vec![]);
        }
        let spec = SearchSpec {
            k: spec.k.max(1),
            window_floor: brain.window_floor.clone(),
            exclude_kind: Some(VIEW_KIND.to_string()),
            ..spec.clone()
        };
        let raw_hits = brain.knowledge.scan_chunks_lexical(&spec).await?;
        // Filter superseded and tombstoned versions BEFORE BM25 ranking and
        // top-k truncation so dead revisions never crowd out live chunks.
        let mut live_cache: std::collections::HashMap<String, Option<String>> =
            std::collections::HashMap::new();
        let mut hits = Vec::with_capacity(raw_hits.len());
        for hit in raw_hits {
            let current = match live_cache.get(&hit.entity_id) {
                Some(cached) => cached.clone(),
                None => {
                    let resolved = brain
                        .partition
                        .resolve(&hit.entity_id)?
                        .filter(|s| !s.tombstoned)
                        .map(|s| s.current_version_id);
                    live_cache.insert(hit.entity_id.clone(), resolved.clone());
                    resolved
                }
            };
            if current.as_deref() == Some(hit.version_id.as_str()) {
                hits.push(hit);
            }
        }
        // Sparse document = breadcrumb + chunk text (M4-consistent surface;
        // title is not stored on chunk rows).
        let docs: Vec<String> = hits
            .iter()
            .map(|h| format!("{} {}", h.breadcrumb, h.text))
            .collect();
        let scores = crate::sparse::bm25_scores(query, &docs);
        let mut scored: Vec<(f32, brain_store::ChunkHit)> = hits
            .into_iter()
            .zip(scores)
            .filter_map(|(h, s)| s.map(|v| (v, h)))
            .collect();
        scored.sort_by(|a, b| b.0.total_cmp(&a.0));
        scored.truncate(spec.k.max(1));
        let keys: Vec<(String, i32)> = scored
            .iter()
            .filter(|(_, h)| h.colbert_tokens > 0)
            .map(|(_, h)| (h.version_id.clone(), h.chunk_index))
            .collect();
        let mut matrices = brain.knowledge.fetch_chunk_colbert(&keys).await?;
        let mut out = Vec::with_capacity(scored.len());
        for (score, mut hit) in scored {
            hit.colbert = matrices.remove(&(hit.version_id.clone(), hit.chunk_index));
            out.push(Found {
                pointer: Pointer::chunk(
                    brain.brain.clone(),
                    &hit.entity_id,
                    ChunkRange::single(hit.chunk_index.max(0) as u32),
                ),
                distance: hit.distance,
                matrix: hit
                    .colbert
                    .take()
                    .map(|b| (b, hit.colbert_tokens.max(0) as usize)),
                at: hit.created_at.clone(),
                sparse: Some(score),
                group: hit.entity_id.clone(),
                detail: Match::boxed(hit),
            });
        }
        Ok(out)
    }

    fn priors(&self, brain: &AttachedBrain<'_>, found: &Found) -> Result<(f32, f32)> {
        let hit = &found
            .detail
            .downcast_ref::<Match>()
            .expect("corpus match")
            .hit;
        Ok((hit.confidence, brain.partition.utility(&hit.entity_id)?))
    }

    async fn assemble(
        &self,
        space: &Space<'_>,
        brain_idx: usize,
        found: &Found,
        score: f32,
    ) -> Result<Option<Envelope>> {
        let stores = space.stores;
        let store = &stores[brain_idx];
        let m = found.detail.downcast_ref::<Match>().expect("corpus match");
        let hit = &m.hit;
        let single;
        let (record, total) = if let Some(pair) = m.page.get() {
            pair
        } else {
            let (records, total) = tokio::try_join!(
                store
                    .knowledge
                    .fetch_records(std::slice::from_ref(&hit.version_id)),
                store.knowledge.version_chunk_count(&hit.version_id),
            )?;
            let Some(record) = records.into_iter().next() else {
                return Ok(None);
            };
            single = (record, total);
            &single
        };
        // A version remains in append-only history after replacement. Check
        // the live pointer again after the last asynchronous source read.
        if !store
            .partition
            .resolve(&hit.entity_id)?
            .is_some_and(|s| !s.tombstoned && s.current_version_id == hit.version_id)
        {
            return Ok(None);
        }
        // Prev/next chunk addresses so a step needs no second lookup.
        let index = hit.chunk_index.max(0) as u32;
        let mut leads = leads_for(stores, brain_idx, record, Some(index))?;
        // Exact single-chunk spans, never focus pointers: following a
        // lead must land on that chunk, not re-expand neighbors.
        if index > 0 {
            leads.push(Lead {
                kind: "prev",
                target: Pointer::chunk(
                    store.brain.clone(),
                    &record.entity_id,
                    ChunkRange::span(index - 1, index - 1),
                )
                .to_string(),
                note: String::new(),
            });
        }
        if index as usize + 1 < *total {
            leads.push(Lead {
                kind: "next",
                target: Pointer::chunk(
                    store.brain.clone(),
                    &record.entity_id,
                    ChunkRange::span(index + 1, index + 1),
                )
                .to_string(),
                note: String::new(),
            });
        }
        let record_ptr = Pointer::record(store.brain.clone(), &record.entity_id);
        Ok(Some(Envelope {
            pointer: found.pointer.clone(),
            brain: store.brain.clone(),
            answered_by: "semantic",
            score,
            cost: 0,
            excerpt: hit.text.clone(),
            follow: Follow {
                pointer: found.pointer.clone(),
                views: VIEWS.to_vec(),
            },
            leads,
            payload: Payload::Chunk {
                record: record_ptr,
                title: record.title.clone(),
                kind: record.kind.clone(),
                topics: record.topics.clone(),
                confidence: record.confidence,
                stale: false,
                raw: kind_flagged_raw(&record.kind),
                needs_evidence: record.needs_evidence,
                breadcrumb: hit.breadcrumb.clone(),
                chunk_index: index as usize,
            },
        }))
    }

    async fn follow(
        &self,
        space: &Space<'_>,
        brain_idx: usize,
        pointer: &Pointer,
        view: Option<&str>,
        opts: &FollowOpts,
    ) -> Result<Value> {
        let brain = &space.stores[brain_idx];
        let entity = entity_of(pointer)?;
        let shadow = resolve(brain, entity)?;
        let record_ptr = Pointer::record(brain.brain.clone(), entity);
        // A chunk pointer defaults to its neighborhood; a record pointer
        // to the record.
        let view = view.unwrap_or(match pointer {
            Pointer::Chunk { .. } => "context",
            _ => "record",
        });
        let budget = opts.budget_tokens.unwrap_or(DEFAULT_FOLLOW_BUDGET).max(1);
        match view {
            "record" | "evidence" => {
                record_view(
                    space,
                    brain_idx,
                    &record_ptr,
                    &shadow,
                    view == "record",
                    opts,
                )
                .await
            }
            "backlinks" => backlinks_view(space, brain_idx, &record_ptr, &shadow, opts),
            "chain" => {
                // Full version history from the append-only records table,
                // with M9 derived validity intervals per version, each
                // saying what it was called, why it exists and who wrote it.
                let rows = brain.knowledge.entity_versions(&shadow.entity_id).await?;
                let events: Vec<brain_core::VersionEvent> = rows
                    .iter()
                    .filter_map(|r| {
                        chrono::DateTime::parse_from_rfc3339(&r.created_at)
                            .ok()
                            .map(|t| brain_core::VersionEvent {
                                version_id: r.version_id.clone(),
                                rev: r.rev,
                                created_at: t.with_timezone(&chrono::Utc),
                                tombstone: r.tombstone,
                            })
                    })
                    .collect();
                let by_version: std::collections::HashMap<&str, &RecordRow> =
                    rows.iter().map(|r| (r.version_id.as_str(), r)).collect();
                let intervals = brain_core::derive_validity(events);
                let versions: Vec<Value> = intervals
                    .iter()
                    .map(|i| {
                        let row = by_version.get(i.version_id.as_str());
                        json!({
                            "version_id": i.version_id,
                            "rev": i.rev,
                            "title": row.map(|r| &r.title),
                            "reason": row.and_then(|r| r.reason.as_ref()),
                            "origin": row.map(|r| origin_value(&r.origin)),
                            "tombstone": i.tombstone,
                            "valid_from": i.valid_from.to_rfc3339(),
                            "valid_to": i.valid_to.map(|t| t.to_rfc3339()),
                            "current": i.version_id == shadow.current_version_id && !shadow.tombstoned,
                        })
                    })
                    .collect();
                let rest = &versions[opts.offset.min(versions.len())..];
                let (shown, cost) = fit(rest, budget, true, json_cost);
                let next_offset = (shown.len() < rest.len()).then_some(opts.offset + shown.len());
                Ok(json!({
                    "ref": record_ptr.to_string(),
                    "current_rev": shadow.current_rev,
                    "tombstoned": shadow.tombstoned,
                    "versions": shown,
                    "versions_total": versions.len(),
                    "cost": cost,
                    "truncated": next_offset.is_some(),
                    "next_offset": next_offset,
                }))
            }
            "outline" => {
                // The breadcrumb tree in document order with chunk ranges
                // and token counts, no bodies — size a section before
                // asking for it.
                let chunks = brain
                    .knowledge
                    .version_chunks(&shadow.current_version_id)
                    .await?;
                let mut sections: Vec<Value> = Vec::new();
                let mut total_tokens = 0usize;
                for c in &chunks {
                    let tokens = TokenCounter::count_accounted(&c.text);
                    total_tokens += tokens;
                    match sections
                        .last_mut()
                        .filter(|s| s["breadcrumb"] == c.breadcrumb)
                    {
                        Some(s) => {
                            s["end"] = json!(c.chunk_index);
                            s["chunks"] = json!(s["chunks"].as_u64().unwrap_or(0) + 1);
                            s["tokens"] = json!(s["tokens"].as_u64().unwrap_or(0) + tokens as u64);
                        }
                        None => sections.push(json!({
                            "breadcrumb": c.breadcrumb,
                            "start": c.chunk_index,
                            "end": c.chunk_index,
                            "chunks": 1,
                            "tokens": tokens,
                        })),
                    }
                }
                for s in &mut sections {
                    let (a, b) = (
                        s["start"].as_i64().unwrap_or(0),
                        s["end"].as_i64().unwrap_or(0),
                    );
                    s["ref"] = json!(Pointer::chunk(
                        brain.brain.clone(),
                        entity,
                        ChunkRange::span(a.max(0) as u32, b.max(0) as u32)
                    )
                    .to_string());
                }
                // The outline itself is budgeted (§8.5): a record with
                // hundreds of headings pages like everything else, with
                // the response's own cost and an advancing cursor.
                let total_sections = sections.len();
                let mut shown: Vec<Value> = Vec::new();
                let mut cost = 0usize;
                let mut truncated = false;
                for s in sections.into_iter().skip(opts.offset) {
                    let entry_cost =
                        TokenCounter::count_accounted(s["breadcrumb"].as_str().unwrap_or("")) + 12;
                    if cost + entry_cost > budget && !shown.is_empty() {
                        truncated = true;
                        break;
                    }
                    cost += entry_cost;
                    shown.push(s);
                }
                let next_offset = truncated.then_some(opts.offset + shown.len());
                Ok(json!({
                    "ref": record_ptr.to_string(),
                    "chunks": chunks.len(),
                    "document_tokens": total_tokens,
                    "sections": shown,
                    "sections_total": total_sections,
                    "cost": cost,
                    "truncated": truncated,
                    "next_offset": next_offset,
                }))
            }
            "context" => {
                // The chunk ± before/after neighbors (or an explicit range)
                // in document order, under the budget, with the address to
                // continue from.
                let Pointer::Chunk { range, .. } = pointer else {
                    return Err(invalid(
                        "context needs a chunk pointer (brain:entity#n or #a-b); pass one from a hit's ref",
                    ));
                };
                let chunks = brain
                    .knowledge
                    .version_chunks(&shadow.current_version_id)
                    .await?;
                let total = chunks.len() as u32;
                if total == 0 || range.start >= total {
                    return Err(not_found(format!(
                        "chunk {} is out of range: record has {total} chunks",
                        range.start
                    )));
                }
                let (start, end) = if !range.exact {
                    (
                        range.start.saturating_sub(opts.before as u32),
                        range.start.saturating_add(opts.after as u32).min(total - 1),
                    )
                } else {
                    (range.start, range.end.min(total - 1))
                };
                let window = chunks.iter().filter(|c| {
                    (c.chunk_index.max(0) as u32) >= start && (c.chunk_index.max(0) as u32) <= end
                });
                let (shown, cost, truncated) = page_chunks(window, budget);
                let last = shown.last().map(|c| c.chunk_index.max(0) as u32);
                // Continuations are RANGE pointers, which are exact: a
                // single-chunk pointer would re-apply `before`/`after` on
                // follow and, under a small budget, walk backwards forever.
                // Truncated: the unread remainder of this window. Complete:
                // the next stretch of the same width.
                let span = end.saturating_sub(start);
                let range_ptr = |a: u32, b: u32| {
                    Pointer::chunk(brain.brain.clone(), entity, ChunkRange::span(a, b)).to_string()
                };
                let next = match last {
                    Some(l) if truncated && l < end => Some(range_ptr(l + 1, end)),
                    Some(_) if end + 1 < total => {
                        Some(range_ptr(end + 1, (end + 1 + span).min(total - 1)))
                    }
                    _ => None,
                };
                let prev =
                    (start > 0).then(|| range_ptr(start.saturating_sub(1 + span), start - 1));
                Ok(json!({
                    "ref": pointer.to_string(),
                    "record": record_ptr.to_string(),
                    "focus": range.start,
                    "shown": { "start": start, "end": last.unwrap_or(start) },
                    "total": total,
                    "chunks": shown.iter().map(|c| chunk_json(brain, entity, c)).collect::<Vec<_>>(),
                    "cost": cost,
                    "truncated": truncated,
                    "prev": prev,
                    "next": next,
                }))
            }
            "section" => {
                // Every chunk under one breadcrumb (substring match, as v0),
                // cursor-paged under the budget, with the omitted sections
                // named so a partial window is never mistaken for the whole.
                let Some(section) = opts.section.as_deref() else {
                    return Err(invalid(
                        "section needs a `section` (a breadcrumb substring)",
                    ));
                };
                let chunks = brain
                    .knowledge
                    .version_chunks(&shadow.current_version_id)
                    .await?;
                let matching: Vec<&ChunkText> = chunks
                    .iter()
                    .filter(|c| c.breadcrumb.contains(section))
                    .collect();
                if matching.is_empty() {
                    let known: Vec<&str> = {
                        let mut v: Vec<&str> =
                            chunks.iter().map(|c| c.breadcrumb.as_str()).collect();
                        v.dedup();
                        v
                    };
                    return Err(not_found(format!(
                        "no section matching {section:?}; sections: {known:?}"
                    )));
                }
                let (shown, cost, truncated) =
                    page_chunks(matching.iter().skip(opts.offset).copied(), budget);
                let shown_idx: std::collections::BTreeSet<i32> =
                    shown.iter().map(|c| c.chunk_index).collect();
                let mut omitted: Vec<&str> = Vec::new();
                for c in &chunks {
                    if !shown_idx.contains(&c.chunk_index)
                        && !omitted.contains(&c.breadcrumb.as_str())
                    {
                        omitted.push(&c.breadcrumb);
                    }
                }
                let next_offset = truncated.then_some(opts.offset + shown.len());
                Ok(json!({
                    "ref": record_ptr.to_string(),
                    "section": section,
                    "chunks": shown.iter().map(|c| chunk_json(brain, entity, c)).collect::<Vec<_>>(),
                    "chunks_shown": shown.len(),
                    "chunks_matching": matching.len(),
                    "chunks_total": chunks.len(),
                    "cost": cost,
                    "truncated": truncated,
                    "next_offset": next_offset,
                    "omitted": omitted,
                }))
            }
            other => Err(invalid(format!(
                "unknown view {other:?}: expected {}",
                VIEWS.join(" | ")
            ))),
        }
    }
}
