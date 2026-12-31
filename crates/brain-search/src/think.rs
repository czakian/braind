//! The think pipeline over attached partitions (DESIGN-v1 §8, §9).
//!
//! Source-agnostic by construction: every bridge FINDS candidates in each
//! attached partition (predicates pushed down, current versions only);
//! the union is truncated to ONE global pool, reranked by late
//! interaction (a candidate without a matrix reranks neutrally), blended
//! (§5.3), and each survivor is handed back to its bridge to ASSEMBLE a
//! typed-pointer envelope under a token budget. The pipeline never
//! matches on a source.

use std::collections::{BTreeMap, HashMap};

use brain_core::{BrainName, Pointer};
use brain_embed::codec::colbert_from_f16_bytes;
use brain_embed::{
    BlockedMaxSim, Embedder, LateInteractionEncoder, MaxSimMode, NaiveMaxSim, Reranker, TokenMatrix,
};
use brain_store::{Knowledge, Partition, RowQuery, SearchSpec};

use crate::bridge::{bridges, Bridge, Found, Space, ViewRunner, ROW_BRIDGE};
use crate::bridges::row::RowFound;
use crate::envelope::{
    bounded_lead_note, dedupe_leads, AbstentionSignal, Envelope, FocusReport, Payload,
    ThinkResponse,
};
use crate::error::{invalid, Result};

mod page;

// §5.3: global pool size and blend weights.
const TOP_K: usize = 100;
const DEFAULT_N: usize = 8;
const DEFAULT_BUDGET: usize = 4096;
const W_MAXSIM: f32 = 0.7;
const W_CONF: f32 = 0.1;
const W_RECENCY: f32 = 0.1;
const W_UTILITY: f32 = 0.1;
// M5 fusion (sparse on): MaxSim still adjudicates, sparse widens + ranks.
const W_MAXSIM_SPARSE: f32 = 0.62;
const W_SPARSE: f32 = 0.18;
const W_PRIOR_SPARSE: f32 = 0.2 / 3.0;

/// M7 blend/pool calibration config. `Default` is the inherited full
/// blend (dense path); [`BlendConfig::full`] gives the sparse variant.
/// Ablation arms differ only in these fields (plus `ThinkArgs::sparse`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BlendConfig {
    pub top_k: usize,
    pub w_maxsim: f32,
    pub w_confidence: f32,
    pub w_recency: f32,
    pub w_utility: f32,
    pub w_sparse: f32,
    /// Weight on z-scored `-distance` (dense-only and dense+sparse arms).
    pub w_dense: f32,
    /// Rank by dense distance alone (no MaxSim, no priors, no sparse).
    pub dense_only: bool,
    /// Include the MaxSim term (ignored when `dense_only`).
    pub use_maxsim: bool,
}

impl Default for BlendConfig {
    fn default() -> Self {
        Self::full(false)
    }
}

impl BlendConfig {
    pub fn full(sparse: bool) -> Self {
        if sparse {
            Self {
                top_k: TOP_K,
                w_maxsim: W_MAXSIM_SPARSE,
                w_confidence: W_PRIOR_SPARSE,
                w_recency: W_PRIOR_SPARSE,
                w_utility: W_PRIOR_SPARSE,
                w_sparse: W_SPARSE,
                w_dense: 0.0,
                dense_only: false,
                use_maxsim: true,
            }
        } else {
            Self {
                top_k: TOP_K,
                w_maxsim: W_MAXSIM,
                w_confidence: W_CONF,
                w_recency: W_RECENCY,
                w_utility: W_UTILITY,
                w_sparse: 0.0,
                w_dense: 0.0,
                dense_only: false,
                use_maxsim: true,
            }
        }
    }
    pub fn dense_only() -> Self {
        Self {
            top_k: TOP_K,
            w_maxsim: 0.0,
            w_confidence: 0.0,
            w_recency: 0.0,
            w_utility: 0.0,
            w_sparse: 0.0,
            w_dense: 0.0,
            dense_only: true,
            use_maxsim: false,
        }
    }
    /// Dense + sparse only: z-scored dense distance and BM25, no
    /// MaxSim, no priors (weights 0.5/0.5, documented simplex).
    pub fn dense_sparse() -> Self {
        Self {
            w_maxsim: 0.0,
            w_confidence: 0.0,
            w_recency: 0.0,
            w_utility: 0.0,
            w_sparse: 0.5,
            w_dense: 0.5,
            dense_only: false,
            use_maxsim: false,
            ..Self::default()
        }
    }
    /// Dense + MaxSim only: no priors, no sparse term.
    pub fn maxsim_only() -> Self {
        Self {
            w_maxsim: 1.0,
            w_confidence: 0.0,
            w_recency: 0.0,
            w_utility: 0.0,
            w_sparse: 0.0,
            dense_only: false,
            use_maxsim: true,
            ..Self::default()
        }
    }
    /// Full blend minus one named prior (`confidence|recency|utility`).
    pub fn without_prior(sparse: bool, prior: &str) -> Self {
        let mut c = Self::full(sparse);
        match prior {
            "confidence" => c.w_confidence = 0.0,
            "recency" => c.w_recency = 0.0,
            "utility" => c.w_utility = 0.0,
            _ => {}
        }
        c
    }
    pub fn with_top_k(mut self, top_k: usize) -> Self {
        self.top_k = top_k.max(1);
        self
    }
    /// Set W_MAXSIM on the weight simplex: clamp to [0,1] and rescale
    /// every other non-zero weight so all weights still sum to their
    /// previous total (1.0 for the full blend). `w=1` == `maxsim_only`.
    pub fn with_w_maxsim(mut self, w: f32) -> Self {
        let w = if w.is_finite() {
            w.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let others =
            self.w_confidence + self.w_recency + self.w_utility + self.w_sparse + self.w_dense;
        let total = self.w_maxsim + others;
        if others > 0.0 && total > 0.0 {
            let scale = (total - w) / others;
            self.w_confidence *= scale;
            self.w_recency *= scale;
            self.w_utility *= scale;
            self.w_sparse *= scale;
            self.w_dense *= scale;
        }
        self.w_maxsim = w;
        self
    }
}

/// One attached partition, with its resolved retrieval window (the daemon
/// computes it from manifest/attach: `None` for pinned brains).
pub struct AttachedBrain<'a> {
    /// The LOCAL name: the spelling of every pointer handed to the agent.
    pub brain: BrainName,
    /// The canonical name (§2): the spelling of persisted references, so
    /// the link index is looked up under it.
    pub canonical: BrainName,
    pub partition: &'a Partition,
    pub knowledge: &'a Knowledge,
    pub window_floor: Option<String>,
}

#[derive(Debug, Default, Clone)]
pub struct ThinkArgs {
    pub query: String,
    pub n: Option<usize>,
    pub kind: Option<String>,
    pub topics: Vec<String>,
    pub tags: Vec<String>,
    pub min_confidence: Option<f32>,
    pub budget_tokens: Option<usize>,
    pub offset: usize,
    pub focus_brain: Option<BrainName>,
    /// An exact row selection (`where`, §8.3): alone it is the whole
    /// search; with a query, the text ranks the rows it selects.
    pub rows: Option<RowQuery>,
    /// M5: run the BM25 lexical leg and fuse it before MaxSim.
    pub sparse: bool,
    /// M7: blend/pool config. `None` resolves to `full(sparse)`, which
    /// reproduces the pre-M7 ranking exactly.
    pub blend: Option<BlendConfig>,
    /// M9: answer as of this instant from derived validity intervals.
    /// `None` (default) is byte-identical to pre-M9 behaviour.
    pub as_of: Option<chrono::DateTime<chrono::Utc>>,
    /// M9: emit the typed abstention signal when only shadowed/tombstoned
    /// versions match (flag-gated, `BRAIND_ABSTENTION` at the daemon).
    pub abstention: bool,
}

/// Population mean/σ for z-scoring the MaxSim pool (§5.3).
fn mean_sd<'a>(xs: impl ExactSizeIterator<Item = &'a f32>) -> (f32, f32) {
    let n = xs.len() as f32;
    if n == 0.0 {
        return (0.0, 0.0);
    }
    let (mut sum, mut sumsq) = (0.0f32, 0.0f32);
    for x in xs {
        sum += x;
        sumsq += x * x;
    }
    let mean = sum / n;
    let var = (sumsq / n - mean * mean).max(0.0);
    (mean, var.sqrt())
}

/// Use-recency with a 30-day half-life on the CURRENT version's write time
/// (a revision refreshes recency — v0 used last-access, which was daemon
/// session state that no longer exists).
fn recency(at: &str, now: chrono::DateTime<chrono::Utc>) -> f32 {
    let Ok(ts) = chrono::DateTime::parse_from_rfc3339(at) else {
        return 0.0;
    };
    let age_days = now
        .signed_duration_since(ts.with_timezone(&chrono::Utc))
        .num_days()
        .max(0) as f32;
    0.5f32.powf(age_days / 30.0)
}

struct Candidate {
    brain_idx: usize,
    bridge: &'static dyn Bridge,
    found: Found,
    /// `None` when the source stored no matrix: the candidate reranks
    /// neutrally (z = 0) on dense distance alone.
    maxsim: Option<f32>,
    blended: f32,
}

