//! Two-stage retrieval (§5.3) + progressive disclosure (§5.6).
//!
//! Dense cosine top-K over chunks (exact brute force — design-conformant
//! below ~10k rows, §4) → MaxSim rerank → §5.3 score blend → record-level
//! envelopes under a token budget with cursor paging, leads, and expand views.

use std::collections::BTreeMap;
use std::sync::Arc;

use brain_core::chunk::{chunk, est_tokens, Chunk, ContentType, DEFAULT_MAX_TOKENS};
use brain_core::record::{BrainId, Kind, Record, RecordId};
use chrono::{DateTime, Utc};
use serde::Serialize;

use crate::{
    mean_sd, Embedder, LateInteractionEncoder, NaiveMaxSim, Reranker, Result, TokenMatrix,
};

/// One embedded chunk in the search surface. Vectors are `Arc`-shared with
/// the persistent cache (vectors.rs) — the corpus's embeddings are the
/// daemon's dominant memory consumer, and an owned copy here doubled it.
pub struct IndexedChunk {
    pub brain: BrainId,
    pub record: RecordId,
    pub chunk: Chunk,
    pub dense: Arc<Vec<f32>>,
    pub tokens: Arc<TokenMatrix>,
}

/// The in-memory search surface over a set of attached brains, built from
/// store snapshots. Rebuilt when versions change (v0; Lance ANN later).
pub struct Index {
    pub chunks: Vec<IndexedChunk>,
    pub records: BTreeMap<RecordId, Record>,
    /// target record → records whose links point at it. Precomputed at build:
    /// deriving backlinks by scanning every record per emitted envelope made
    /// leads O(records × results) on every think.
    pub(crate) backlinks: BTreeMap<RecordId, Vec<RecordId>>,
    /// topic → records carrying it (same precomputation, for topic-neighbor
    /// leads).
    pub(crate) topic_members: BTreeMap<String, Vec<RecordId>>,
}

/// The embedded text for a chunk: title + chunk body. The vector cache keys
/// on this exact string — any divergence between build paths silently
/// invalidates every cached vector (a full corpus re-embed), so there is
/// exactly one definition.
pub fn embed_text(title: &str, chunk_text: &str) -> String {
    format!("{title} {chunk_text}")
}

/// Atomic kinds carry contractually small bodies (§3.3) — one chunk, body
/// as excerpt. Source/long bodies fragment per the research spec.
fn content_type(r: &Record) -> ContentType {
    if r.tags.iter().any(|t| t == "code") {
        ContentType::Code
    } else {
        ContentType::Markdown
    }
}

/// Write-time embedding batch size: fewer model calls, bounded memory (§5.2).
const EMBED_BATCH: usize = 64;

impl Index {
    /// Build the search surface. Without an embedder/encoder the index is
    /// built without vectors — the vector-backfill path (vectors.rs) uses that
    /// to construct the shell before embedding; `think` requires an embedder.
    pub async fn build(
        records: impl IntoIterator<Item = (BrainId, Record)>,
        embedder: Option<&dyn Embedder>,
        encoder: Option<&dyn LateInteractionEncoder>,
    ) -> Result<Self> {
        let mut pending: Vec<(BrainId, RecordId, Chunk, String)> = Vec::new();
        let mut map = BTreeMap::new();
        for (brain, r) in records {
            let pieces: Vec<Chunk> =
                if r.kind == Kind::Source || est_tokens(&r.body) > DEFAULT_MAX_TOKENS {
                    chunk(&r.body, content_type(&r), DEFAULT_MAX_TOKENS)
                } else {
                    vec![Chunk {
                        index: 0,
                        breadcrumb: String::new(),
                        text: r.body.clone(),
                    }]
                };
            for c in pieces {
                let text = embed_text(&r.title, &c.text);
                pending.push((brain.clone(), r.id, c, text));
            }
            map.insert(r.id, r);
        }

        let (dense, tokens) = match (embedder, encoder) {
            (Some(e), Some(enc)) => {
                let texts: Vec<String> = pending.iter().map(|(_, _, _, t)| t.clone()).collect();
                embed_isolated(&texts, e, enc).await
            }
            _ => {
                let no_dense = Arc::new(Vec::new());
                let no_tokens = Arc::new(TokenMatrix {
                    dim: 0,
                    data: Vec::new(),
                });
                (
                    vec![no_dense; pending.len()],
                    vec![no_tokens; pending.len()],
                )
            }
        };

        let chunks = pending
            .into_iter()
            .zip(dense)
            .zip(tokens)
            .map(
                |(((brain, record, chunk, _), dense), tokens)| IndexedChunk {
                    brain,
                    record,
                    chunk,
                    dense,
                    tokens,
                },
            )
            .collect();
        Ok(Self::assemble_surface(chunks, map))
    }

