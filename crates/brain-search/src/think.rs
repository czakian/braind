//! The think pipeline over attached partitions (DESIGN-v1 §8, §9).
//!
//! Source-agnostic by construction: every bridge FINDS candidates in each
//! attached partition (predicates pushed down, current versions only);
//! the union is truncated to ONE global pool, reranked by late
//! interaction (a candidate without a matrix reranks neutrally), blended
//! (§5.3), and each survivor is handed back to its bridge to ASSEMBLE a
//! typed-pointer envelope under a token budget. The pipeline never
//! matches on a source.

use std::collections::BTreeMap;

use brain_core::{BrainName, Pointer};
use brain_embed::codec::colbert_from_f16_bytes;
use brain_embed::{Embedder, LateInteractionEncoder, NaiveMaxSim, Reranker, TokenMatrix};
use brain_store::{Knowledge, Partition, RowQuery, SearchSpec};

use crate::bridge::{bridges, Bridge, Found, Space, ViewRunner, ROW_BRIDGE};
use crate::bridges::row::RowFound;
use crate::envelope::{FocusReport, ThinkResponse};
use crate::error::{invalid, Result};

// §5.3: global pool size and blend weights.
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
    let (candidates, ranked) = if args.query.trim().is_empty() {
        let Some(rows) = &args.rows else {
            return Err(invalid("a search needs a query, a where, or both"));
        };
        exact_candidates(stores, rows, args)?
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
    let reach = args
        .offset
        .saturating_add(args.n.unwrap_or(DEFAULT_N).max(1))
        .saturating_add(1);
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
) -> Result<(Vec<Candidate>, Vec<usize>)> {
    let (dense, tokens) = tokio::join!(
        embedder.embed_query(&args.query),
        encoder.encode_query(&args.query)
    );
    let (query_dense, query_tokens) = (dense?, tokens?);

    // Stage 1: every bridge finds in every partition.
    let spec = SearchSpec {
        k: TOP_K,
        window_floor: None,
        kind: args.kind.clone(),
        exclude_kind: None,
        topics: args.topics.clone(),
        tags: args.tags.clone(),
        min_confidence: args.min_confidence,
        rows: args.rows.clone(),
    };
    let mut candidates: Vec<Candidate> = Vec::new();
    for (brain_idx, store) in stores.iter().enumerate() {
        for bridge in bridges() {
            for found in bridge.find(store, &query_dense, &spec).await? {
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
    candidates.sort_by(|a, b| a.found.distance.total_cmp(&b.found.distance));
    candidates.truncate(TOP_K);

    // Stage 2: late-interaction rerank over the candidates that carry a
    // matrix. The matrix is OPTIONAL per source (§9): a candidate without
    // one keeps its dense-distance rank and scores neutrally in the blend.
    let mut mats: Vec<Option<TokenMatrix>> = Vec::with_capacity(candidates.len());
    for c in &candidates {
        mats.push(match &c.found.matrix {
            Some((bytes, tokens)) => Some(colbert_from_f16_bytes(bytes, *tokens)?),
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
            tracing::warn!(pointer = %c.found.pointer,
                "dropping candidate with non-finite MaxSim (corrupted colbert blob)");
            false
        }
    });

    // §5.3 blend: z-scored MaxSim + confidence + recency + utility, the
    // priors supplied by each candidate's bridge.
    let now = chrono::Utc::now();
    let finite: Vec<f32> = candidates.iter().filter_map(|c| c.maxsim).collect();
    let (mean, sd) = mean_sd(finite.iter());
    for c in &mut candidates {
        let z = match c.maxsim {
            Some(m) if sd > 1e-6 => (m - mean) / sd,
            _ => 0.0,
        };
        let (confidence, utility) = c.bridge.priors(&stores[c.brain_idx], &c.found)?;
        c.blended = W_MAXSIM * z
            + W_CONF * confidence
            + W_RECENCY * recency(&c.found.at, now)
            + W_UTILITY * utility;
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
    Ok((candidates, ranked))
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
}
