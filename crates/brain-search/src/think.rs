//! The think pipeline over attached partitions (DESIGN-v1 §8).
//!
//! Stage 1 is a Lance dense query per attached partition (predicates
//! pushed down, current versions only) plus a small-K query of the row
//! projections; the union is truncated to ONE global pool, reranked by
//! late interaction (f16 ColBERT decode → MaxSim; a candidate without a
//! matrix reranks neutrally), blended (§5.3), and assembled into typed
//! pointer envelopes under a token budget with leads from the derived
//! link/topic indexes.

use std::collections::BTreeMap;

use brain_core::record::Kind;
use brain_core::{BrainName, Pointer};
use brain_embed::codec::colbert_from_f16_bytes;
use brain_embed::{
    EmbedError, Embedder, LateInteractionEncoder, NaiveMaxSim, Reranker, Result, TokenMatrix,
};
use brain_store::{ChunkHit, Knowledge, Partition, SearchSpec, StateHit, StoreError};

use crate::envelope::{
    Envelope, FocusReport, Follow, Lead, Payload, ThinkResponse, MAX_BACKLINKS, MAX_TOPIC_NEIGHBORS,
};
use crate::hash::content_hash;

// §5.3: stage-1 pool size and blend weights (shared with the v0 path).
const TOP_K: usize = 100;
const DEFAULT_N: usize = 8;
const DEFAULT_BUDGET: usize = 4096;
const W_MAXSIM: f32 = 0.7;
const W_CONF: f32 = 0.1;
const W_RECENCY: f32 = 0.1;
const W_UTILITY: f32 = 0.1;

/// One attached partition, with its resolved retrieval window (the daemon
/// computes it from manifest/attach: `None` for pinned brains).
pub struct AttachedBrain<'a> {
    pub brain: BrainName,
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

fn store_err(e: StoreError) -> EmbedError {
    EmbedError::Backend(e.to_string())
}

/// Use-recency with a 30-day half-life on the CURRENT version's write time
/// (a revision refreshes recency — v0 used last-access, which was daemon
/// session state that no longer exists).
fn recency(created_at: &str, now: chrono::DateTime<chrono::Utc>) -> f32 {
    let Ok(ts) = chrono::DateTime::parse_from_rfc3339(created_at) else {
        return 0.0;
    };
    let age_days = now
        .signed_duration_since(ts.with_timezone(&chrono::Utc))
        .num_days()
        .max(0) as f32;
    0.5f32.powf(age_days / 30.0)
}

/// `flagged_raw` from the kind's contract; unknown kinds (possible only in
/// hand-edited partitions) default to flagged.
fn kind_flagged_raw(kind: &str) -> bool {
    serde_json::from_value::<Kind>(serde_json::Value::String(kind.to_string()))
        .map(|k| k.semantics().flagged_raw)
        .unwrap_or(true)
}

enum Hit {
    Chunk(ChunkHit),
    /// A ledger projection (§6): found by the vector space, answered by
    /// SQL at assembly time.
    Item(StateHit),
}

impl Hit {
    fn distance(&self) -> f32 {
        match self {
            Hit::Chunk(c) => c.distance,
            Hit::Item(i) => i.distance,
        }
    }
    /// The stored matrix, if this source produced one.
    fn colbert(&self) -> Option<(&[u8], usize)> {
        let (bytes, tokens) = match self {
            Hit::Chunk(c) => (c.colbert.as_deref(), c.colbert_tokens),
            Hit::Item(i) => (i.colbert.as_deref(), i.colbert_tokens),
        };
        bytes.map(|b| (b, tokens.max(0) as usize))
    }
    fn group_key(&self) -> String {
        match self {
            Hit::Chunk(c) => c.entity_id.clone(),
            Hit::Item(i) => i.item_ref.clone(),
        }
    }
    fn created_at(&self) -> &str {
        match self {
            Hit::Chunk(c) => &c.created_at,
            Hit::Item(i) => &i.embedded_at,
        }
    }
}

struct Candidate {
    brain_idx: usize,
    hit: Hit,
    /// `None` when the source stored no matrix: the candidate reranks
    /// neutrally (z = 0) on dense distance alone.
    maxsim: Option<f32>,
    blended: f32,
}

/// State-index pool size per partition: small — plans hold few items and
/// knowledge should dominate a mixed page.
const STATE_K: usize = 8;