    /// Finish an index from its chunks + record map: precompute the lead
    /// maps (backlinks, topic membership) that `leads_for` reads per result.
    pub(crate) fn assemble_surface(
        chunks: Vec<IndexedChunk>,
        records: BTreeMap<RecordId, Record>,
    ) -> Self {
        let mut backlinks: BTreeMap<RecordId, Vec<RecordId>> = BTreeMap::new();
        let mut topic_members: BTreeMap<String, Vec<RecordId>> = BTreeMap::new();
        for r in records.values() {
            for link in &r.links {
                backlinks.entry(link.to.record).or_default().push(r.id);
            }
            if !r.tombstone {
                for t in &r.topics {
                    topic_members.entry(t.clone()).or_default().push(r.id);
                }
            }
        }
        Self {
            chunks,
            records,
            backlinks,
            topic_members,
        }
    }
}

/// Embed a batch with per-text failure isolation. A batch error retries
/// text-by-text; a text that still fails is indexed WITHOUT vectors (empty
/// dense — stage 1 skips it) and warned about. Propagating the error instead
/// would let one unembeddable record take think/learn down for every brain
/// in the attach set until the record is hunted down and removed.
pub(crate) async fn embed_isolated(
    texts: &[String],
    embedder: &dyn Embedder,
    encoder: &dyn LateInteractionEncoder,
) -> (Vec<Arc<Vec<f32>>>, Vec<Arc<TokenMatrix>>) {
    let no_dense: Arc<Vec<f32>> = Arc::new(Vec::new());
    let no_tokens = Arc::new(TokenMatrix {
        dim: 0,
        data: Vec::new(),
    });
    let mut dense: Vec<Arc<Vec<f32>>> = Vec::with_capacity(texts.len());
    let mut tokens: Vec<Arc<TokenMatrix>> = Vec::with_capacity(texts.len());
    for batch in texts.chunks(EMBED_BATCH) {
        let d = embedder.embed_docs(batch).await;
        let t = encoder.encode_docs(batch).await;
        match (d, t) {
            (Ok(d), Ok(t)) if d.len() == batch.len() && t.len() == batch.len() => {
                dense.extend(d.into_iter().map(Arc::new));
                tokens.extend(t.into_iter().map(Arc::new));
            }
            _ => {
                for text in batch {
                    let one = std::slice::from_ref(text);
                    let d = embedder.embed_docs(one).await;
                    let t = encoder.encode_docs(one).await;
                    match (d, t) {
                        (Ok(mut d), Ok(mut t)) if d.len() == 1 && t.len() == 1 => {
                            dense.push(Arc::new(d.pop().expect("len checked")));
                            tokens.push(Arc::new(t.pop().expect("len checked")));
                        }
                        (d, t) => {
                            let why = d
                                .err()
                                .or_else(|| t.err())
                                .map(|e| e.to_string())
                                .unwrap_or_else(|| "batch shape mismatch".into());
                            tracing::warn!(
                                text = %text.chars().take(60).collect::<String>(),
                                "chunk unembeddable — indexed without vectors: {why}"
                            );
                            dense.push(Arc::clone(&no_dense));
                            tokens.push(Arc::clone(&no_tokens));
                        }
                    }
                }
            }
        }
    }
    (dense, tokens)
}

#[derive(Debug, Clone, Default)]
pub struct Filter {
    pub kind: Option<Kind>,
    pub topics: Vec<String>,
    pub tags: Vec<String>,
    pub min_confidence: Option<f32>,
}

