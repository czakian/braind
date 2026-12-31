//! The row bridge (DESIGN-v1 §6, §9): SQL rows reach the vector space
//! through a projection of their stable fields; the LIVE row answers at
//! assembly and on follow. Nothing exact is ever read from the index.
//! Two exact surfaces sit behind one pointer shape: the ledger
//! (`items:<id>`) and declared collections (`<collection>:<key>`).

use async_trait::async_trait;
use brain_core::Pointer;
use brain_store::collections::{EVENTS, ITEMS};
use brain_store::{SearchSpec, StateHit, StoreError};
use serde_json::{json, Value};

use crate::bridge::{Bridge, FollowOpts, Found, Space};
use crate::bridges::budget::{bound_row, DEFAULT_FOLLOW_BUDGET};
use crate::envelope::{Envelope, Follow, Lead, Payload, MAX_BACKLINKS};
use crate::error::{invalid, not_found, Result};
use crate::hash::content_hash;
use crate::think::AttachedBrain;

/// Largest selection pushed into the projection search as an `IN`
/// prefilter; a larger one is ranked by a full scan of the projections,
/// filtered to the selection — never cut to a subset before ranking.
pub const PREFILTER_MAX: usize = 1000;

pub struct RowBridge;

/// The best `k` projections among `selected` rows, by distance: a selection
/// up to `prefilter_max` is pushed into the search as an `IN` prefilter; a
/// larger one is ranked by a full scan filtered to it — the same answer,
/// never a subset cut before ranking.
pub(crate) async fn rank_within(
    knowledge: &brain_store::Knowledge,
    query_dense: &[f32],
    selected: &[String],
    k: usize,
    prefilter_max: usize,
) -> Result<Vec<StateHit>> {
    if selected.len() <= prefilter_max {
        return Ok(knowledge
            .search_state(query_dense, k, Some(selected))
            .await?);
    }
    let keep: std::collections::HashSet<&str> = selected.iter().map(String::as_str).collect();
    let all = knowledge.state_count().await?;
    Ok(knowledge
        .search_state(query_dense, all, None)
        .await?
        .into_iter()
        .filter(|h| keep.contains(h.row_ref.as_str()))
        .take(k)
        .collect())
}

/// How a row candidate was found: through its projection (the vector
/// space found it) or selected exactly by `where` (no embedding involved).
pub enum RowFound {
    Projected(StateHit),
    Exact,
}

impl RowFound {
    /// A row selected exactly — `think {where}` without a query.
    pub fn exact(pointer: Pointer, updated_at: String) -> Found {
        Found {
            group: pointer.row_ref().unwrap_or_default(),
            pointer,
            distance: 0.0,
            matrix: None,
            at: updated_at,
            sparse: None,
            detail: Box::new(RowFound::Exact),
        }
    }
}

pub const VIEWS: &[&str] = &["row"];

/// What a row pointer resolved to, live.
struct LiveRow {
    title: String,
    /// The text the projection embedded — compared to the stored hash.
    projected_text: Option<String>,
    /// The payload: the row minus the projected text (the excerpt
    /// carries it; duplicating it would undercount the budget).
    row: Value,
    /// The full follow answer.
    detail: Value,
}

fn item_id(key: &str) -> Result<i64> {
    key.parse::<i64>()
        .map_err(|_| invalid(format!("row key {key:?} is not an item id")))
}