/// Two-stage think over attached partitions, returning §5.6 envelopes.
pub async fn think(
    stores: &[AttachedBrain<'_>],
    embedder: &dyn Embedder,
    encoder: &dyn LateInteractionEncoder,
    args: &ThinkArgs,
) -> Result<ThinkResponse> {
    let (dense, tokens) = tokio::join!(
        embedder.embed_query(&args.query),
        encoder.encode_query(&args.query)
    );
    let (query_dense, query_tokens) = (dense?, tokens?);

    // Ledger rows carry none of the record vocabulary (kind, topics, tags,
    // confidence): a query that filters on any of it is asking for records
    // only, and a state hit would violate the filter it just passed.
    let record_filters_active = args.kind.is_some()
        || !args.topics.is_empty()
        || !args.tags.is_empty()
        || args.min_confidence.is_some();

    // Stage 1: per-partition candidate fetch, predicates pushed down.
    let mut candidates: Vec<Candidate> = Vec::new();
    for (brain_idx, store) in stores.iter().enumerate() {
        let spec = SearchSpec {
            k: TOP_K,
            window_floor: store.window_floor.clone(),
            kind: args.kind.clone(),
            topics: args.topics.clone(),
            tags: args.tags.clone(),
            min_confidence: args.min_confidence,
        };
        let hits = store
            .knowledge
            .search_chunks(&query_dense, &spec)
            .await
            .map_err(store_err)?;
        for hit in hits {
            // Residual shadow filter: only the crash window between a
            // records append and its chunk delete can put a stale or
            // tombstoned version here (§8).
            match store.partition.resolve(&hit.entity_id).map_err(store_err)? {
                Some(s) if !s.tombstoned && s.current_version_id == hit.version_id => {
                    candidates.push(Candidate {
                        brain_idx,
                        hit: Hit::Chunk(hit),
                        maxsim: None,
                        blended: 0.0,
                    });
                }
                _ => {}
            }
        }
        if record_filters_active {
            continue;
        }
        // Ledger projections join the same pool (§8): the vector space
        // finds, SQL answers at assembly.
        for hit in store
            .knowledge
            .search_state(&query_dense, STATE_K)
            .await
            .map_err(store_err)?
        {
            candidates.push(Candidate {
                brain_idx,
                hit: Hit::Item(hit),
                maxsim: None,
                blended: 0.0,
            });
        }
    }

    // One GLOBAL top-K pool: each partition contributed up to TOP_K, and
    // reranking the whole union would let an attached-but-irrelevant brain
    // shift the z-score statistics (and never read `absent` in the focus
    // report). Merge by stage-1 distance, then truncate.
    candidates.sort_by(|a, b| a.hit.distance().total_cmp(&b.hit.distance()));
    candidates.truncate(TOP_K);

    // Stage 2: late-interaction rerank over the candidates that carry a
    // matrix. The matrix is OPTIONAL per source (§9): a candidate without
    // one keeps its dense-distance rank and scores neutrally in the blend.
    let mut mats: Vec<Option<TokenMatrix>> = Vec::with_capacity(candidates.len());
    for c in &candidates {
        mats.push(match c.hit.colbert() {
            Some((bytes, tokens)) => Some(colbert_from_f16_bytes(bytes, tokens)?),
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
    let scores = NaiveMaxSim.maxsim(&query_tokens, &mat_refs);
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
            tracing::warn!(key = %c.hit.group_key(),
                "dropping candidate with non-finite MaxSim (corrupted colbert blob)");
            false
        }
    });

    // §5.3 blend: z-scored MaxSim + confidence + recency + utility.
    let now = chrono::Utc::now();
    let finite: Vec<f32> = candidates.iter().filter_map(|c| c.maxsim).collect();
    let (mean, sd) = mean_sd(finite.iter());
    for c in &mut candidates {
        let z = match c.maxsim {
            Some(m) if sd > 1e-6 => (m - mean) / sd,
            _ => 0.0,
        };
        let (confidence, utility) = match &c.hit {
            Hit::Chunk(ch) => (
                ch.confidence,
                stores[c.brain_idx]
                    .partition
                    .utility(&ch.entity_id)
                    .map_err(store_err)?,
            ),
            // Ledger rows carry no confidence/feedback machinery; they
            // compete on semantic match + freshness alone.
            Hit::Item(_) => (1.0, 0.0),
        };
        c.blended = W_MAXSIM * z
            + W_CONF * confidence
            + W_RECENCY * recency(c.hit.created_at(), now)
            + W_UTILITY * utility;
    }

    // Best chunk per (brain, entity), then rank.
    let mut best: BTreeMap<(usize, String), usize> = BTreeMap::new();
    for (i, c) in candidates.iter().enumerate() {
        let key = (c.brain_idx, c.hit.group_key());
        match best.get(&key) {
            Some(&j) if candidates[j].blended >= c.blended => {}
            _ => {
                best.insert(key, i);
            }
        }
    }
    let mut ranked: Vec<usize> = best.into_values().collect();
    ranked.sort_by(|a, b| candidates[*b].blended.total_cmp(&candidates[*a].blended));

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

    // Assembly under the token budget (§5.6): fetch the records for the
    // page as it is built; leads come from the derived indexes.
    let n = args.n.unwrap_or(DEFAULT_N).max(1);
    let budget = args.budget_tokens.unwrap_or(DEFAULT_BUDGET);
    let mut results = Vec::new();
    let mut spent = 0usize;
    let mut truncated = false;
    let mut next_offset = None;

    for (rank, &i) in ranked.iter().enumerate().skip(args.offset) {
        if results.len() >= n {
            truncated = true;
            next_offset = Some(rank);
            break;
        }
        let c = &candidates[i];
        let store = &stores[c.brain_idx];
        let envelope = match &c.hit {
            Hit::Chunk(hit) => {
                let record = store
                    .knowledge
                    .fetch_records(std::slice::from_ref(&hit.version_id))
                    .await
                    .map_err(store_err)?
                    .into_iter()
                    .next()
                    .ok_or_else(|| {
                        EmbedError::Backend(format!("version {} vanished", hit.version_id))
                    })?;
                let leads = leads_for(stores, c.brain_idx, &record).map_err(store_err)?;
                let record_ptr = Pointer::record(store.brain.clone(), &record.entity_id);
                let chunk_index = hit.chunk_index.max(0) as u32;
                Envelope {
                    pointer: Pointer::chunk(
                        store.brain.clone(),
                        &record.entity_id,
                        brain_core::ChunkRange::single(chunk_index),
                    ),
                    brain: store.brain.clone(),
                    answered_by: "semantic",
                    score: c.blended,
                    cost: 0,
                    excerpt: hit.text.clone(),
                    // Navigation views (context/section/outline) arrive with
                    // the corpus bridge; today the record is the follow.
                    follow: Follow {
                        pointer: record_ptr.clone(),
                        views: vec!["record", "evidence", "chain"],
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
                        chunk_index: chunk_index as usize,
                    },
                }
            }
            Hit::Item(hit) => {
                // The projection FOUND it; the LIVE row answers (§6). A
                // deleted item just drops out of the page.
                let Ok(pointer) = Pointer::from_row_ref(store.brain.clone(), &hit.item_ref) else {
                    continue;
                };
                let Pointer::Row {
                    collection, key, ..
                } = &pointer
                else {
                    continue;
                };
                let Ok(id) = key.parse::<i64>() else {
                    continue;
                };
                let Ok(detail) = store.partition.item_get(id) else {
                    continue;
                };
                let row = &detail.item;
                let projection_stale = hit.description_hash != content_hash(&row.description);
                Envelope {
                    pointer: pointer.clone(),
                    brain: store.brain.clone(),
                    answered_by: "semantic",
                    score: c.blended,
                    cost: 0,
                    excerpt: row.description.clone(),
                    // The row bridge's `row` view arrives with the bridges;
                    // `plan get` is the exact read today.
                    follow: Follow {
                        pointer: pointer.clone(),
                        views: vec![],
                    },
                    leads: vec![],
                    payload: Payload::Row {
                        collection: collection.clone(),
                        key: key.clone(),
                        title: row.title.clone(),
                        row: serde_json::to_value(row).unwrap_or(serde_json::Value::Null),
                        projection_stale,
                    },
                }
            }
        };
        let mut envelope = envelope;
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

    Ok(ThinkResponse {
        results,
        truncated,
        next_offset,
        coverage,
        focus,
    })
}

/// Leads from the derived indexes (§5.5): outgoing links, backlinks, and
/// shared-topic neighbors — refs only; titles are one expand away. Every
/// ATTACHED partition's indexes are consulted: a record in brain B that
/// links to an A result is a lead the merged response must carry.
fn leads_for(
    stores: &[AttachedBrain<'_>],
    store_idx: usize,
    record: &brain_store::RecordRow,
) -> std::result::Result<Vec<Lead>, StoreError> {
    let mut leads = Vec::new();
    for (rel, to_ref) in &record.links {
        leads.push(Lead {
            kind: "link",
            target: to_ref.clone(),
            note: rel.clone(),
        });
    }
    let self_ref = Pointer::record(stores[store_idx].brain.clone(), &record.entity_id).to_string();
    let mut back_count = 0usize;
    'back: for s in stores {
        for (from_entity, rel) in s.partition.backlinks(&self_ref)? {
            if back_count >= MAX_BACKLINKS {
                break 'back;
            }
            leads.push(Lead {
                kind: "backlink",
                target: Pointer::record(s.brain.clone(), &from_entity).to_string(),
                note: rel,
            });
            back_count += 1;
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;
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

    async fn encoder_docs(e: &HashEmbedder, text: &str) -> TokenMatrix {
        e.encode_docs(&[text.to_string()]).await.unwrap().remove(0)
    }

    fn n(s: &str) -> BrainName {
        BrainName::parse(s).unwrap()
    }

    fn store<'a>(p: &'a Partition, k: &'a Knowledge) -> AttachedBrain<'a> {
        AttachedBrain {
            brain: n("b"),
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
        let resp = think(&stores, &e, &e, &args).await.unwrap();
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
        };
        publish(&p, &k, tomb, vec![]).await.unwrap();
        let resp = think(&stores, &e, &e, &args).await.unwrap();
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
                partition: &pa,
                knowledge: &ka,
                window_floor: None,
            },
            AttachedBrain {
                brain: n("bb"),
                partition: &pb,
                knowledge: &kb,
                window_floor: None,
            },
        ];
        let resp = think(
            &stores,
            &e,
            &e,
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
                partition: &pa,
                knowledge: &ka,
                window_floor: None,
            },
            AttachedBrain {
                brain: n("bb"),
                partition: &pb,
                knowledge: &kb,
                window_floor: None,
            },
        ];
        let resp = think(
            &stores,
            &e,
            &e,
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
}