#[derive(Debug, Clone, Default)]
pub struct ThinkArgs {
    pub query: String,
    /// Result cap (default 8, §5.3).
    pub n: Option<usize>,
    pub filter: Filter,
    /// Scoped re-search (§5.6): inside one record or one topic subtree.
    pub within_record: Option<RecordId>,
    pub within_topic: Option<String>,
    pub include_stale: bool,
    /// Envelope budget (§5.6); default 4096.
    pub budget_tokens: Option<usize>,
    /// Rank offset for stable paging (cursor).
    pub offset: usize,
    /// Focus-guard telemetry (§5.5): name a brain to get a rank-based
    /// drift signal for it in the response.
    pub focus_brain: Option<BrainId>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Lead {
    pub kind: &'static str,
    /// `brain:record` when resolved; brain name for unresolved cross-brain
    /// edges (§3.3: the knowledge routes you, §8.5).
    pub target: String,
    pub note: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Envelope {
    pub record: String,
    pub brain: BrainId,
    pub title: String,
    pub kind: String,
    pub topics: Vec<String>,
    pub score: f32,
    pub confidence: f32,
    pub stale: bool,
    pub raw: bool,
    pub needs_evidence: bool,
    pub excerpt: String,
    pub breadcrumb: String,
    pub chunk_index: usize,
    pub leads: Vec<Lead>,
}

/// Rank-based focus telemetry (§5.5). Deliberately threshold-free: signals
/// come from candidate-pool membership and rank, not absolute score cutoffs
/// — cosine magnitudes aren't calibrated across queries or corpora. The
/// margin is advisory telemetry for the caller's own calibration, never a
/// server-side gate.
#[derive(Debug, Clone, Serialize)]
pub struct FocusReport {
    pub brain: BrainId,
    /// `leading` — the focus brain holds the top blended score;
    /// `trailing` — it surfaced candidates but another brain scored higher;
    /// `absent` — it put nothing in the candidate pool at all.
    pub signal: &'static str,
    /// Best blended score inside the focus brain, if it surfaced anything.
    pub score: Option<f32>,
    /// Best-scoring other brain, when one surfaced candidates.
    pub best_other: Option<BrainId>,
    pub best_other_score: Option<f32>,
    /// `score − best_other_score` when both exist.
    pub margin: Option<f32>,
    /// Query-stream drift telemetry for the focus brain (§10.3), filled in by
    /// the daemon (which owns the locus sidecar + manifest anchor) — the
    /// retrieval layer only reserves the seat.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locus: Option<crate::locus::LocusTelemetry>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ThinkResponse {
    pub results: Vec<Envelope>,
    pub truncated: bool,
    /// Rank offset to pass back as `offset` for the next page.
    pub next_offset: Option<usize>,
    /// Per-brain coverage: best blended score per attached brain (§5.5 leads).
    pub coverage: BTreeMap<BrainId, f32>,
    /// Present iff the caller named a `focus_brain`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub focus: Option<FocusReport>,
    /// The dense query embedding, for the daemon's locus update — internal,
    /// never serialized to clients (1024 floats of wire noise otherwise).
    #[serde(skip)]
    pub query_dense: Vec<f32>,
}

const TOP_K: usize = 100;
const DEFAULT_N: usize = 8;
const DEFAULT_BUDGET: usize = 4096;
/// Backlinks are derived by scanning every record, so a heavily-referenced
/// record could otherwise emit unboundedly many leads and blow the envelope
/// budget (§5.5 gap 4). Cap them the way topic-neighbors are capped — the full
/// backlink set is one `expand`/`think` hop away.
pub const MAX_BACKLINKS: usize = 5;
/// Shared-topic neighbor leads per envelope (same budget rationale).
pub const MAX_TOPIC_NEIGHBORS: usize = 3;
// §5.3 blend weights.
const W_MAXSIM: f32 = 0.7;
const W_CONF: f32 = 0.1;
const W_RECENCY: f32 = 0.1;
const W_UTILITY: f32 = 0.1;

fn record_visible(r: &Record, args: &ThinkArgs, now: DateTime<Utc>) -> bool {
    if r.tombstone || (r.superseded_by.is_some() && !args.include_stale) {
        return false;
    }
    if let Some(k) = args.filter.kind {
        if r.kind != k {
            return false;
        }
    }
    if !args.filter.topics.is_empty()
        && !args.filter.topics.iter().any(|t| {
            r.topics
                .iter()
                .any(|rt| rt == t || rt.starts_with(&format!("{t}/")))
        })
    {
        return false;
    }
    if !args.filter.tags.is_empty() && !args.filter.tags.iter().any(|t| r.tags.contains(t)) {
        return false;
    }
    if let Some(min) = args.filter.min_confidence {
        if r.effective_confidence(now) < min {
            return false;
        }
    }
    if let Some(id) = args.within_record {
        if r.id != id {
            return false;
        }
    }
    if let Some(topic) = &args.within_topic {
        if !r
            .topics
            .iter()
            .any(|rt| rt == topic || rt.starts_with(&format!("{topic}/")))
        {
            return false;
        }
    }
    true
}

fn recency(r: &Record, now: DateTime<Utc>) -> f32 {
    let age_days = now
        .signed_duration_since(r.last_accessed_at.unwrap_or(r.updated_at))
        .num_days()
        .max(0) as f32;
    // Half-life 30 days on use-recency.
    0.5f32.powf(age_days / 30.0)
}

fn stale(r: &Record, now: DateTime<Utc>) -> bool {
    match r.kind.semantics().decay_half_life {
        Some(hl) => {
            let anchor = r.last_verified_at.unwrap_or(r.updated_at);
            now.signed_duration_since(anchor) > hl
        }
        None => false,
    }
}

/// Two-stage think over the index (§5.3), returning §5.6 envelopes.
pub async fn think(
    index: &Index,
    embedder: &dyn Embedder,
    encoder: &dyn LateInteractionEncoder,
    args: &ThinkArgs,
) -> Result<ThinkResponse> {
    let now = Utc::now();
    // The dense embed and the ColBERT query encode are independent model
    // calls — overlap them.
    let (query_dense, query_tokens) = tokio::join!(
        embedder.embed_query(&args.query),
        encoder.encode_query(&args.query)
    );
    let (query_dense, query_tokens) = (query_dense?, query_tokens?);

    // Stage 1: dense cosine top-K over visible chunks. Unembedded chunks
    // (isolation fallback) carry empty vectors and are skipped; a non-finite
    // score (corrupt cache slipping past validation) must sink, not float —
    // NaN sorts above every finite value under descending total_cmp.
    let mut candidates: Vec<(usize, f32)> = index
        .chunks
        .iter()
        .enumerate()
        .filter(|(_, c)| {
            !c.dense.is_empty()
                && index
                    .records
                    .get(&c.record)
                    .is_some_and(|r| record_visible(r, args, now))
        })
        .map(|(i, c)| {
            let s = dot(&query_dense, &c.dense);
            (i, if s.is_finite() { s } else { f32::NEG_INFINITY })
        })
        .collect();
    candidates.sort_by(|a, b| b.1.total_cmp(&a.1));
    candidates.truncate(TOP_K);

    // Stage 2: MaxSim rerank of the unified pool, borrowing the stored token
    // matrices (cloning them copied ~100 × tokens × dim floats per think).
    let mats: Vec<&TokenMatrix> = candidates
        .iter()
        .map(|(i, _)| &*index.chunks[*i].tokens)
        .collect();
    let maxsim = NaiveMaxSim.maxsim(&query_tokens, &mats);
    let (mean, sd) = mean_sd(maxsim.iter());

    // §5.3 blend, best chunk per record.
    let mut best: BTreeMap<RecordId, (usize, f32)> = BTreeMap::new();
    for ((idx, _dense), ms) in candidates.iter().zip(&maxsim) {
        let c = &index.chunks[*idx];
        let r = &index.records[&c.record];
        // ε-floor, not >0: a near-tied pool's tiny σ would amplify float
        // noise into the dominant W_MAXSIM term and make ranks fragile.
        let z = if sd > 1e-6 { (ms - mean) / sd } else { 0.0 };
        let score = W_MAXSIM * z
            + W_CONF * r.effective_confidence(now)
            + W_RECENCY * recency(r, now)
            + W_UTILITY * r.utility;
        let entry = best.entry(c.record).or_insert((*idx, f32::NEG_INFINITY));
        if score > entry.1 {
            *entry = (*idx, score);
        }
    }
    let mut ranked: Vec<(usize, f32)> = best.into_values().collect();
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1));