/// Resolve a row pointer against the exact plane. `Ok(None)` = the row
/// is gone (dropped from a page); errors are caller mistakes.
fn live_row(brain: &AttachedBrain<'_>, pointer: &Pointer) -> Result<Option<LiveRow>> {
    let Pointer::Row {
        collection, key, ..
    } = pointer
    else {
        return Err(invalid(format!(
            "the row bridge follows row pointers, not {}",
            pointer.source()
        )));
    };
    if collection == ITEMS {
        let id = item_id(key)?;
        let detail = match brain.partition.ledger().get(id) {
            Ok(d) => d,
            Err(StoreError::ItemNotFound(_)) => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let item = &detail.item;
        // The excerpt carries the projected text (title, description) and
        // the payload the title: the inline row carries the rest.
        let mut row = serde_json::to_value(item).unwrap_or(Value::Null);
        if let Some(obj) = row.as_object_mut() {
            obj.remove("description");
            obj.remove("title");
        }
        let projected_text = Some(item.projection_text());
        let mut full = serde_json::to_value(&detail).unwrap_or(Value::Null);
        full["ref"] = json!(pointer.to_string());
        return Ok(Some(LiveRow {
            title: item.title.clone(),
            projected_text,
            row,
            detail: full,
        }));
    }
    if collection == EVENTS {
        // E4: a bus event (`space:events:<ulid>`) — read live-then-
        // archive through Bus::get. Events are never projected, so
        // there is no projected text: this arm only ever answers a
        // FOLLOW (or an exact selection), never a search candidate.
        // A miss falls through to the collections path below, where a
        // grandfathered pre-v4 `events` document with this key still
        // owns its pointer (bus and legacy keys can never collide).
        if let Some(event) = brain.partition.bus().get(key)? {
            let mut detail = serde_json::to_value(&event).unwrap_or(Value::Null);
            detail["ref"] = json!(pointer.to_string());
            // The inline row carries the envelope fields; the body is
            // the excerpt-sized part and stays out of the row payload.
            let mut row = detail.clone();
            if let Some(obj) = row.as_object_mut() {
                obj.remove("body");
                obj.remove("ref");
            }
            let title = event
                .body
                .lines()
                .next()
                .filter(|l| !l.is_empty())
                .map(|l| l.chars().take(80).collect::<String>())
                .unwrap_or_else(|| event.event_id.clone());
            return Ok(Some(LiveRow {
                title,
                projected_text: None,
                row,
                detail,
            }));
        }
    }
    let collections = brain.partition.collections();
    let Some((schema, _)) = collections.schema(collection)? else {
        return Err(not_found(format!(
            "no collection {collection:?} in brain {}",
            brain.brain
        )));
    };
    let Some(doc) = collections.get(collection, key)? else {
        return Ok(None);
    };
    let projected_text = schema.projection_text(&doc.body);
    // The excerpt carries the projected fields; the inline row carries the
    // rest — never both (the budget counts each once).
    let mut row = doc.body.clone();
    if let Some(obj) = row.as_object_mut() {
        for f in schema.fields.iter().filter(|f| f.project) {
            obj.remove(&f.name);
        }
    }
    let title = doc
        .body
        .get("title")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| doc.key.clone());
    let mut detail = serde_json::to_value(&doc).unwrap_or(Value::Null);
    detail["ref"] = json!(pointer.to_string());
    Ok(Some(LiveRow {
        title,
        projected_text,
        row,
        detail,
    }))
}

/// Records that cite this row (`record` evidence, §8.3), across every
/// attached brain — the ascent from exact state to the knowledge about it.
/// Citations are persisted canonically, so the row is looked up under its
/// brain's canonical name.
fn row_backlinks(stores: &[AttachedBrain<'_>], store: usize, row: &Pointer) -> Result<Vec<Lead>> {
    let target = row
        .clone()
        .with_brain(stores[store].canonical.clone())
        .to_string();
    let mut leads = Vec::new();
    'outer: for s in stores {
        for (from_entity, rel) in s.partition.backlinks(&target)? {
            if leads.len() >= MAX_BACKLINKS {
                break 'outer;
            }
            leads.push(Lead {
                kind: "backlink",
                target: Pointer::record(s.brain.clone(), &from_entity).to_string(),
                note: rel,
            });
        }
    }
    Ok(leads)
}