/// Two-stage think over attached partitions, returning typed envelopes
/// (§8.3, the unified query surface): text alone ranks semantically over
/// records, descriptors, and projected rows; a `where` alone is an exact
/// query in envelope clothing, newest first, with no embedding computed;
/// both together rank the selected rows by the text.
pub async fn think(
    stores: &[AttachedBrain<'_>],
    embedder: &dyn Embedder,
    encoder: &dyn LateInteractionEncoder,
    views: &dyn ViewRunner,
    args: &ThinkArgs,
) -> Result<ThinkResponse> {
    if args.rows.is_some()
        && (args.kind.is_some()
            || !args.topics.is_empty()
            || !args.tags.is_empty()
            || args.min_confidence.is_some())
    {
        return Err(invalid(
            "where selects rows; kind / topics / tags / min_confidence select records — pass one or the other",
        ));
    }
    // A collection must be declared somewhere in the searched space, in
    // either mode: adding text to a misspelled collection must not turn a
    // refusal into an apparently empty answer.
    if let Some(rows) = &args.rows {
        if rows.collection != brain_store::collections::ITEMS && !stores.is_empty() {
            let mut declared = false;
            for s in stores {
                declared |= s
                    .partition
                    .collections()
                    .schema(&rows.collection)?
                    .is_some();
            }
            if !declared {
                return Err(invalid(format!(
                    "no collection {:?} in any searched brain",
                    rows.collection
                )));
            }
        }
    }
    // M9 point-in-time: derived-validity search over the append-only
    // history. Additive — the default (no as_of) path below is unchanged.
    if let Some(as_of) = args.as_of {
        if args.rows.is_some() {
            return Err(invalid(
                "as_of scopes record history; where selects current rows — pass one or the other",
            ));
        }
        if args.query.trim().is_empty() {
            return Err(invalid("an as_of search needs a query"));
        }
        return historical_think(stores, embedder, args, as_of).await;
    }
    let (candidates, ranked, channels) = if args.query.trim().is_empty() {
        let Some(rows) = &args.rows else {
            return Err(invalid("a search needs a query, a where, or both"));
        };
        let (c, r) = exact_candidates(stores, rows, args)?;
        (c, r, BTreeMap::new())
    } else {
        semantic_candidates(stores, embedder, encoder, args).await?
    };

    // Coverage + rank-based focus report (§5.5 — no locus block in v1).
    let mut coverage: BTreeMap<BrainName, f32> = BTreeMap::new();
    for &i in &ranked {
        let c = &candidates[i];
        let e = coverage
            .entry(stores[c.brain_idx].brain.clone())
            .or_insert(f32::NEG_INFINITY);
        if c.blended > *e {
            *e = c.blended;
        }
    }
    let focus = args.focus_brain.as_ref().map(|fb| {
        let score = coverage.get(fb).copied();
        let best_other = coverage
            .iter()
            .filter(|(b, _)| *b != fb)
            .max_by(|a, b| a.1.total_cmp(b.1))
            .map(|(b, s)| (b.clone(), *s));
        let signal = match (&score, &best_other) {
            (None, _) => "absent",
            (Some(_), None) => "leading",
            (Some(s), Some((_, o))) => {
                if s >= o {
                    "leading"
                } else {
                    "trailing"
                }
            }
        };
        FocusReport {
            brain: fb.clone(),
            signal,
            score,
            best_other: best_other.as_ref().map(|(b, _)| b.clone()),
            best_other_score: best_other.as_ref().map(|(_, s)| *s),
            margin: match (score, &best_other) {
                (Some(s), Some((_, o))) => Some(s - o),
                _ => None,
            },
        }
    });

    // Assembly under the token budget: each survivor's bridge answers
    // from its source, live.
    let space = Space { stores, views };
    let n = args.n.unwrap_or(DEFAULT_N).max(1);
    let budget = args.budget_tokens.unwrap_or(DEFAULT_BUDGET);
    let mut results = Vec::new();
    let mut spent = 0usize;
    let mut truncated = false;
    let mut next_offset = None;

    // Bound speculative reads even when the caller requests a very large
    // page. Later survivors and small pages still have the single-hit path.
    let page: Vec<_> = ranked
        .iter()
        .skip(args.offset)
        .take(n.min(16).min(budget.div_ceil(128)))
        .map(|&i| (candidates[i].brain_idx, &candidates[i].found))
        .collect();
    crate::bridges::chunk::prepare_page(stores, &page).await?;

    for (rank, &i) in ranked.iter().enumerate().skip(args.offset) {
        if results.len() >= n {
            truncated = true;
            next_offset = Some(rank);
            break;
        }
        let c = &candidates[i];
        let Some(mut envelope) = c
            .bridge
            .assemble(&space, c.brain_idx, &c.found, c.blended)
            .await?
        else {
            continue;
        };
        // M3: bound lead prose and drop duplicate leads within
        // this envelope only. Stripping a lead from a later
        // envelope because an earlier one carried it would make
        // each envelope's graph edges depend on page rank/offset
        // (a follow-up page fetched alone would lose them).
        for lead in &mut envelope.leads {
            lead.note = bounded_lead_note(&lead.note);
        }
        envelope.leads = dedupe_leads(envelope.leads);
        envelope.cost = envelope.compute_cost();
        let cost = envelope.cost;
        if spent + cost > budget && !results.is_empty() {
            truncated = true;
            next_offset = Some(rank);
            break;
        }
        spent += cost;
        results.push(envelope);
    }

    // M9 abstention (flag-gated): a lexical match that exists only in
    // shadowed/tombstoned versions is signalled, never surfaced as current.
    let abstention = if args.abstention && args.rows.is_none() {
        detect_abstention(stores, args).await?
    } else {
        None
    };
    Ok(ThinkResponse {
        results,
        truncated,
        next_offset,
        coverage,
        channels,
        focus,
        as_of: None,
        abstention,
    })
}

fn parse_ts(s: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    chrono::DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|t| t.with_timezone(&chrono::Utc))
}

fn cosine(a: &[f32], b: &[f32]) -> f32 {
    let (mut dot, mut na, mut nb) = (0f32, 0f32, 0f32);
    for (x, y) in a.iter().zip(b) {
        dot += x * y;
        na += x * x;
        nb += y * y;
    }
    if na <= 0.0 || nb <= 0.0 || !dot.is_finite() {
        0.0
    } else {
        dot / (na.sqrt() * nb.sqrt())
    }
}