    let mut resp = assemble(index, ranked, args, now);
    // Hand the query embedding to the daemon for the focus brain's locus
    // update (§10.3) — serde-skipped, so it never reaches the wire.
    resp.query_dense = query_dense;
    Ok(resp)
}

/// Envelope assembly under the token budget (§5.6): best-first until spent,
/// truncation explicit, cursor = rank offset.
fn assemble(
    index: &Index,
    ranked: Vec<(usize, f32)>,
    args: &ThinkArgs,
    now: DateTime<Utc>,
) -> ThinkResponse {
    // n=0 would emit an empty page with `truncated: true` and a
    // non-advancing cursor — an agent paging "until !truncated" spins
    // forever with zero progress. The daemon also refuses it loudly.
    let n = args.n.unwrap_or(DEFAULT_N).max(1);
    let budget = args.budget_tokens.unwrap_or(DEFAULT_BUDGET);

    let mut coverage: BTreeMap<BrainId, f32> = BTreeMap::new();
    for (idx, score) in &ranked {
        let brain = &index.chunks[*idx].brain;
        let e = coverage.entry(brain.clone()).or_insert(f32::NEG_INFINITY);
        if score > e {
            *e = *score;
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
            locus: None, // daemon fills (owns the sidecar + manifest anchor)
        }
    });

    let mut results = Vec::new();
    let mut spent = 0usize;
    let mut truncated = false;
    let mut next_offset = None;
    for (rank, (idx, score)) in ranked.iter().enumerate().skip(args.offset) {
        if results.len() >= n {
            truncated = true;
            next_offset = Some(rank);
            break;
        }
        let c = &index.chunks[*idx];
        let r = &index.records[&c.record];
        let excerpt = c.chunk.text.clone();
        // Leads are emitted content and must be charged (gap 4): a lead-heavy
        // corpus otherwise overshoots budget_tokens because only the excerpt
        // was counted.
        let leads = leads_for(index, r);
        let leads_tokens: usize = leads.iter().map(lead_cost).sum();
        let cost = est_tokens(&excerpt) + 60 + leads_tokens; // metadata + leads
        if spent + cost > budget && !results.is_empty() {
            truncated = true;
            next_offset = Some(rank);
            break;
        }
        spent += cost;
        results.push(Envelope {
            record: format!("{}:{}", c.brain, r.id),
            brain: c.brain.clone(),
            title: r.title.clone(),
            kind: format!("{:?}", r.kind).to_lowercase(),
            topics: r.topics.clone(),
            score: *score,
            confidence: r.effective_confidence(now),
            stale: stale(r, now),
            raw: r.kind.semantics().flagged_raw,
            needs_evidence: r.needs_evidence,
            excerpt,
            breadcrumb: c.chunk.breadcrumb.clone(),
            chunk_index: c.chunk.index,
            leads,
        });
    }

    ThinkResponse {
        results,
        truncated,
        next_offset,
        coverage,
        focus,
        query_dense: Vec::new(), // set by think() after assembly
    }
}