#[async_trait]
impl Bridge for RowBridge {
    fn views(&self) -> &'static [&'static str] {
        VIEWS
    }

    async fn find(
        &self,
        brain: &AttachedBrain<'_>,
        query_dense: &[f32],
        spec: &SearchSpec,
    ) -> Result<Vec<Found>> {
        // Rows carry none of the record vocabulary (kind, topics, tags,
        // confidence): a query that filters on any of it is asking for
        // records only, and a row would violate the filter it passed.
        let record_filters_active = spec.kind.is_some()
            || !spec.topics.is_empty()
            || !spec.tags.is_empty()
            || spec.min_confidence.is_some();
        if record_filters_active {
            return Ok(vec![]);
        }
        // Rows compete for the pool on the same terms as records, up to
        // its size. A `where` narrows the SQL side BEFORE it joins the
        // pool: the projection search ranks only the selected rows (§8.3)
        // — all of them, however many.
        let hits = match &spec.rows {
            None => {
                brain
                    .knowledge
                    .search_state(query_dense, spec.k, None)
                    .await?
            }
            Some(q) => {
                let Some(rows) = brain.partition.select_rows(q, None)? else {
                    return Ok(vec![]);
                };
                let selected: Vec<String> = rows.into_iter().map(|m| m.row_ref).collect();
                rank_within(
                    brain.knowledge,
                    query_dense,
                    &selected,
                    spec.k,
                    PREFILTER_MAX,
                )
                .await?
            }
        };
        let mut out = Vec::new();
        for hit in hits {
            let Ok(pointer) = Pointer::from_row_ref(brain.brain.clone(), &hit.row_ref) else {
                tracing::warn!(row_ref = %hit.row_ref, "skipping projection with an unparseable row_ref");
                continue;
            };
            out.push(Found {
                pointer,
                distance: hit.distance,
                matrix: hit
                    .colbert
                    .clone()
                    .map(|b| (b, hit.colbert_tokens.max(0) as usize)),
                at: hit.embedded_at.clone(),
                sparse: None,
                group: hit.row_ref.clone(),
                detail: Box::new(RowFound::Projected(hit)),
            });
        }
        Ok(out)
    }

    fn priors(&self, _brain: &AttachedBrain<'_>, _found: &Found) -> Result<(f32, f32)> {
        // Rows carry no confidence/feedback machinery; they compete on
        // semantic match + freshness alone.
        Ok((1.0, 0.0))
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
        let how = found
            .detail
            .downcast_ref::<RowFound>()
            .expect("row bridge detail is a RowFound");
        let Pointer::Row {
            collection, key, ..
        } = &found.pointer
        else {
            return Ok(None);
        };
        // The projection FOUND it; the LIVE row answers (§6). A deleted
        // row just drops out of the page; a pointer that no longer
        // parses as a row of this brain does too.
        let live = match live_row(store, &found.pointer) {
            Ok(Some(live)) => live,
            Ok(None)
            | Err(crate::SearchError::NotFound(_))
            | Err(crate::SearchError::Invalid(_)) => {
                return Ok(None);
            }
            Err(e) => return Err(e),
        };
        let (answered_by, projection_stale) = match how {
            RowFound::Projected(hit) => (
                "semantic",
                Some(match &live.projected_text {
                    Some(t) => hit.description_hash != content_hash(t),
                    None => true,
                }),
            ),
            RowFound::Exact => ("exact", None),
        };
        Ok(Some(Envelope {
            pointer: found.pointer.clone(),
            brain: store.brain.clone(),
            answered_by,
            score,
            cost: 0,
            excerpt: live.projected_text.clone().unwrap_or_default(),
            follow: Follow {
                pointer: found.pointer.clone(),
                views: VIEWS.to_vec(),
            },
            leads: row_backlinks(stores, brain_idx, &found.pointer)?,
            payload: Payload::Row {
                collection: collection.clone(),
                key: key.clone(),
                title: live.title,
                row: live.row,
                projection_stale,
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
        let budget = opts.budget_tokens.unwrap_or(DEFAULT_FOLLOW_BUDGET).max(1);
        match view.unwrap_or(VIEWS[0]) {
            // The exact read, live: an item with deps + refs + events, or
            // a document.
            "row" => live_row(&space.stores[brain_idx], pointer)?
                .map(|l| bound_row(l.detail, budget, opts.offset))
                .ok_or_else(|| not_found(format!("no row {pointer}"))),
            other => Err(invalid(format!(
                "unknown view {other:?} for a row pointer: expected row"
            ))),
        }
    }
}