/// M9: point-in-time search. For each entity the version valid at `as_of`
/// (derived, never stored) is embedded on the fly — shadowed versions have
/// no chunk rows left — and ranked by cosine against the query.
async fn historical_think(
    stores: &[AttachedBrain<'_>],
    embedder: &dyn Embedder,
    args: &ThinkArgs,
    as_of: chrono::DateTime<chrono::Utc>,
) -> Result<ThinkResponse> {
    use brain_core::{derive_validity, version_at, VersionEvent};
    // Windows are anchored to now by the daemon; composing them with a
    // historical instant is refused loudly rather than silently dropped.
    if stores.iter().any(|s| s.window_floor.is_some()) {
        return Err(invalid(
            "as_of does not compose with a retrieval window on an attached brain; attach without a window or drop as_of",
        ));
    }
    let query_vec = embedder.embed_query(&args.query).await?;
    let mut docs: Vec<(usize, brain_store::RecordRow, bool)> = Vec::new();
    for (brain_idx, store) in stores.iter().enumerate() {
        let records = store.knowledge.scan_records().await?;
        let mut by_entity: BTreeMap<String, Vec<brain_store::RecordRow>> = BTreeMap::new();
        for r in records {
            by_entity.entry(r.entity_id.clone()).or_default().push(r);
        }
        for (entity, versions) in by_entity {
            let events: Vec<VersionEvent> = versions
                .iter()
                .filter_map(|r| {
                    parse_ts(&r.created_at).map(|created_at| VersionEvent {
                        version_id: r.version_id.clone(),
                        rev: r.rev,
                        created_at,
                        tombstone: r.tombstone,
                    })
                })
                .collect();
            // A version whose timestamp cannot be parsed is skipped on
            // its own; it does not drop the whole entity.
            let intervals = derive_validity(events);
            let Some(hit) = version_at(&intervals, as_of) else {
                continue;
            };
            let Some(row) = versions.iter().find(|r| r.version_id == hit.version_id) else {
                continue;
            };
            // View descriptors answer live, never historically as chunks.
            if row.kind == crate::bridges::view::VIEW_KIND {
                continue;
            }
            if !row_in_scope(row, args, None) {
                continue;
            }
            let is_current = store
                .partition
                .resolve(&entity)?
                .is_some_and(|s| s.current_version_id == row.version_id && !s.tombstoned);
            docs.push((brain_idx, row.clone(), !is_current));
        }
    }
    // Bounded excerpts through the one embed-text composition (M4):
    // chunk every live-at-as_of body and score all chunks, retaining the
    // best-scoring chunk per entity so content past chunk 0 is reachable.
    let mut chunk_entries: Vec<(usize, u32, String, String)> = Vec::new();
    let mut texts: Vec<String> = Vec::new();
    for (doc_idx, (_, r, _)) in docs.iter().enumerate() {
        let mut chunks = brain_core::chunk::chunk(
            &r.body,
            brain_core::chunk::ContentType::Markdown,
            brain_core::chunk::DEFAULT_MAX_TOKENS,
        );
        if chunks.is_empty() {
            chunks.push(brain_core::chunk::Chunk {
                index: 0,
                breadcrumb: String::new(),
                text: String::new(),
            });
        }
        for c in chunks {
            let composed = brain_embed::embed_text_current(&r.title, &c.breadcrumb, &c.text);
            if composed.trim().is_empty() {
                continue;
            }
            texts.push(composed);
            chunk_entries.push((doc_idx, c.index as u32, c.breadcrumb, c.text));
        }
    }
    let vecs = if texts.is_empty() {
        Vec::new()
    } else {
        embedder.embed_docs(&texts).await?
    };
    let mut best_per_doc: Vec<Option<(f32, u32, String, String)>> = vec![None; docs.len()];
    for ((doc_idx, chunk_idx, breadcrumb, excerpt), vec) in chunk_entries.into_iter().zip(vecs) {
        let score = cosine(&query_vec, &vec);
        if !score.is_finite() {
            continue;
        }
        if best_per_doc[doc_idx]
            .as_ref()
            .is_none_or(|(prev, _, _, _)| score > *prev)
        {
            best_per_doc[doc_idx] = Some((score, chunk_idx, breadcrumb, excerpt));
        }
    }
    let mut envelopes: Vec<Envelope> = Vec::new();
    for ((brain_idx, row, stale), best) in docs.into_iter().zip(best_per_doc) {
        let Some((score, chunk_index, breadcrumb, excerpt)) = best else {
            continue;
        };
        let store = &stores[brain_idx];
        let record_ptr = Pointer::record(store.brain.clone(), &row.entity_id);
        let chunk_ptr = Pointer::chunk(
            store.brain.clone(),
            &row.entity_id,
            brain_core::ChunkRange::single(chunk_index),
        );
        let raw = serde_json::from_value::<brain_core::record::Kind>(serde_json::Value::String(
            row.kind.clone(),
        ))
        .map(|k| k.semantics().flagged_raw)
        .unwrap_or(true);
        // A stale hit's chunk pointer would follow into the CURRENT
        // version (or fail on a tombstone): follow its record instead,
        // where record/chain views answer for the entity itself.
        let (pointer, follow) = if stale {
            (
                record_ptr.clone(),
                crate::envelope::Follow {
                    pointer: record_ptr.clone(),
                    views: vec!["record", "evidence", "chain"],
                },
            )
        } else {
            (
                chunk_ptr.clone(),
                crate::envelope::Follow {
                    pointer: chunk_ptr,
                    views: crate::bridges::chunk::VIEWS.to_vec(),
                },
            )
        };
        envelopes.push(Envelope {
            pointer,
            brain: store.brain.clone(),
            answered_by: "semantic",
            score,
            cost: 0,
            excerpt,
            follow,
            leads: vec![],
            payload: Payload::Chunk {
                record: record_ptr,
                title: row.title.clone(),
                kind: row.kind.clone(),
                topics: row.topics.clone(),
                confidence: row.confidence,
                stale,
                raw,
                needs_evidence: row.needs_evidence,
                breadcrumb,
                chunk_index: chunk_index as usize,
            },
        });
    }
    envelopes.sort_by(|a, b| b.score.total_cmp(&a.score));
    let n = args.n.unwrap_or(DEFAULT_N).max(1);
    let budget = args.budget_tokens.unwrap_or(DEFAULT_BUDGET);
    let mut coverage: BTreeMap<BrainName, f32> = BTreeMap::new();
    for e in &envelopes {
        let entry = coverage.entry(e.brain.clone()).or_insert(f32::NEG_INFINITY);
        if e.score > *entry {
            *entry = e.score;
        }
    }
    let mut results = Vec::new();
    let mut spent = 0usize;
    let mut truncated = false;
    let mut next_offset = None;
    for (rank, mut e) in envelopes.into_iter().enumerate().skip(args.offset) {
        if results.len() >= n {
            truncated = true;
            next_offset = Some(rank);
            break;
        }
        e.cost = e.compute_cost();
        if spent + e.cost > budget && !results.is_empty() {
            truncated = true;
            next_offset = Some(rank);
            break;
        }
        spent += e.cost;
        results.push(e);
    }
    let focus = args.focus_brain.as_ref().map(|fb| {
        let score = coverage.get(fb).copied();
        let best_other = coverage
            .iter()
            .filter(|(b, _)| *b != fb)
            .max_by(|a, b| a.1.total_cmp(b.1))
            .map(|(b, s)| (b.clone(), *s));
        FocusReport {
            brain: fb.clone(),
            signal: match (&score, &best_other) {
                (None, _) => "absent",
                (Some(_), None) => "leading",
                (Some(s), Some((_, o))) => {
                    if s >= o {
                        "leading"
                    } else {
                        "trailing"
                    }
                }
            },
            score,
            best_other: best_other.as_ref().map(|(b, _)| b.clone()),
            best_other_score: best_other.as_ref().map(|(_, s)| *s),
            margin: match (score, &best_other) {
                (Some(s), Some((_, o))) => Some(s - o),
                _ => None,
            },
        }
    });
    Ok(ThinkResponse {
        results,
        truncated,
        next_offset,
        coverage,
        channels: BTreeMap::new(),
        focus,
        as_of: Some(as_of.to_rfc3339()),
        abstention: None,
    })
}

/// Distinctive-token coverage: the fraction of query tokens present in
/// the document. A match needs a majority (>0.5) — a shared generic word
/// in a revised title/body neither answers nor suppresses abstention.
fn doc_matches(query: &str, doc: &str) -> bool {
    let q: std::collections::HashSet<String> = crate::sparse::tokenize(query).into_iter().collect();
    if q.is_empty() {
        return false;
    }
    let d: std::collections::HashSet<String> = crate::sparse::tokenize(doc).into_iter().collect();
    let hits = q.iter().filter(|t| d.contains(*t)).count();
    hits * 2 > q.len()
}

/// Whether a record row is in the caller's filtered, windowed space —
/// the same scoping the current-version search applies, so abstention
/// never leaks out-of-filter or out-of-window entities.
fn row_in_scope(
    row: &brain_store::RecordRow,
    args: &ThinkArgs,
    window_floor: Option<&str>,
) -> bool {
    if let Some(k) = &args.kind {
        if &row.kind != k {
            return false;
        }
    }
    if !args.topics.is_empty()
        && !row.topics.iter().any(|t| {
            args.topics
                .iter()
                .any(|f| t == f || t.starts_with(&format!("{f}/")))
        })
    {
        return false;
    }
    if !args.tags.is_empty() && !row.tags.iter().any(|t| args.tags.contains(t)) {
        return false;
    }
    if let Some(mc) = args.min_confidence {
        if row.confidence < mc {
            return false;
        }
    }
    if let Some(floor) = window_floor {
        if row.tier != "seed" && row.created_at.as_str() < floor {
            return false;
        }
    }
    true
}

/// M9: signal only when the query's distinctive terms exist SOLELY in
/// shadowed/tombstoned versions — no live current record in the filtered
/// space covers them. Never runs under `where` (records are not returned
/// there); the caller guards that.
async fn detect_abstention(
    stores: &[AttachedBrain<'_>],
    args: &ThinkArgs,
) -> Result<Option<AbstentionSignal>> {
    let query = &args.query;
    if crate::sparse::tokenize(query).is_empty() {
        return Ok(None);
    }
    let mut refs: Vec<String> = Vec::new();
    let (mut shadowed, mut tombstoned) = (false, false);
    for store in stores {
        let records = store.knowledge.scan_records().await?;
        let mut by_entity: BTreeMap<String, Vec<brain_store::RecordRow>> = BTreeMap::new();
        for r in records {
            by_entity.entry(r.entity_id.clone()).or_default().push(r);
        }
        for (entity, versions) in by_entity {
            let Some(shadow) = store.partition.resolve(&entity)? else {
                continue;
            };
            let floor = store.window_floor.as_deref();
            // Global gate: any live current record in scope that covers
            // the query means the query is answered, not abstained.
            if !shadow.tombstoned {
                if let Some(cur) = versions
                    .iter()
                    .find(|r| r.version_id == shadow.current_version_id)
                {
                    if row_in_scope(cur, args, floor)
                        && doc_matches(query, &format!("{} {}", cur.title, cur.body))
                    {
                        return Ok(None);
                    }
                }
            }
            let stale_matches = versions
                .iter()
                .filter(|r| r.version_id != shadow.current_version_id || shadow.tombstoned)
                .filter(|r| row_in_scope(r, args, floor))
                .any(|r| doc_matches(query, &format!("{} {}", r.title, r.body)));
            if stale_matches {
                if shadow.tombstoned {
                    tombstoned = true;
                } else {
                    shadowed = true;
                }
                refs.push(Pointer::record(store.brain.clone(), &entity).to_string());
            }
        }
    }
    if refs.is_empty() {
        return Ok(None);
    }
    refs.sort();
    refs.dedup();
    let reason = match (shadowed, tombstoned) {
        (true, true) => "shadowed_and_tombstoned",
        (true, false) => "shadowed_only",
        _ => "tombstoned_only",
    };
    Ok(Some(AbstentionSignal { reason, refs }))
}

/// `where` without a query: the selected rows of every attached partition,
/// newest first (ties by brain, then reference) — no embedding involved.
/// Each partition contributes at most what the page could reach.
fn exact_candidates(
    stores: &[AttachedBrain<'_>],
    rows: &brain_store::RowQuery,
    args: &ThinkArgs,
) -> Result<(Vec<Candidate>, Vec<usize>)> {
    // Each partition contributes what the page could reach: its newest
    // `offset + n + 1` rows cover any merged page at that offset.
    let reach = page::reach(args.offset, args.n.unwrap_or(DEFAULT_N));
    let mut selected = Vec::new();
    for (brain_idx, store) in stores.iter().enumerate() {
        let Some(matches) = store.partition.select_rows(rows, Some(reach))? else {
            continue;
        };
        for m in matches {
            selected.push((brain_idx, m));
        }
    }
    selected.sort_by(|(ba, a), (bb, b)| {
        b.updated_at
            .cmp(&a.updated_at)
            .then(ba.cmp(bb))
            .then(b.row_ref.cmp(&a.row_ref))
    });
    let mut candidates = Vec::with_capacity(selected.len());
    for (brain_idx, m) in selected {
        let Ok(pointer) = Pointer::from_row_ref(stores[brain_idx].brain.clone(), &m.row_ref) else {
            continue;
        };
        candidates.push(Candidate {
            brain_idx,
            bridge: &ROW_BRIDGE,
            found: RowFound::exact(pointer, m.updated_at),
            maxsim: None,
            blended: 0.0,
        });
    }
    let ranked = (0..candidates.len()).collect();
    Ok((candidates, ranked))
}

/// The text ranks: every bridge finds in every partition, one global
/// pool, late-interaction rerank, the §5.3 blend, best per group.
async fn semantic_candidates(
    stores: &[AttachedBrain<'_>],
    embedder: &dyn Embedder,
    encoder: &dyn LateInteractionEncoder,
    args: &ThinkArgs,
) -> Result<(Vec<Candidate>, Vec<usize>, BTreeMap<String, usize>)> {
    let (dense, tokens) = tokio::join!(
        embedder.embed_query(&args.query),
        encoder.encode_query(&args.query)
    );
    let (query_dense, query_tokens) = (dense?, tokens?);

    let blend = args.blend.unwrap_or_else(|| BlendConfig::full(args.sparse));
    // Stage 1: every bridge finds in every partition.
    let spec = SearchSpec {
        k: blend.top_k,
        window_floor: None,
        kind: args.kind.clone(),
        exclude_kind: None,
        topics: args.topics.clone(),
        tags: args.tags.clone(),
        min_confidence: args.min_confidence,
        rows: args.rows.clone(),
    };
    let mut candidates: Vec<Candidate> = Vec::new();
    // Poll independent source queries concurrently. Drain in the original
    // order so equal distances and simultaneous failures break ties as before.
    for (base, group) in stores.chunks(2).enumerate() {
        let query = &query_dense;
        let spec = &spec;
        let searches = group.iter().enumerate().flat_map(|(offset, store)| {
            bridges().into_iter().map(move |bridge| async move {
                (
                    base * 2 + offset,
                    bridge,
                    bridge.find(store, query, spec).await,
                )
            })
        });
        for (brain_idx, bridge, matches) in futures::future::join_all(searches).await {
            for found in matches? {
                candidates.push(Candidate {
                    brain_idx,
                    bridge,
                    found,
                    maxsim: None,
                    blended: 0.0,
                });
            }
        }
    }

    // One GLOBAL top-K pool: each partition contributed up to TOP_K, and
    // reranking the whole union would let an attached-but-irrelevant brain
    // shift the z-score statistics (and never read `absent` in the focus
    // report). Merge by stage-1 distance, then truncate.
    let dense_count = candidates.len();
    candidates.sort_by(|a, b| a.found.distance.total_cmp(&b.found.distance));
    candidates.truncate(blend.top_k);

    // M5 lexical leg: BM25 candidates widen the pool BEFORE MaxSim.
    // A lexical hit already in the dense pool only gains its sparse score;
    // a new hit enters with worst dense distance and is adjudicated by
    // MaxSim + fusion below. Pure punctuation/stopword queries tokenize
    // empty and skip the leg entirely (dense-only result set).
    let mut channels: BTreeMap<String, usize> = BTreeMap::new();
    channels.insert("dense".to_string(), dense_count.min(blend.top_k));
    if args.sparse {
        let mut sparse_count = 0usize;
        let mut by_ptr: HashMap<(usize, Pointer), usize> = candidates
            .iter()
            .enumerate()
            .map(|(idx, c)| ((c.brain_idx, c.found.pointer.clone()), idx))
            .collect();
        let mut added_sparse: Vec<Candidate> = Vec::new();
        for (brain_idx, store) in stores.iter().enumerate() {
            for bridge in bridges() {
                for found in bridge.find_lexical(store, &args.query, &spec).await? {
                    sparse_count += 1;
                    let key = (brain_idx, found.pointer.clone());
                    if let Some(&idx) = by_ptr.get(&key) {
                        if candidates[idx].found.sparse.is_none() {
                            candidates[idx].found.sparse = found.sparse;
                        }
                    } else {
                        added_sparse.push(Candidate {
                            brain_idx,
                            bridge,
                            found,
                            maxsim: None,
                            blended: 0.0,
                        });
                    }
                }
            }
        }
        if added_sparse.len() > blend.top_k {
            added_sparse.sort_by(|a, b| {
                b.found
                    .sparse
                    .unwrap_or(0.0)
                    .total_cmp(&a.found.sparse.unwrap_or(0.0))
            });
            added_sparse.truncate(blend.top_k);
        }
        for c in added_sparse {
            let key = (c.brain_idx, c.found.pointer.clone());
            if let std::collections::hash_map::Entry::Vacant(e) = by_ptr.entry(key) {
                e.insert(candidates.len());
                candidates.push(c);
            }
        }
        channels.insert("sparse".to_string(), sparse_count);
    }

    // Stage 2: late-interaction rerank over the candidates that carry a
    // matrix. The matrix is OPTIONAL per source (§9): a candidate without
    // one keeps its dense-distance rank and scores neutrally in the blend.
    let mut mats: Vec<Option<TokenMatrix>> = Vec::with_capacity(candidates.len());
    for c in &candidates {
        mats.push(match &c.found.matrix {
            Some((bytes, tokens)) => match colbert_from_f16_bytes(bytes, *tokens) {
                Ok(m) if m.dim == query_tokens.dim => Some(m),
                Ok(m) => {
                    tracing::warn!(
                        pointer = %c.found.pointer,
                        expected_dim = query_tokens.dim,
                        found_dim = m.dim,
                        "ignoring colbert matrix with mismatched dimension"
                    );
                    None
                }
                Err(e) => {
                    tracing::warn!(
                        pointer = %c.found.pointer,
                        error = %e,
                        "ignoring malformed colbert blob"
                    );
                    None
                }
            },
            None => None,
        });
    }
    let with_matrix: Vec<usize> = (0..candidates.len())
        .filter(|&i| mats[i].is_some())
        .collect();
    let mat_refs: Vec<&TokenMatrix> = with_matrix
        .iter()
        .map(|&i| mats[i].as_ref().expect("filtered"))
        .collect();
    // M8: blocked kernel by default; BRAIND_MAXSIM=naive is the rollback.
    let scores = match MaxSimMode::from_env() {
        MaxSimMode::Blocked => BlockedMaxSim.maxsim(&query_tokens, &mat_refs),
        MaxSimMode::Naive => NaiveMaxSim.maxsim(&query_tokens, &mat_refs),
    };
    for (&i, s) in with_matrix.iter().zip(&scores) {
        candidates[i].maxsim = Some(*s);
    }
    // A non-finite MaxSim means a corrupted stored matrix: drop the
    // candidate entirely (embed-isolation semantics — skip, warn). A
    // sentinel score would leak into serde_json as null (non-finite
    // floats have no JSON representation) and break the response shape.
    candidates.retain(|c| {
        if c.maxsim.is_none_or(f32::is_finite) {
            true
        } else {
            tracing::warn!(pointer = %c.found.pointer,
                "dropping candidate with non-finite MaxSim (corrupted colbert blob)");
            false
        }
    });
    if blend.dense_only {
        // A non-finite dense distance would leak a -inf blended score
        // (JSON null); drop it like a non-finite MaxSim.
        candidates.retain(|c| {
            if c.found.distance.is_finite() {
                true
            } else {
                tracing::warn!(pointer = %c.found.pointer,
                    "dropping candidate with non-finite dense distance");
                false
            }
        });
    }

    // §5.3 blend: z-scored MaxSim + confidence + recency + utility, the
    // priors supplied by each candidate's bridge.
    let now = chrono::Utc::now();
    let finite: Vec<f32> = candidates.iter().filter_map(|c| c.maxsim).collect();
    let (mean, sd) = mean_sd(finite.iter());
    // Sparse z-scores over the full candidate pool (missing = 0.0):
    // a hits-only population gives a lone hit no boost and ranks
    // weak hits below zero-match candidates.
    let sparse_z = crate::sparse::zscore_pool(
        &candidates
            .iter()
            .map(|c| c.found.sparse)
            .collect::<Vec<_>>(),
    );
    let dense_vals: Vec<f32> = candidates
        .iter()
        .map(|c| -c.found.distance)
        .filter(|v| v.is_finite())
        .collect();
    let (dmean, dsd) = mean_sd(dense_vals.iter());
    for (idx, c) in candidates.iter_mut().enumerate() {
        if blend.dense_only {
            c.blended = -c.found.distance;
            continue;
        }
        let z = match c.maxsim {
            Some(m) if blend.use_maxsim && sd > 1e-6 => (m - mean) / sd,
            _ => 0.0,
        };
        let zd = if blend.w_dense != 0.0 && dsd > 1e-6 && c.found.distance.is_finite() {
            (-c.found.distance - dmean) / dsd
        } else {
            0.0
        };
        let (confidence, utility) = c.bridge.priors(&stores[c.brain_idx], &c.found)?;
        let confidence = if confidence.is_finite() {
            confidence
        } else {
            0.0
        };
        let utility = if utility.is_finite() { utility } else { 0.0 };
        c.blended = blend.w_maxsim * z
            + blend.w_dense * zd
            + blend.w_sparse * sparse_z[idx]
            + blend.w_confidence * confidence
            + blend.w_recency * recency(&c.found.at, now)
            + blend.w_utility * utility;
        if !c.blended.is_finite() {
            c.blended = 0.0;
        }
    }

    // Best candidate per (brain, group), then rank.
    let mut best: BTreeMap<(usize, String), usize> = BTreeMap::new();
    for (i, c) in candidates.iter().enumerate() {
        let key = (c.brain_idx, c.found.group.clone());
        match best.get(&key) {
            Some(&j) if candidates[j].blended >= c.blended => {}
            _ => {
                best.insert(key, i);
            }
        }
    }
    let mut ranked: Vec<usize> = best.into_values().collect();
    ranked.sort_by(|a, b| candidates[*b].blended.total_cmp(&candidates[*a].blended));
    Ok((candidates, ranked, channels))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::AttachedViews;
    use brain_embed::codec::colbert_to_f16_bytes;
    use brain_embed::hash_embed::HashEmbedder;

    #[test]
    fn empty_colbert_blob_decodes_to_a_zero_scoring_matrix() {
        let m = colbert_from_f16_bytes(&[], 0).unwrap();
        assert_eq!((m.dim, m.tokens()), (0, 0));
        let q = TokenMatrix {
            dim: 2,
            data: vec![1.0, 0.0, 0.0, 1.0],
        };
        let scores = NaiveMaxSim.maxsim(&q, &[&m]);
        assert_eq!(scores, vec![0.0]);
        // Only the empty shape is exempt: a non-empty blob with zero
        // tokens is still a corrupted row.
        assert!(colbert_from_f16_bytes(&[0, 0], 0).is_err());
        assert!(colbert_from_f16_bytes(&[], 3).is_err());
    }
    use brain_store::{knowledge::now_ts, publish, ChunkRow, HostOrigin, Manifest, RecordRow};
    use std::path::Path;

    const DIM: usize = 64;

    fn manifest(brain: &str) -> Manifest {
        Manifest {
            brain: BrainName::parse(brain).unwrap(),
            description: String::new(),
            origin: HostOrigin::new("tester", "testhost").unwrap(),
            model: "hash-test".into(),
            model_revision: "r0".into(),
            model_dim: DIM,
            pinned: false,
            default_window_days: None,
            created_at: chrono::Utc::now(),
        }
    }

    async fn setup(dir: &Path) -> (Partition, Knowledge) {
        let p = Partition::create(dir, &manifest("b")).unwrap();
        let k = Knowledge::open_or_create(&p.lance_dir(), DIM)
            .await
            .unwrap();
        (p, k)
    }

    #[allow(clippy::too_many_arguments)] // test fixture, clarity over grouping
    async fn learn(
        p: &Partition,
        k: &Knowledge,
        embedder: &HashEmbedder,
        entity: &str,
        version: &str,
        title: &str,
        body: &str,
        topics: &[&str],
        links: &[(&str, &str)],
    ) {
        let text = format!("{title} {body}");
        let dense = embedder
            .embed_docs(std::slice::from_ref(&text))
            .await
            .unwrap()
            .remove(0);
        let mat = encoder_docs(embedder, &text).await;
        let record = RecordRow {
            entity_id: entity.into(),
            version_id: version.into(),
            rev: 0,
            created_at: now_ts(),
            kind: "insight".into(),
            tier: "learned".into(),
            title: title.into(),
            body: body.into(),
            topics: topics.iter().map(|s| s.to_string()).collect(),
            tags: vec![],
            confidence: 0.8,
            needs_evidence: false,
            evidence: "[]".into(),
            links: links
                .iter()
                .map(|(r, t)| (r.to_string(), t.to_string()))
                .collect(),
            origin: "{}".into(),
            tombstone: false,
            reason: None,
            query: None,
        };
        let chunk = ChunkRow {
            version_id: version.into(),
            entity_id: entity.into(),
            chunk_index: 0,
            breadcrumb: String::new(),
            text: body.into(),
            dense: Some(dense),
            colbert: Some(colbert_to_f16_bytes(&mat)),
            colbert_tokens: mat.tokens() as i32,
            created_at: now_ts(),
            tier: "learned".into(),
            kind: "insight".into(),
            topics: vec![],
            tags: vec![],
            confidence: 0.8,
        };
        publish(p, k, record, vec![chunk]).await.unwrap();
    }

    #[allow(clippy::too_many_arguments)]
    async fn learn_timed(
        p: &Partition,
        k: &Knowledge,
        embedder: &HashEmbedder,
        entity: &str,
        version: &str,
        title: &str,
        body: &str,
        at: &str,
        tombstone: bool,
    ) {
        let text = format!("{title} {body}");
        let dense = embedder
            .embed_docs(std::slice::from_ref(&text))
            .await
            .unwrap()
            .remove(0);
        let mat = encoder_docs(embedder, &text).await;
        let record = RecordRow {
            entity_id: entity.into(),
            version_id: version.into(),
            rev: 0,
            created_at: at.into(),
            kind: "insight".into(),
            tier: "learned".into(),
            title: title.into(),
            body: body.into(),
            topics: vec![],
            tags: vec![],
            confidence: 0.8,
            needs_evidence: false,
            evidence: "[]".into(),
            links: vec![],
            origin: "{}".into(),
            tombstone,
            reason: tombstone.then(|| "test".to_string()),
            query: None,
        };
        let chunks = if tombstone {
            vec![]
        } else {
            vec![ChunkRow {
                version_id: version.into(),
                entity_id: entity.into(),
                chunk_index: 0,
                breadcrumb: String::new(),
                text: body.into(),
                dense: Some(dense),
                colbert: Some(colbert_to_f16_bytes(&mat)),
                colbert_tokens: mat.tokens() as i32,
                created_at: at.into(),
                tier: "learned".into(),
                kind: "insight".into(),
                topics: vec![],
                tags: vec![],
                confidence: 0.8,
            }]
        };
        publish(p, k, record, chunks).await.unwrap();
    }

    async fn encoder_docs(e: &HashEmbedder, text: &str) -> TokenMatrix {
        e.encode_docs(&[text.to_string()]).await.unwrap().remove(0)
    }

    fn n(s: &str) -> BrainName {
        BrainName::parse(s).unwrap()
    }

    fn store<'a>(p: &'a Partition, k: &'a Knowledge) -> AttachedBrain<'a> {
        AttachedBrain {
            brain: n("b"),
            canonical: n("b"),
            partition: p,
            knowledge: k,
            window_floor: None,
        }
    }

    #[test]
    fn f16_codec_roundtrips() {
        let m = TokenMatrix {
            dim: 4,
            data: vec![0.5, -1.25, 3.0, 0.0, 2.5, -0.75, 1.0, 4.0],
        };
        let bytes = colbert_to_f16_bytes(&m);
        let back = colbert_from_f16_bytes(&bytes, 2).unwrap();
        assert_eq!(back.dim, 4);
        for (a, b) in m.data.iter().zip(&back.data) {
            assert!((a - b).abs() < 1e-2, "{a} vs {b}");
        }
        assert!(colbert_from_f16_bytes(&bytes, 3).is_err());
        assert!(colbert_from_f16_bytes(&bytes[..3], 1).is_err());
    }

    #[tokio::test]
    async fn prepared_hits_do_not_resurrect_a_superseded_version() {
        let dir = tempfile::tempdir().unwrap();
        let (p, k) = setup(&dir.path().join("b")).await;
        let e = HashEmbedder::new(DIM);
        learn(&p, &k, &e, "a", "a1", "alpha", "alpha", &[], &[]).await;
        learn(&p, &k, &e, "b", "b1", "bravo", "bravo", &[], &[]).await;
        let stores = [store(&p, &k)];
        let space = Space {
            stores: &stores,
            views: &AttachedViews(&stores),
        };
        let bridge = &crate::bridge::CHUNK_BRIDGE;
        let hits = bridge
            .find(
                &stores[0],
                &e.embed_query("alpha").await.unwrap(),
                &SearchSpec {
                    k: 2,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(hits.len(), 2);
        let page: Vec<_> = hits.iter().map(|h| (0, h)).collect();
        crate::bridges::chunk::prepare_page(&stores, &page)
            .await
            .unwrap();
        learn(&p, &k, &e, "a", "a2", "new", "changed", &[], &[]).await;
        for hit in &hits {
            let result = bridge.assemble(&space, 0, hit, 0.0).await.unwrap();
            assert_eq!(result.is_some(), hit.group == "b");
        }
    }

    #[tokio::test]
    async fn think_ranks_the_relevant_record_first() {
        let dir = tempfile::tempdir().unwrap();
        let (p, k) = setup(&dir.path().join("b")).await;
        let e = HashEmbedder::new(DIM);
        learn(
            &p,
            &k,
            &e,
            "e1",
            "v1",
            "tokio channels",
            "tokio mpsc channels beat crossbeam for async fan-in",
            &["rust/async"],
            &[],
        )
        .await;
        learn(
            &p,
            &k,
            &e,
            "e2",
            "w1",
            "sqlite pragmas",
            "wal mode keeps readers lock free under a single writer",
            &["db/sqlite"],
            &[],
        )
        .await;

        let stores = [store(&p, &k)];
        let resp = think(
            &stores,
            &e,
            &e,
            &AttachedViews(&stores),
            &ThinkArgs {
                query: "tokio mpsc channels async".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(resp.results.len(), 2);
        assert_eq!(resp.results[0].record().unwrap().to_string(), "b:e1");
        assert_eq!(resp.results[0].title(), "tokio channels");
        assert!(!resp.truncated);
        assert!(resp.coverage.contains_key(&n("b")));
    }

    // M5: exact-term query — sparse leg surfaces the identifier-bearing
    // record and reports per-channel accounting; a punctuation-only query
    // falls back to the dense-only result set, never an error.
    #[tokio::test]
    async fn sparse_leg_fuses_exact_terms_and_punctuation_is_dense_only() {
        let dir = tempfile::tempdir().unwrap();
        let (p, k) = setup(&dir.path().join("b")).await;
        let e = HashEmbedder::new(DIM);
        learn(
            &p,
            &k,
            &e,
            "e1",
            "v1",
            "generic memory",
            "generic discussion of recall and memory topics",
            &[],
            &[],
        )
        .await;
        learn(
            &p,
            &k,
            &e,
            "e2",
            "w1",
            "paging contract",
            "envelopes carry budget_tokens and a next_offset cursor for paging",
            &[],
            &[],
        )
        .await;
        let stores = [store(&p, &k)];
        let sparse = think(
            &stores,
            &e,
            &e,
            &AttachedViews(&stores),
            &ThinkArgs {
                query: "budget_tokens next_offset".into(),
                sparse: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(sparse.results[0].record().unwrap().to_string(), "b:e2");
        assert_eq!(sparse.channels.get("sparse").copied().unwrap_or(0), 1);
        assert!(sparse.channels.contains_key("dense"));
        let dense = think(
            &stores,
            &e,
            &e,
            &AttachedViews(&stores),
            &ThinkArgs {
                query: "budget_tokens next_offset".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert!(!dense.channels.contains_key("sparse"));
        let punct = think(
            &stores,
            &e,
            &e,
            &AttachedViews(&stores),
            &ThinkArgs {
                query: "the and of".into(),
                sparse: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(punct.results.len(), dense.results.len().min(2));
        // `where`-only exact query never touches the sparse leg.
        assert!(!punct.channels.contains_key("sparse") || punct.channels.get("sparse") == Some(&0));
    }

    // M7: ablation arms differ only in the stated knob.
    #[test]
    fn blend_config_arms_differ_only_in_stated_knob() {
        let full = BlendConfig::full(false);
        assert_eq!(full, BlendConfig::default());
        assert_eq!(
            (
                full.top_k,
                full.w_maxsim,
                full.w_confidence,
                full.w_recency,
                full.w_utility
            ),
            (100, 0.7, 0.1, 0.1, 0.1)
        );
        let sparse = BlendConfig::full(true);
        assert_eq!((sparse.w_maxsim, sparse.w_sparse), (0.62, 0.18));
        for (prior, get) in [
            (
                "confidence",
                (|c: &BlendConfig| c.w_confidence) as fn(&BlendConfig) -> f32,
            ),
            ("recency", |c: &BlendConfig| c.w_recency),
            ("utility", |c: &BlendConfig| c.w_utility),
        ] {
            let loo = BlendConfig::without_prior(false, prior);
            assert_eq!(get(&loo), 0.0, "{prior}");
            // Every other field is untouched.
            let mut expect = full;
            match prior {
                "confidence" => expect.w_confidence = 0.0,
                "recency" => expect.w_recency = 0.0,
                _ => expect.w_utility = 0.0,
            }
            assert_eq!(loo, expect, "{prior}");
        }
        let d = BlendConfig::dense_only();
        assert!(d.dense_only && !d.use_maxsim && d.w_maxsim == 0.0);
        let m = BlendConfig::maxsim_only();
        assert!(m.use_maxsim && m.w_confidence == 0.0 && m.w_utility == 0.0);
        // Non-finite / empty inputs: defaults stay finite.
        assert!(full.w_maxsim.is_finite() && sparse.w_sparse.is_finite());
        assert_eq!(BlendConfig::default().with_top_k(0).top_k, 1);
    }

    #[tokio::test]
    async fn ablation_arms_share_candidate_set_and_stability_holds() {
        let dir = tempfile::tempdir().unwrap();
        let (p, k) = setup(&dir.path().join("b")).await;
        let e = HashEmbedder::new(DIM);
        // 12 records so top_k=5 truncates the pool.
        for i in 0..12 {
            learn(
                &p,
                &k,
                &e,
                &format!("e{i:02}"),
                &format!("v{i}"),
                &format!("topic record {i}"),
                &format!("tokio mpsc channels async variant {i} with shared words"),
                &[],
                &[],
            )
            .await;
        }
        let stores = [store(&p, &k)];
        let run_cfg = |blend: Option<BlendConfig>, sparse: bool, top_n: usize| {
            let stores = &stores;
            let e = &e;
            async move {
                think(
                    stores,
                    e,
                    e,
                    &AttachedViews(stores),
                    &ThinkArgs {
                        query: "tokio mpsc channels async".into(),
                        n: Some(top_n),
                        sparse,
                        blend,
                        ..Default::default()
                    },
                )
                .await
                .unwrap()
                .results
                .iter()
                .map(|r| r.title().to_string())
                .collect::<Vec<_>>()
            }
        };
        // Truncated pool parity: every non-sparse arm at top_k=5 returns
        // the same 5-candidate set (order may differ).
        let pool = |b: BlendConfig| async move {
            let mut v = run_cfg(Some(b.with_top_k(5)), false, 10).await;
            v.sort();
            v
        };
        let base = pool(BlendConfig::full(false)).await;
        assert_eq!(base.len(), 5);
        assert_eq!(pool(BlendConfig::dense_only()).await, base);
        assert_eq!(pool(BlendConfig::maxsim_only()).await, base);
        for prior in ["confidence", "recency", "utility"] {
            assert_eq!(
                pool(BlendConfig::without_prior(false, prior)).await,
                base,
                "{prior}"
            );
        }
        // Default (None) == full, and sparse default == full(true).
        assert_eq!(
            run_cfg(None, false, 10).await,
            run_cfg(Some(BlendConfig::full(false)), false, 10).await
        );
        assert_eq!(
            run_cfg(None, true, 10).await,
            run_cfg(Some(BlendConfig::full(true)), true, 10).await
        );
        // top_k above the per-partition fetch cap is honoured (>100 pool).
        let wide = run_cfg(Some(BlendConfig::full(false).with_top_k(150)), false, 20).await;
        assert_eq!(wide.len(), 12);
    }

    #[tokio::test]
    async fn ranking_stability_high_utility_incumbent_holds() {
        let dir = tempfile::tempdir().unwrap();
        let (p, k) = setup(&dir.path().join("b")).await;
        let e = HashEmbedder::new(DIM);
        // Identical title/body: dense+MaxSim tie exactly. The challenger
        // (a1) sorts first on tie-break (group key order); only the
        // incumbent z9's utility can hold rank 1 under the full blend.
        learn(
            &p,
            &k,
            &e,
            "a1",
            "v1",
            "same title",
            "tokio mpsc channels async shared body",
            &[],
            &[],
        )
        .await;
        learn(
            &p,
            &k,
            &e,
            "z9",
            "v9",
            "same title",
            "tokio mpsc channels async shared body",
            &[],
            &[],
        )
        .await;
        p.record_feedback("z9", brain_store::Outcome::Used, "test", None)
            .unwrap();
        p.record_feedback("z9", brain_store::Outcome::Used, "test", None)
            .unwrap();
        assert!(
            p.utility("z9").unwrap() > 0.9,
            "incumbent must be high-utility"
        );
        assert_eq!(p.utility("a1").unwrap(), 0.0);
        let stores = [store(&p, &k)];
        let top = |blend: BlendConfig| {
            let stores = &stores;
            let e = &e;
            async move {
                think(
                    stores,
                    e,
                    e,
                    &AttachedViews(stores),
                    &ThinkArgs {
                        query: "tokio mpsc channels async".into(),
                        n: Some(10),
                        blend: Some(blend),
                        ..Default::default()
                    },
                )
                .await
                .unwrap()
                .results[0]
                    .record()
                    .unwrap()
                    .to_string()
            }
        };
        assert_eq!(
            top(BlendConfig::full(false)).await,
            "b:z9",
            "utility must hold the incumbent"
        );
        // Teeth: zeroing utility lets the tie-break challenger displace it.
        assert_eq!(
            top(BlendConfig::without_prior(false, "utility")).await,
            "b:a1"
        );
    }

    #[tokio::test]
    async fn revisions_shadow_and_tombstones_vanish() {
        let dir = tempfile::tempdir().unwrap();
        let (p, k) = setup(&dir.path().join("b")).await;
        let e = HashEmbedder::new(DIM);
        learn(
            &p,
            &k,
            &e,
            "e1",
            "v1",
            "first draft",
            "alpha beta gamma",
            &[],
            &[],
        )
        .await;
        learn(
            &p,
            &k,
            &e,
            "e1",
            "v2",
            "second draft",
            "alpha beta gamma delta",
            &[],
            &[],
        )
        .await;

        let stores = [store(&p, &k)];
        let args = ThinkArgs {
            query: "alpha beta gamma".into(),
            ..Default::default()
        };
        let resp = think(&stores, &e, &e, &AttachedViews(&stores), &args)
            .await
            .unwrap();
        assert_eq!(resp.results.len(), 1, "only the current version surfaces");
        assert_eq!(resp.results[0].title(), "second draft");

        // Tombstone: gone from results entirely.
        let tomb = RecordRow {
            entity_id: "e1".into(),
            version_id: "v3".into(),
            rev: 0,
            created_at: now_ts(),
            kind: "insight".into(),
            tier: "learned".into(),
            title: "second draft".into(),
            body: String::new(),
            topics: vec![],
            tags: vec![],
            confidence: 0.8,
            needs_evidence: false,
            evidence: "[]".into(),
            links: vec![],
            origin: "{}".into(),
            tombstone: true,
            reason: Some("test".into()),
            query: None,
        };
        publish(&p, &k, tomb, vec![]).await.unwrap();
        let resp = think(&stores, &e, &e, &AttachedViews(&stores), &args)
            .await
            .unwrap();
        assert!(resp.results.is_empty());
    }

    #[tokio::test]
    async fn leads_carry_links_backlinks_and_topic_neighbors() {
        let dir = tempfile::tempdir().unwrap();
        let (p, k) = setup(&dir.path().join("b")).await;
        let e = HashEmbedder::new(DIM);
        learn(
            &p,
            &k,
            &e,
            "e1",
            "v1",
            "target",
            "unique sentinel phrase",
            &["shared/topic"],
            &[("supports", "b:e2")],
        )
        .await;
        learn(
            &p,
            &k,
            &e,
            "e2",
            "w1",
            "linked",
            "different words entirely",
            &["shared/topic"],
            &[],
        )
        .await;
        learn(
            &p,
            &k,
            &e,
            "e3",
            "x1",
            "linker",
            "other content here",
            &[],
            &[("depends_on", "b:e1")],
        )
        .await;

        let stores = [store(&p, &k)];
        let resp = think(
            &stores,
            &e,
            &e,
            &AttachedViews(&stores),
            &ThinkArgs {
                query: "unique sentinel phrase".into(),
                n: Some(1),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let top = &resp.results[0];
        assert_eq!(top.record().unwrap().to_string(), "b:e1");
        let kinds: Vec<&str> = top.leads.iter().map(|l| l.kind).collect();
        assert!(kinds.contains(&"link"), "{kinds:?}");
        assert!(kinds.contains(&"backlink"), "{kinds:?}");
        assert!(kinds.contains(&"topic-neighbor"), "{kinds:?}");
        let back = top.leads.iter().find(|l| l.kind == "backlink").unwrap();
        assert_eq!(back.target, "b:e3");
    }

    #[tokio::test]
    async fn paging_and_focus_report() {
        let dir = tempfile::tempdir().unwrap();
        let (p, k) = setup(&dir.path().join("b")).await;
        let e = HashEmbedder::new(DIM);
        for i in 0..5 {
            learn(
                &p,
                &k,
                &e,
                &format!("e{i}"),
                &format!("v{i}"),
                &format!("record {i}"),
                &format!("common words plus variant {i}"),
                &[],
                &[],
            )
            .await;
        }
        let stores = [store(&p, &k)];
        let page1 = think(
            &stores,
            &e,
            &e,
            &AttachedViews(&stores),
            &ThinkArgs {
                query: "common words".into(),
                n: Some(2),
                focus_brain: Some(n("b")),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(page1.results.len(), 2);
        assert!(page1.truncated);
        let focus = page1.focus.as_ref().unwrap();
        assert_eq!(focus.signal, "leading");
        let offset = page1.next_offset.unwrap();
        let page2 = think(
            &stores,
            &e,
            &e,
            &AttachedViews(&stores),
            &ThinkArgs {
                query: "common words".into(),
                n: Some(2),
                offset,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(page2.results.len(), 2);
        // Pages must not overlap.
        let p1: Vec<_> = page1.results.iter().map(|r| r.pointer.clone()).collect();
        assert!(page2.results.iter().all(|r| !p1.contains(&r.pointer)));
    }

    #[tokio::test]
    async fn leads_cross_partitions_and_dedup_topic_neighbors() {
        let dir = tempfile::tempdir().unwrap();
        let pa = Partition::create(&dir.path().join("a"), &manifest("a")).unwrap();
        let ka = Knowledge::open_or_create(&pa.lance_dir(), DIM)
            .await
            .unwrap();
        let pb = Partition::create(&dir.path().join("bb"), &manifest("bb")).unwrap();
        let kb = Knowledge::open_or_create(&pb.lance_dir(), DIM)
            .await
            .unwrap();
        let e = HashEmbedder::new(DIM);

        // a:e1 is the target; a:e2 shares TWO topics with it (must appear
        // once); bb:e9 links to "a:e1" from the other partition.
        learn(
            &pa,
            &ka,
            &e,
            "e1",
            "v1",
            "target",
            "unique sentinel phrase",
            &["t/one", "t/two"],
            &[],
        )
        .await;
        learn(
            &pa,
            &ka,
            &e,
            "e2",
            "w1",
            "sibling",
            "unrelated words",
            &["t/one", "t/two"],
            &[],
        )
        .await;
        learn(
            &pb,
            &kb,
            &e,
            "e9",
            "x1",
            "cross linker",
            "other content",
            &[],
            &[("depends_on", "a:e1")],
        )
        .await;

        let stores = [
            AttachedBrain {
                brain: n("a"),
                canonical: n("a"),
                partition: &pa,
                knowledge: &ka,
                window_floor: None,
            },
            AttachedBrain {
                brain: n("bb"),
                canonical: n("bb"),
                partition: &pb,
                knowledge: &kb,
                window_floor: None,
            },
        ];
        let resp = think(
            &stores,
            &e,
            &e,
            &AttachedViews(&stores),
            &ThinkArgs {
                query: "unique sentinel phrase".into(),
                n: Some(1),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let top = &resp.results[0];
        assert_eq!(top.record().unwrap().to_string(), "a:e1");
        let backs: Vec<&str> = top
            .leads
            .iter()
            .filter(|l| l.kind == "backlink")
            .map(|l| l.target.as_str())
            .collect();
        assert_eq!(backs, ["bb:e9"], "cross-partition backlink must surface");
        let neighbors: Vec<&str> = top
            .leads
            .iter()
            .filter(|l| l.kind == "topic-neighbor")
            .map(|l| l.target.as_str())
            .collect();
        assert_eq!(
            neighbors,
            ["a:e2"],
            "two shared topics must yield ONE deduped neighbor"
        );
    }

    #[tokio::test]
    async fn malformed_colbert_sinks_without_poisoning_statistics() {
        let dir = tempfile::tempdir().unwrap();
        let (p, k) = setup(&dir.path().join("b")).await;
        let e = HashEmbedder::new(DIM);
        learn(
            &p,
            &k,
            &e,
            "e1",
            "v1",
            "relevant",
            "query words match here",
            &[],
            &[],
        )
        .await;
        learn(
            &p,
            &k,
            &e,
            "e2",
            "w1",
            "other",
            "different content",
            &[],
            &[],
        )
        .await;

        // A corrupted row whose MaxSim is guaranteed non-finite: for every
        // dimension d, one token row with +inf at d and one with -inf at d
        // (zeros elsewhere). Any nonzero query component then produces a
        // +inf dot on one of the pair, which the zero-floor keeps.
        let zero = half::f16::ZERO.to_le_bytes();
        let mut blob = Vec::new();
        for d in 0..DIM {
            for inf in [half::f16::INFINITY, half::f16::NEG_INFINITY] {
                for j in 0..DIM {
                    if j == d {
                        blob.extend_from_slice(&inf.to_le_bytes());
                    } else {
                        blob.extend_from_slice(&zero);
                    }
                }
            }
        }
        let dense = e
            .embed_docs(&["query words match here".to_string()])
            .await
            .unwrap()
            .remove(0);
        let record_row = RecordRow {
            entity_id: "e3".into(),
            version_id: "x1".into(),
            rev: 0,
            created_at: now_ts(),
            kind: "insight".into(),
            tier: "learned".into(),
            title: "corrupted".into(),
            body: "query words match here".into(),
            topics: vec![],
            tags: vec![],
            confidence: 1.0,
            needs_evidence: false,
            evidence: "[]".into(),
            links: vec![],
            origin: "{}".into(),
            tombstone: false,
            reason: None,
            query: None,
        };
        let chunk_row = ChunkRow {
            version_id: "x1".into(),
            entity_id: "e3".into(),
            chunk_index: 0,
            breadcrumb: String::new(),
            text: "query words match here".into(),
            dense: Some(dense),
            colbert: Some(blob),
            colbert_tokens: (2 * DIM) as i32,
            created_at: now_ts(),
            tier: "learned".into(),
            kind: "insight".into(),
            topics: vec![],
            tags: vec![],
            confidence: 1.0,
        };
        publish(&p, &k, record_row, vec![chunk_row]).await.unwrap();

        let stores = [store(&p, &k)];
        let resp = think(
            &stores,
            &e,
            &e,
            &AttachedViews(&stores),
            &ThinkArgs {
                query: "query words match here".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(
            resp.results.len(),
            2,
            "the corrupted candidate is dropped, not ranked"
        );
        assert_eq!(
            resp.results[0].record().unwrap().to_string(),
            "b:e1",
            "finite scores must still rank normally"
        );
        assert!(resp
            .results
            .iter()
            .all(|r| r.record().unwrap().to_string() != "b:e3"));
    }

    #[tokio::test]
    async fn irrelevant_brain_truncates_out_and_reads_absent() {
        let dir = tempfile::tempdir().unwrap();
        let pa = Partition::create(&dir.path().join("a"), &manifest("a")).unwrap();
        let ka = Knowledge::open_or_create(&pa.lance_dir(), DIM)
            .await
            .unwrap();
        let pb = Partition::create(&dir.path().join("bb"), &manifest("bb")).unwrap();
        let kb = Knowledge::open_or_create(&pb.lance_dir(), DIM)
            .await
            .unwrap();
        let e = HashEmbedder::new(DIM);

        // Brain a: more on-theme records than the global pool holds.
        for i in 0..105 {
            learn(
                &pa,
                &ka,
                &e,
                &format!("e{i}"),
                &format!("v{i}"),
                &format!("theme {i}"),
                &format!("shared theme words appear variant {i}"),
                &[],
                &[],
            )
            .await;
        }
        // Brain bb: a few records with fully disjoint vocabulary.
        for i in 0..3 {
            learn(
                &pb,
                &kb,
                &e,
                &format!("z{i}"),
                &format!("y{i}"),
                &format!("offtopic {i}"),
                &format!("completely unrelated botanical trivia {i}"),
                &[],
                &[],
            )
            .await;
        }

        let stores = [
            AttachedBrain {
                brain: n("a"),
                canonical: n("a"),
                partition: &pa,
                knowledge: &ka,
                window_floor: None,
            },
            AttachedBrain {
                brain: n("bb"),
                canonical: n("bb"),
                partition: &pb,
                knowledge: &kb,
                window_floor: None,
            },
        ];
        let resp = think(
            &stores,
            &e,
            &e,
            &AttachedViews(&stores),
            &ThinkArgs {
                query: "shared theme words appear".into(),
                focus_brain: Some(n("bb")),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let focus = resp.focus.as_ref().unwrap();
        assert_eq!(
            focus.signal, "absent",
            "an attached-but-irrelevant brain must truncate out of the global pool"
        );
        assert!(!resp.coverage.contains_key(&n("bb")));
    }

    #[tokio::test]
    async fn partition_prefix_and_joint_maxsim() {
        let dir = tempfile::tempdir().unwrap();
        let (pa, ka) = setup(&dir.path().join("a")).await;
        let pb = Partition::create(&dir.path().join("bb"), &manifest("bb")).unwrap();
        let kb = Knowledge::open_or_create(&pb.lance_dir(), DIM)
            .await
            .unwrap();
        let stores = [
            store(&pa, &ka),
            AttachedBrain {
                brain: n("bb"),
                canonical: n("bb"),
                partition: &pb,
                knowledge: &kb,
                window_floor: None,
            },
        ];
        let rows = RowQuery {
            collection: "items".into(),
            filters: vec![],
            ready: false,
        };
        let mut full = vec![];
        for (idx, store) in stores.iter().enumerate() {
            for i in 0..7 {
                store
                    .partition
                    .ledger()
                    .add(
                        &brain_store::NewItem {
                            item_type: "task".into(),
                            title: format!("task {i}"),
                            ..Default::default()
                        },
                        "test",
                    )
                    .unwrap();
            }
            // Force ties within and across both partitions on this private fixture.
            rusqlite::Connection::open(store.partition.dir().join("state.sqlite"))
                .unwrap()
                .execute("UPDATE items SET updated_at = '2026-01-01T00:00:00Z'", [])
                .unwrap();
            for row in store.partition.select_rows(&rows, None).unwrap().unwrap() {
                full.push((idx, row.row_ref));
            }
        }
        full.sort_by_key(|(idx, key)| (*idx, std::cmp::Reverse(key.clone())));
        for offset in 0..=15 {
            for size in [0, 1, 3, 8, usize::MAX] {
                let args = ThinkArgs {
                    offset,
                    n: Some(size),
                    ..Default::default()
                };
                let (hits, ranked) = exact_candidates(&stores, &rows, &args).unwrap();
                let actual: Vec<_> = ranked
                    .iter()
                    .skip(offset)
                    .take(size.max(1).saturating_add(1))
                    .map(|&i| hits[i].found.pointer.to_string())
                    .collect();
                let expected: Vec<_> = full
                    .iter()
                    .skip(offset)
                    .take(size.max(1).saturating_add(1))
                    .map(|(idx, key)| format!("{}:{key}", stores[*idx].brain))
                    .collect();
                assert_eq!(actual, expected, "offset {offset}, size {size}");
            }
        }

        // Same group ID in two brains survives grouping. A separate z-score
        // per singleton pool would be zero for BOTH of these candidates.
        let e = HashEmbedder::new(DIM);
        for (store, text) in stores.iter().zip(["botanical trivia", "path cost"]) {
            learn(
                store.partition,
                store.knowledge,
                &e,
                "same",
                "v1",
                text,
                text,
                &[],
                &[],
            )
            .await;
        }
        let args = ThinkArgs {
            query: "path cost".into(),
            blend: Some(BlendConfig::maxsim_only()),
            ..Default::default()
        };
        let (candidates, ranked, _) = semantic_candidates(&stores, &e, &e, &args).await.unwrap();
        assert_eq!(ranked.len(), 2);
        let (winner, other) = (&candidates[ranked[0]], &candidates[ranked[1]]);
        assert_eq!((winner.brain_idx, other.brain_idx), (1, 0));
        assert!(winner.maxsim.unwrap() > other.maxsim.unwrap());
        assert!(winner.blended > 0. && other.blended < 0.);
    }

    /// `where` alone pages through EVERY match: no per-partition cap ends
    /// the listing early or reports it complete.
    #[tokio::test]
    async fn exact_where_pages_past_a_thousand_rows() {
        let dir = tempfile::tempdir().unwrap();
        let (p, k) = setup(&dir.path().join("b")).await;
        let e = HashEmbedder::new(DIM);
        for i in 0..1005 {
            p.ledger()
                .add(
                    &brain_store::NewItem {
                        item_type: "task".into(),
                        title: format!("task {i}"),
                        ..Default::default()
                    },
                    "t",
                )
                .unwrap();
        }
        let stores = [store(&p, &k)];
        let page = |offset: usize, n: usize| ThinkArgs {
            n: Some(n),
            offset,
            budget_tokens: Some(1_000_000),
            rows: Some(RowQuery {
                collection: "items".into(),
                filters: vec![],
                ready: false,
            }),
            ..Default::default()
        };
        let near_end = think(&stores, &e, &e, &AttachedViews(&stores), &page(995, 5))
            .await
            .unwrap();
        assert_eq!(near_end.results.len(), 5);
        assert!(near_end.truncated);
        assert_eq!(near_end.next_offset, Some(1000));
        let last = think(&stores, &e, &e, &AttachedViews(&stores), &page(1000, 10))
            .await
            .unwrap();
        assert_eq!(last.results.len(), 5, "the five rows past 1000");
        assert!(!last.truncated);
    }

    /// A selection too large to prefilter is ranked by a filtered full
    /// scan — the same answer as the prefilter, never a subset.
    #[tokio::test]
    async fn large_where_selections_rank_the_whole_selection() {
        use brain_store::StateRow;
        let dir = tempfile::tempdir().unwrap();
        let (_p, k) = setup(&dir.path().join("b")).await;
        let e = HashEmbedder::new(DIM);
        let texts = [
            "wire format frames",
            "wire format for imports",
            "lance schema columns",
            "garden tomatoes",
            "wire protocol keepalive",
            "compaction of fragments",
        ];
        for (i, t) in texts.iter().enumerate() {
            let dense = e.embed_docs(&[t.to_string()]).await.unwrap().remove(0);
            k.upsert_state_projection(&StateRow {
                row_ref: format!("items:{i}"),
                text: t.to_string(),
                dense: Some(dense),
                colbert: None,
                colbert_tokens: 0,
                description_hash: crate::hash::content_hash(t),
                embedded_at: now_ts(),
            })
            .await
            .unwrap();
        }
        let q = e.embed_query("wire format").await.unwrap();
        let selected: Vec<String> = [0, 1, 3, 4].iter().map(|i| format!("items:{i}")).collect();
        let refs = |hits: Vec<brain_store::StateHit>| -> Vec<String> {
            hits.into_iter().map(|h| h.row_ref).collect()
        };
        let prefiltered = refs(
            crate::bridges::row::rank_within(&k, &q, &selected, 10)
                .await
                .unwrap(),
        );
        let scanned = refs(
            crate::bridges::row::rank_within(&k, &q, &selected, 2)
                .await
                .unwrap(),
        );
        assert_eq!(prefiltered, scanned);
        assert_eq!(prefiltered.len(), 4, "only the selection: {prefiltered:?}");
        assert!(!prefiltered.contains(&"items:2".to_string()));
    }

    /// A combined search refuses a collection no searched brain declares,
    /// exactly as `where` alone does.
    #[tokio::test]
    async fn where_with_text_refuses_an_undeclared_collection() {
        let dir = tempfile::tempdir().unwrap();
        let (p, k) = setup(&dir.path().join("b")).await;
        let e = HashEmbedder::new(DIM);
        let stores = [store(&p, &k)];
        for query in ["", "anything at all"] {
            let err = think(
                &stores,
                &e,
                &e,
                &AttachedViews(&stores),
                &ThinkArgs {
                    query: query.into(),
                    rows: Some(RowQuery {
                        collection: "nope".into(),
                        filters: vec![],
                        ready: false,
                    }),
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
            assert!(
                err.to_string().contains("no collection"),
                "{query:?}: {err}"
            );
        }
    }

    #[tokio::test]
    async fn collection_rows_inline_only_unprojected_fields_charge_them_and_carry_backlinks() {
        use crate::envelope::Payload;
        use brain_store::{CollectionSchema, StateRow};
        let dir = tempfile::tempdir().unwrap();
        let (p, k) = setup(&dir.path().join("b")).await;
        let e = HashEmbedder::new(DIM);

        let schema: CollectionSchema = serde_json::from_value(serde_json::json!({ "fields": [
            { "name": "title", "kind": "string", "project": true },
            { "name": "rationale", "kind": "text", "project": true },
            { "name": "status", "kind": "string" },
            { "name": "notes", "kind": "text" },
        ]}))
        .unwrap();
        p.collections().declare("decisions", &schema, "").unwrap();
        let body = serde_json::json!({
            "title": "adopt lance for vectors",
            "rationale": "columnar storage with versioned appends",
            "status": "accepted",
            "notes": "word ".repeat(400),
        });
        let doc = p
            .collections()
            .put("decisions", "adr-1", body.clone())
            .unwrap();
        let text = schema.projection_text(&doc.body).unwrap();
        let dense = e
            .embed_docs(std::slice::from_ref(&text))
            .await
            .unwrap()
            .remove(0);
        let mat = encoder_docs(&e, &text).await;
        k.upsert_state_projection(&StateRow {
            row_ref: "decisions:adr-1".into(),
            text: text.clone(),
            dense: Some(dense),
            colbert: Some(colbert_to_f16_bytes(&mat)),
            colbert_tokens: mat.tokens() as i32,
            description_hash: crate::hash::content_hash(&text),
            embedded_at: now_ts(),
        })
        .await
        .unwrap();

        // A record citing the row: its backlink rides the row envelope.
        let mut cite = RecordRow {
            entity_id: "e9".into(),
            version_id: "v9".into(),
            rev: 0,
            created_at: now_ts(),
            kind: "insight".into(),
            tier: "learned".into(),
            title: "why lance".into(),
            body: "the decision record explains the storage choice".into(),
            topics: vec![],
            tags: vec![],
            confidence: 0.7,
            needs_evidence: false,
            evidence: "[]".into(),
            links: vec![],
            origin: "{}".into(),
            tombstone: false,
            reason: None,
            query: None,
        };
        cite.evidence =
            serde_json::json!([{ "type": "record", "ref": "b:decisions:adr-1" }]).to_string();
        publish(&p, &k, cite, vec![]).await.unwrap();

        let stores = [store(&p, &k)];
        let resp = think(
            &stores,
            &e,
            &e,
            &AttachedViews(&stores),
            &ThinkArgs {
                query: "adopt lance for vectors columnar storage".into(),
                budget_tokens: Some(100_000),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let hit = resp
            .results
            .iter()
            .find(|r| r.is_row())
            .expect("the document is found through its projection");
        let Payload::Row {
            row,
            projection_stale,
            ..
        } = &hit.payload
        else {
            unreachable!()
        };
        assert_eq!(*projection_stale, Some(false));
        assert!(hit.excerpt.contains("adopt lance"));
        // Projected fields live in the excerpt only; the rest inline.
        assert!(
            row.get("title").is_none() && row.get("rationale").is_none(),
            "{row}"
        );
        assert_eq!(row["status"], "accepted");
        assert!(row.get("notes").is_some());
        // The inline payload is charged: the 400-word note alone dwarfs the
        // fixed overhead.
        assert!(
            hit.cost >= brain_core::chunk::est_tokens(&row.to_string()),
            "cost {} must include the row payload",
            hit.cost
        );
        let back: Vec<(&str, &str)> = hit
            .leads
            .iter()
            .map(|l| (l.kind, l.target.as_str()))
            .collect();
        assert!(back.contains(&("backlink", "b:e9")), "{back:?}");
    }

    /// M1 contract (adversarial CJK): a budget-respecting page's charged
    /// total never exceeds the budget (single-first-envelope exception
    /// aside), and every CJK excerpt is charged at the corrected rate —
    /// well above the legacy `est_tokens` price that allowed ~2.5x
    /// overflow.
    #[tokio::test]
    async fn cjk_page_respects_budget_under_corrected_accounting() {
        let dir = tempfile::tempdir().unwrap();
        let (p, k) = setup(&dir.path().join("b")).await;
        let e = HashEmbedder::new(DIM);
        let body = "向量 检索 系统 文档 ".repeat(40);
        for i in 0..4 {
            learn(
                &p,
                &k,
                &e,
                &format!("c{i}"),
                &format!("cv{i}"),
                "vector search notes",
                &body,
                &[],
                &[],
            )
            .await;
        }
        let stores = [store(&p, &k)];
        let budget = 1000usize;
        let resp = think(
            &stores,
            &e,
            &e,
            &AttachedViews(&stores),
            &ThinkArgs {
                query: "向量 检索 系统".into(),
                n: Some(8),
                budget_tokens: Some(budget),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert!(!resp.results.is_empty(), "CJK records must be found");
        let spent: usize = resp.results.iter().map(|r| r.cost).sum();
        assert!(
            spent <= budget || resp.results.len() == 1,
            "page charged {spent} over budget {budget} with {} envelopes",
            resp.results.len()
        );
        let legacy_mode = brain_core::chunk::AccountingMode::from_env()
            == brain_core::chunk::AccountingMode::LegacyEst;
        for r in &resp.results {
            let legacy = brain_core::chunk::est_tokens(&r.excerpt);
            if legacy_mode {
                assert!(
                    r.cost >= legacy + crate::envelope::LEGACY_ENVELOPE_OVERHEAD_TOKENS,
                    "legacy cost {} vs legacy {legacy}",
                    r.cost
                );
            } else {
                assert!(
                    r.cost > legacy + crate::envelope::ENVELOPE_OVERHEAD_TOKENS,
                    "CJK excerpt under-corrected: cost {} vs legacy {legacy}",
                    r.cost
                );
            }
            // Recount of the serialised envelope stays within the
            // recalibrated overhead allowance of the charged cost.
            let serialised = serde_json::to_string(r).unwrap();
            let recount = if legacy_mode {
                brain_core::chunk::est_tokens(&serialised)
            } else {
                brain_core::chunk::TokenCounter::count_as(
                    &serialised,
                    brain_core::chunk::ContentClass::Json,
                )
            };
            assert!(
                recount <= r.cost + crate::envelope::envelope_overhead_tokens() + 32,
                "recount {recount} vs charged {}",
                r.cost
            );
        }
    }

    // M9: point-in-time returns the version valid then, labelled stale;
    // current think returns the revision; as-of before any version is an
    // empty page, not an error.
    #[tokio::test]
    async fn as_of_returns_version_valid_then_labelled_stale() {
        let dir = tempfile::tempdir().unwrap();
        let (p, k) = setup(&dir.path().join("b")).await;
        let e = HashEmbedder::new(DIM);
        learn_timed(
            &p,
            &k,
            &e,
            "e1",
            "v1",
            "deploy target",
            "alpha quixotic zephyr staging endpoint",
            "2024-01-01T00:00:00.000000Z",
            false,
        )
        .await;
        learn_timed(
            &p,
            &k,
            &e,
            "e1",
            "v2",
            "deploy target",
            "beta ordinary production endpoint",
            "2024-06-01T00:00:00.000000Z",
            false,
        )
        .await;
        let stores = [store(&p, &k)];
        let as_of = chrono::DateTime::parse_from_rfc3339("2024-03-01T00:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        let old = think(
            &stores,
            &e,
            &e,
            &AttachedViews(&stores),
            &ThinkArgs {
                query: "alpha quixotic zephyr".into(),
                as_of: Some(as_of),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(old.as_of.as_deref(), Some("2024-03-01T00:00:00+00:00"));
        assert_eq!(old.results.len(), 1);
        assert!(old.results[0].excerpt.contains("alpha quixotic"));
        match &old.results[0].payload {
            crate::envelope::Payload::Chunk { stale, .. } => {
                assert!(stale, "old version must be labelled stale")
            }
            other => panic!("expected chunk, got {other:?}"),
        }
        // Serialised contract: as_of carried, abstention absent.
        let v = serde_json::to_value(&old).unwrap();
        assert!(v.get("as_of").is_some() && v.get("abstention").is_none());
        let now = think(
            &stores,
            &e,
            &e,
            &AttachedViews(&stores),
            &ThinkArgs {
                query: "beta ordinary production".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert!(now.as_of.is_none());
        assert!(now
            .results
            .iter()
            .any(|r| r.excerpt.contains("beta ordinary")));
        let before = think(
            &stores,
            &e,
            &e,
            &AttachedViews(&stores),
            &ThinkArgs {
                query: "alpha".into(),
                as_of: Some(
                    chrono::DateTime::parse_from_rfc3339("2020-01-01T00:00:00Z")
                        .unwrap()
                        .with_timezone(&chrono::Utc),
                ),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert!(
            before.results.is_empty(),
            "as-of before any record: empty, not error"
        );
        // Negative: as_of with `where`, and as_of with an empty query,
        // refuse loudly rather than silently ignoring one side.
        assert!(think(
            &stores,
            &e,
            &e,
            &AttachedViews(&stores),
            &ThinkArgs {
                query: "alpha".into(),
                as_of: Some(as_of),
                rows: Some(serde_json::from_value(serde_json::json!({})).unwrap()),
                ..Default::default()
            }
        )
        .await
        .is_err());
        assert!(think(
            &stores,
            &e,
            &e,
            &AttachedViews(&stores),
            &ThinkArgs {
                query: " ".into(),
                as_of: Some(as_of),
                ..Default::default()
            }
        )
        .await
        .is_err());
        // Chain follow shows intervals.
        let chain = crate::bridge::follow(
            &stores[0],
            &AttachedViews(&stores),
            &Pointer::parse("b:e1").unwrap(),
            Some("chain"),
            &crate::bridge::FollowOpts::default(),
        )
        .await
        .unwrap();
        let vs = chain["versions"].as_array().unwrap();
        assert_eq!(vs.len(), 2);
        assert_eq!(vs[0]["valid_to"], vs[1]["valid_from"]);
        assert!(vs[1]["valid_to"].is_null() && vs[1]["current"] == true);
    }

    // M9 abstention: shadowed-only and tombstoned-only matches signal
    // typed abstention and never surface the stale entity as a result.
    #[tokio::test]
    async fn abstention_signals_shadowed_and_tombstoned_only() {
        let dir = tempfile::tempdir().unwrap();
        let (p, k) = setup(&dir.path().join("b")).await;
        let e = HashEmbedder::new(DIM);
        learn_timed(
            &p,
            &k,
            &e,
            "e1",
            "v1",
            "old note",
            "xylophone quasar obsolete term",
            "2024-01-01T00:00:00.000000Z",
            false,
        )
        .await;
        learn_timed(
            &p,
            &k,
            &e,
            "e1",
            "v2",
            "new note",
            "fresh current wording here",
            "2024-02-01T00:00:00.000000Z",
            false,
        )
        .await;
        learn_timed(
            &p,
            &k,
            &e,
            "e2",
            "w1",
            "gone note",
            "zeppelin lantern forgotten term",
            "2024-01-01T00:00:00.000000Z",
            false,
        )
        .await;
        learn_timed(
            &p,
            &k,
            &e,
            "e2",
            "w2",
            "gone note",
            "",
            "2024-02-01T00:00:00.000000Z",
            true,
        )
        .await;
        let stores = [store(&p, &k)];
        let shadowed = think(
            &stores,
            &e,
            &e,
            &AttachedViews(&stores),
            &ThinkArgs {
                query: "xylophone quasar".into(),
                abstention: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let sig = shadowed.abstention.expect("shadowed-only must signal");
        assert_eq!(sig.reason, "shadowed_only");
        assert_eq!(sig.refs, vec!["b:e1".to_string()]);
        let tomb = think(
            &stores,
            &e,
            &e,
            &AttachedViews(&stores),
            &ThinkArgs {
                query: "zeppelin lantern".into(),
                abstention: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let sig = tomb.abstention.expect("tombstoned-only must signal");
        assert_eq!(sig.reason, "tombstoned_only");
        assert_eq!(sig.refs, vec!["b:e2".to_string()]);
        assert!(tomb
            .results
            .iter()
            .all(|r| r.record().map(|p| p.to_string()) != Some("b:e2".to_string())));
        // Flag off: no signal field at all (default byte-identical).
        let off = think(
            &stores,
            &e,
            &e,
            &AttachedViews(&stores),
            &ThinkArgs {
                query: "zeppelin lantern".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert!(off.abstention.is_none());
        let v = serde_json::to_value(&off).unwrap();
        assert!(v.get("abstention").is_none() && v.get("as_of").is_none());
        // Negative control: a live record covering the query alongside a
        // shadowed match elsewhere means the query is answered — no signal.
        learn_timed(
            &p,
            &k,
            &e,
            "e3",
            "x1",
            "live note",
            "xylophone quasar live answer",
            "2024-01-01T00:00:00.000000Z",
            false,
        )
        .await;
        let live = think(
            &stores,
            &e,
            &e,
            &AttachedViews(&stores),
            &ThinkArgs {
                query: "xylophone quasar".into(),
                abstention: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert!(
            live.abstention.is_none(),
            "live coverage must suppress abstention: {:?}",
            live.abstention.map(|s| s.reason)
        );
        // Mixed shadowed + tombstoned in one query: both classes named.
        learn_timed(
            &p,
            &k,
            &e,
            "e4",
            "y1",
            "mix old",
            "sharedterm shadowedalpha obsolete",
            "2024-01-01T00:00:00.000000Z",
            false,
        )
        .await;
        learn_timed(
            &p,
            &k,
            &e,
            "e4",
            "y2",
            "mix new",
            "replacement wording entirely",
            "2024-02-01T00:00:00.000000Z",
            false,
        )
        .await;
        learn_timed(
            &p,
            &k,
            &e,
            "e5",
            "z1",
            "mix gone",
            "sharedterm tombedbeta obsolete",
            "2024-01-01T00:00:00.000000Z",
            false,
        )
        .await;
        learn_timed(
            &p,
            &k,
            &e,
            "e5",
            "z2",
            "mix gone",
            "",
            "2024-02-01T00:00:00.000000Z",
            true,
        )
        .await;
        let mixed = think(
            &stores,
            &e,
            &e,
            &AttachedViews(&stores),
            &ThinkArgs {
                query: "sharedterm shadowedalpha tombedbeta".into(),
                abstention: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        // Coverage needs a majority per doc: shadowed doc covers 2/3,
        // tombstoned covers 2/3 — both signal.
        assert_eq!(
            mixed.abstention.as_ref().map(|s| s.reason),
            Some("shadowed_and_tombstoned"),
            "{:?}",
            mixed.abstention.map(|s| s.refs)
        );
        // `where` hybrid never runs abstention.
        let hybrid = think(
            &stores,
            &e,
            &e,
            &AttachedViews(&stores),
            &ThinkArgs {
                query: "zeppelin lantern".into(),
                abstention: true,
                rows: Some(serde_json::from_value(serde_json::json!({})).unwrap()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert!(hybrid.abstention.is_none());
        // Punctuation-only query: no signal, no error.
        let punct = think(
            &stores,
            &e,
            &e,
            &AttachedViews(&stores),
            &ThinkArgs {
                query: "the and of".into(),
                abstention: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert!(punct.abstention.is_none());
    }

    #[tokio::test]
    async fn historical_as_of_scores_later_chunks_and_lexical_skips_superseded_revisions() {
        let dir = tempfile::tempdir().unwrap();
        let (p, k) = setup(&dir.path().join("b")).await;
        let e = HashEmbedder::new(DIM);

        let mut multi_chunk_body = String::from("# Intro\n\n");
        for i in 0..140 {
            multi_chunk_body.push_str(&format!("filler paragraph word_{i} padding text. "));
        }
        multi_chunk_body.push_str("\n\n# DeepSection\n\nquartz_periscope_anchor target detail.");
        learn_timed(
            &p,
            &k,
            &e,
            "deep1",
            "v1",
            "multi chunk record",
            &multi_chunk_body,
            "2024-01-10T00:00:00.000000Z",
            false,
        )
        .await;
        // Supersede deep1 later so historical `as_of` exercises its snapshot chunker.
        learn_timed(
            &p,
            &k,
            &e,
            "deep1",
            "v2",
            "multi chunk record",
            "short replacement body",
            "2024-03-01T00:00:00.000000Z",
            false,
        )
        .await;

        let stores = [store(&p, &k)];
        let hist = think(
            &stores,
            &e,
            &e,
            &AttachedViews(&stores),
            &ThinkArgs {
                query: "quartz_periscope_anchor".into(),
                as_of: Some("2024-02-01T00:00:00.000000Z".parse().unwrap()),
                sparse: true,
                n: Some(5),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(hist.results[0].record().unwrap().to_string(), "b:deep1");
        match &hist.results[0].payload {
            Payload::Chunk { chunk_index, .. } => {
                assert!(
                    *chunk_index >= 1,
                    "expected match from later chunk, got {chunk_index}"
                );
            }
            other => panic!("expected chunk payload, got {other:?}"),
        }

        // Write multiple superseded revisions bearing a distinct lexical token, plus one live record.
        for rev in 0..8 {
            learn_timed(
                &p,
                &k,
                &e,
                "churn",
                &format!("c{rev}"),
                "churning note",
                "cobalt_azimuth_beacon historical draft",
                &format!("2024-01-{:02}T00:00:00.000000Z", rev + 1),
                false,
            )
            .await;
        }
        learn_timed(
            &p,
            &k,
            &e,
            "churn",
            "c_final",
            "churning note",
            "unrelated current wording",
            "2024-02-15T00:00:00.000000Z",
            false,
        )
        .await;
        learn_timed(
            &p,
            &k,
            &e,
            "live_beacon",
            "lb1",
            "active beacon",
            "cobalt_azimuth_beacon active specification",
            "2024-02-20T00:00:00.000000Z",
            false,
        )
        .await;

        let live = think(
            &stores,
            &e,
            &e,
            &AttachedViews(&stores),
            &ThinkArgs {
                query: "cobalt_azimuth_beacon".into(),
                sparse: true,
                blend: Some(BlendConfig::default().with_top_k(2)),
                n: Some(2),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert!(
            live.results
                .iter()
                .any(|r| r.record().unwrap().to_string() == "b:live_beacon"),
            "live lexical match should not be crowded out by superseded revisions"
        );
    }
}