/// Per-lead budget charge (§5.6 gap 4): leads used to ride free, so a
/// lead-heavy record (many backlinks/neighbors) overshot `budget_tokens`
/// even though the leads are real emitted content. Charge each lead its
/// target-ref + note token estimate plus a small structural overhead. Public
/// so the assembler and its tests share one definition.
pub fn lead_cost(lead: &Lead) -> usize {
    est_tokens(&lead.target) + est_tokens(&lead.note) + 2
}

/// Leads (§5.5): dependency edges out (resolved or naming an unattached
/// brain), backlinks in, supersede chain, shared-topic neighbors.
fn leads_for(index: &Index, r: &Record) -> Vec<Lead> {
    let mut leads = Vec::new();
    for link in &r.links {
        let resolved = index.records.contains_key(&link.to.record);
        leads.push(Lead {
            kind: if resolved { "link" } else { "link-unresolved" },
            // Always the full brain:ulid ref: unresolved just means "not in
            // this index" — the prefix is the §8.5 expansion signal AND the
            // ref stays directly expandable (sessionless refs carry scope).
            target: link.to.to_string(),
            note: format!(
                "{:?}{}",
                link.rel,
                link.note
                    .as_deref()
                    .map(|n| format!(": {n}"))
                    .unwrap_or_default()
            ),
        });
    }
    // Backlinks, from the index's precomputed reverse-link map (capped:
    // a heavily-referenced record would otherwise blow the envelope budget
    // — see MAX_BACKLINKS).
    for from in index
        .backlinks
        .get(&r.id)
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .take(MAX_BACKLINKS)
    {
        if let Some(other) = index.records.get(from) {
            leads.push(Lead {
                kind: "backlink",
                target: format!("{}:{}", other.brain, other.id),
                note: other.title.clone(),
            });
        }
    }
    if let Some(s) = r.supersedes {
        leads.push(Lead {
            kind: "supersedes",
            target: s.to_string(),
            note: "older version of this knowledge".into(),
        });
    }
    // Shared-topic neighbors, from the precomputed topic map.
    let mut seen: Vec<RecordId> = Vec::new();
    'topics: for t in &r.topics {
        for id in index
            .topic_members
            .get(t)
            .map(Vec::as_slice)
            .unwrap_or_default()
        {
            if *id == r.id || seen.contains(id) {
                continue;
            }
            let Some(other) = index.records.get(id) else {
                continue;
            };
            leads.push(Lead {
                kind: "topic-neighbor",
                target: format!("{}:{}", other.brain, other.id),
                note: other.title.clone(),
            });
            seen.push(*id);
            if seen.len() >= MAX_TOPIC_NEIGHBORS {
                break 'topics;
            }
        }
    }
    leads
}

/// A window of a record's chunks with an explicit remainder cue (§5.6:
/// nothing is silently truncated). When `chunks_shown < chunks_total` the
/// caller is looking at a strict subset — `more` is true and `omitted` names
/// the breadcrumbs left out, so an agent widens (a larger budget, more
/// neighbors, or `expand section=…`) instead of proceeding on a partial
/// record. The bare `Vec<Chunk>` this replaced gave no such signal and caused
/// a real partial-assignment bug (an agent acted on a fraction of a record).
#[derive(Debug, Clone, Serialize)]
pub struct ChunkWindow {
    pub chunks: Vec<Chunk>,
    pub chunks_shown: usize,
    pub chunks_total: usize,
    pub more: bool,
    /// Breadcrumbs of the omitted chunks, in document order, deduplicated.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub omitted: Vec<String>,
}

/// `expand` (§5.6): progressive disclosure into one record.
#[derive(Debug, Clone, Serialize)]
pub enum ExpandView {
    Outline(Vec<(String, usize)>),
    Chunks(ChunkWindow),
    Dependencies {
        resolved: Vec<Envelope>,
        unresolved: Vec<String>,
    },
}

/// Wrap a subset of one record's chunks with its remainder cue (FIX B / gap
/// from §5.6): the caller must be able to tell a partial window from a whole
/// record. `total` is every chunk the record holds; `omitted` breadcrumbs are
/// the widen targets.
fn chunk_window(index: &Index, id: RecordId, shown: Vec<Chunk>) -> ChunkWindow {
    let total = index.chunks.iter().filter(|c| c.record == id).count();
    let shown_indices: std::collections::BTreeSet<usize> = shown.iter().map(|c| c.index).collect();
    let mut omitted: Vec<String> = Vec::new();
    for c in index.chunks.iter().filter(|c| c.record == id) {
        if shown_indices.contains(&c.chunk.index) {
            continue;
        }
        let bc = if c.chunk.breadcrumb.is_empty() {
            format!("chunk {}", c.chunk.index)
        } else {
            c.chunk.breadcrumb.clone()
        };
        if !omitted.contains(&bc) {
            omitted.push(bc);
        }
    }
    let chunks_shown = shown.len();
    ChunkWindow {
        chunks: shown,
        chunks_shown,
        chunks_total: total,
        more: chunks_shown < total,
        omitted,
    }
}

pub fn expand_outline(index: &Index, id: RecordId) -> ExpandView {
    // Document order, not alphabetical: an outline that reorders sections
    // misrepresents the record (personas lead with Mandate for a reason).
    let mut counts: Vec<(String, usize)> = Vec::new();
    for c in index.chunks.iter().filter(|c| c.record == id) {
        match counts.iter_mut().find(|(b, _)| *b == c.chunk.breadcrumb) {
            Some((_, n)) => *n += 1,
            None => counts.push((c.chunk.breadcrumb.clone(), 1)),
        }
    }
    ExpandView::Outline(counts)
}

pub fn expand_section(index: &Index, id: RecordId, section: &str, budget: usize) -> ExpandView {
    let mut out = Vec::new();
    let mut spent = 0;
    for c in index.chunks.iter().filter(|c| c.record == id) {
        if c.chunk.breadcrumb.contains(section) {
            let cost = est_tokens(&c.chunk.text);
            if spent + cost > budget && !out.is_empty() {
                break;
            }
            spent += cost;
            out.push(c.chunk.clone());
        }
    }
    ExpandView::Chunks(chunk_window(index, id, out))
}

pub fn expand_neighbors(index: &Index, id: RecordId, chunk_index: usize, n: usize) -> ExpandView {
    // Both values arrive from caller JSON — saturate, never overflow.
    let lo = chunk_index.saturating_sub(n);
    let hi = chunk_index.saturating_add(n);
    let mut out: Vec<Chunk> = index
        .chunks
        .iter()
        .filter(|c| c.record == id && c.chunk.index >= lo && c.chunk.index <= hi)
        .map(|c| c.chunk.clone())
        .collect();
    out.sort_by_key(|c| c.index);
    ExpandView::Chunks(chunk_window(index, id, out))
}

pub fn expand_dependencies(index: &Index, id: RecordId) -> ExpandView {
    let now = Utc::now();
    let mut resolved = Vec::new();
    let mut unresolved = Vec::new();
    if let Some(r) = index.records.get(&id) {
        for link in &r.links {
            match index.records.get(&link.to.record) {
                Some(dep) => {
                    let excerpt_chunk = index
                        .chunks
                        .iter()
                        .find(|c| c.record == dep.id)
                        .map(|c| {
                            (
                                c.chunk.text.clone(),
                                c.chunk.breadcrumb.clone(),
                                c.chunk.index,
                            )
                        })
                        .unwrap_or_default();
                    resolved.push(Envelope {
                        record: format!("{}:{}", dep.brain, dep.id),
                        brain: dep.brain.clone(),
                        title: dep.title.clone(),
                        kind: format!("{:?}", dep.kind).to_lowercase(),
                        topics: dep.topics.clone(),
                        score: 0.0,
                        confidence: dep.effective_confidence(now),
                        stale: stale(dep, now),
                        raw: dep.kind.semantics().flagged_raw,
                        needs_evidence: dep.needs_evidence,
                        excerpt: excerpt_chunk.0,
                        breadcrumb: excerpt_chunk.1,
                        chunk_index: excerpt_chunk.2,
                        leads: Vec::new(),
                    });
                }
                // Never silently dropped (§5.6): the full ref — its prefix
                // is the §8.5 expansion signal, and the ref itself stays
                // directly expandable.
                None => unresolved.push(link.to.to_string()),
            }
        }
    }
    ExpandView::Dependencies {
        resolved,
        unresolved,
    }
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

/// Passive recency helper shared with tests.
pub fn recency_for_tests(r: &Record, now: DateTime<Utc>) -> f32 {
    recency(r, now)
}

/// Utility EWMA update (§5.3): used=1.0, stale=0.25, misleading=0.0.
pub fn utility_update(current: f32, outcome: &str, alpha: f32) -> f32 {
    let target = match outcome {
        "used" => 1.0,
        "stale" => 0.25,
        _ => 0.0,
    };
    (1.0 - alpha) * current + alpha * target
}
