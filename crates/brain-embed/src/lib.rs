//! brain-embed: the embedding seams (§5.2).
//!
//! Phase 0 pins the traits; candle implementations (bge-m3, ColBERT) land in
//! Phase 2, the `ort` fallback behind a feature flag. A brain records which
//! `ModelId` produced its vectors (§5.1) — vectors from different models
//! never mix.

use async_trait::async_trait;

#[cfg(feature = "candle")]
pub mod candle_embed;
pub mod codec;
pub mod hash_embed;
#[cfg(any(test, feature = "candle"))]
mod query_cache;
pub mod write;

/// Model identity stamped into partition manifests (§5.1): vectors from
/// different models never mix, so every stored vector space records exactly
/// which model produced it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ModelId {
    /// e.g. "BAAI/bge-m3".
    pub model: String,
    /// HF revision hash (supply-chain hygiene, §13.2).
    pub revision: String,
    pub dim: usize,
}

/// Repository name of the production dense model; `candle_embed` pins its
/// revision and loads it.
pub const BGE_M3_REPO: &str = "BAAI/bge-m3";

/// Share of the ranking's relevance weight that the first-stage dense score
/// of `model` holds against the late-interaction rerank.
///
/// The share is a measured property of an encoder pair, so a model has one
/// only once the retrieval evals have measured it against the reranker.
/// bge-m3 and the ColBERT reranker are of comparable strength and miss
/// different things: reranking alone scored below the dense stage it
/// reranks, the blend improves up to a share of 0.30 to 0.45, and 0.30
/// keeps exact-term queries level (`evals/PUBLISHED.md`, ranking
/// defaults). A model without a measurement has no share and is reranked
/// only.
pub fn dense_rank_share(model: &ModelId) -> f32 {
    if model.model == BGE_M3_REPO {
        0.30
    } else {
        0.0
    }
}

pub type Result<T> = std::result::Result<T, EmbedError>;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EmbedError {
    #[error("model unavailable: {0}")]
    ModelUnavailable(String),
    #[error("input too long: {tokens} tokens > {max}")]
    InputTooLong { tokens: usize, max: usize },
    #[error("backend error: {0}")]
    Backend(String),
}

/// Input positions of both pinned encoders, special tokens included.
pub const ENCODER_WINDOW: usize = 512;

/// The document length rule: a text of `tokens` positions, plus the
/// `reserved` positions the encoder fills with its own markers, must fit
/// `window`. A longer document is refused rather than cut, because a vector
/// built from part of a text cannot match the rest of it.
pub fn check_document_length(tokens: usize, reserved: usize, window: usize) -> Result<()> {
    let tokens = tokens.saturating_add(reserved);
    if tokens > window {
        return Err(EmbedError::InputTooLong {
            tokens,
            max: window,
        });
    }
    Ok(())
}

/// The one place input is cut: a query longer than `max` positions keeps its
/// leading ids and its last one, the closing special token. Only query
/// encoding ([`Embedder::embed_query`],
/// [`LateInteractionEncoder::encode_query`]) may call this; documents go
/// through [`check_document_length`].
pub fn truncate_query_ids(mut ids: Vec<u32>, max: usize) -> Vec<u32> {
    if ids.len() > max {
        if let Some(&last) = ids.last() {
            ids.truncate(max.saturating_sub(1));
            ids.push(last);
        }
    }
    ids
}

/// Per-token embeddings for one text: `[tokens × dim]`, row-major.
#[derive(Debug, Clone, PartialEq)]
pub struct TokenMatrix {
    pub dim: usize,
    /// len = tokens × dim.
    pub data: Vec<f32>,
}

impl TokenMatrix {
    pub fn tokens(&self) -> usize {
        self.data.len().checked_div(self.dim).unwrap_or(0)
    }

    pub fn row(&self, i: usize) -> &[f32] {
        &self.data[i * self.dim..(i + 1) * self.dim]
    }
}

/// Dense document/query embedding (§5.1). One embed service task owns the
/// loaded model and serves all brains over an internal queue with
/// micro-batching (§5.2) — implementations sit behind that service.
#[async_trait]
pub trait Embedder: Send + Sync {
    /// Model + revision + dim — stamped into brain manifests (§5.1).
    fn id(&self) -> &ModelId;
    fn dim(&self) -> usize;
    /// A text over the model window fails with [`EmbedError::InputTooLong`].
    async fn embed_docs(&self, texts: &[String]) -> Result<Vec<Vec<f32>>>;
    /// A query over the model window is cut by [`truncate_query_ids`].
    async fn embed_query(&self, text: &str) -> Result<Vec<f32>>;
}

/// ColBERT-style per-token encoder (§5.3). Documents encode at write time;
/// only queries encode per call.
#[async_trait]
pub trait LateInteractionEncoder: Send + Sync {
    fn id(&self) -> &ModelId;
    /// A text over the model window fails with [`EmbedError::InputTooLong`].
    async fn encode_doc(&self, text: &str) -> Result<TokenMatrix>;
    /// A query over the model window is cut by [`truncate_query_ids`].
    async fn encode_query(&self, text: &str) -> Result<TokenMatrix>;
    /// Batch doc encoding — implementations with real models override this
    /// with true batching (§5.2 micro-batching).
    async fn encode_docs(&self, texts: &[String]) -> Result<Vec<TokenMatrix>> {
        let mut out = Vec::with_capacity(texts.len());
        for t in texts {
            out.push(self.encode_doc(t).await?);
        }
        Ok(out)
    }
}

/// The rerank seam (§5.3): MaxSim over stored token vectors. Whether this
/// runs as an in-process kernel or Lance-native multivector search is an
/// implementation detail behind this trait — interface and scores identical
/// (§14 eval-gated).
pub trait Reranker: Send + Sync {
    /// `score = Σ_q max(0, max_d (q·d))` per candidate, in candidate order.
    /// The per-query-token floor at 0 is deliberate: a query token whose
    /// best document match still opposes it contributes nothing rather than
    /// a penalty, and a document with no tokens scores 0. Candidates are
    /// borrowed — token matrices are large and callers keep them in an index.
    fn maxsim(&self, query: &TokenMatrix, candidates: &[&TokenMatrix]) -> Vec<f32>;
}

/// Reference (naive) MaxSim — correct, unoptimized. The Phase 2 candle
/// kernel must match its outputs exactly; it also serves small-K paths.
#[derive(Debug, Default, Clone, Copy)]
pub struct NaiveMaxSim;

impl Reranker for NaiveMaxSim {
    fn maxsim(&self, query: &TokenMatrix, candidates: &[&TokenMatrix]) -> Vec<f32> {
        candidates
            .iter()
            .map(|doc| {
                if doc.tokens() > 0 && query.tokens() > 0 && doc.dim != query.dim {
                    return f32::NAN;
                }
                (0..query.tokens())
                    .map(|qi| {
                        let q = query.row(qi);
                        (0..doc.tokens())
                            .map(|di| dot(q, doc.row(di)))
                            .fold(0.0f32, f32::max)
                    })
                    .sum()
            })
            .collect()
    }
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

/// M8 optimised MaxSim: same interface and scoring as [`NaiveMaxSim`]
/// (which stays the test oracle and the `BRAIND_MAXSIM=naive` rollback),
/// with a 4-lane blocked dot product so the compiler can vectorise the
/// inner loop. Scores may differ from the naive kernel only by float
/// summation order (parity-tested within tolerance, incl. empty and
/// single-token docs and non-finite entries).
#[derive(Debug, Default, Clone, Copy)]
pub struct BlockedMaxSim;

fn dot_blocked(a: &[f32], b: &[f32]) -> f32 {
    let n = a.len().min(b.len());
    let (a, b) = (&a[..n], &b[..n]);
    let mut lanes = [0.0f32; 4];
    let (chunks_a, rem_a) = a.as_chunks::<4>();
    let (chunks_b, rem_b) = b.as_chunks::<4>();
    for (ca, cb) in chunks_a.iter().zip(chunks_b) {
        for lane in 0..4 {
            lanes[lane] += ca[lane] * cb[lane];
        }
    }
    let mut sum = (lanes[0] + lanes[1]) + (lanes[2] + lanes[3]);
    for (x, y) in rem_a.iter().zip(rem_b) {
        sum += x * y;
    }
    sum
}

mod maxsim;

struct BlockedDots<'a> {
    query: &'a TokenMatrix,
    document: &'a TokenMatrix,
}

impl maxsim::Scores for BlockedDots<'_> {
    type Value = f32;

    fn initial_sum() -> f32 {
        // Preserve Iterator::sum's signed zero, including an empty query.
        std::iter::empty::<f32>().sum()
    }

    fn zero() -> f32 {
        0.0
    }

    fn dot(&self, query: usize, doc: usize) -> f32 {
        dot_blocked(self.query.row(query), self.document.row(doc))
    }

    fn maximum(a: f32, b: f32) -> f32 {
        a.max(b)
    }

    fn add(a: f32, b: f32) -> f32 {
        a + b
    }
}

impl Reranker for BlockedMaxSim {
    fn maxsim(&self, query: &TokenMatrix, candidates: &[&TokenMatrix]) -> Vec<f32> {
        candidates
            .iter()
            .map(|doc| {
                if doc.tokens() > 0 && query.tokens() > 0 && doc.dim != query.dim {
                    return f32::NAN;
                }
                let dots = BlockedDots {
                    query,
                    document: doc,
                };
                maxsim::score(&dots, query.tokens(), doc.tokens())
            })
            .collect()
    }
}

/// Which MaxSim kernel the search path uses (M8, §3.5 rollback):
/// `BRAIND_MAXSIM=naive` selects the reference kernel for one release.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MaxSimMode {
    #[default]
    Blocked,
    Naive,
}

impl MaxSimMode {
    pub fn parse(value: Option<&str>) -> Self {
        match value {
            Some("naive") | Some("reference") | Some("0") | Some("off") => Self::Naive,
            _ => Self::Blocked,
        }
    }
    pub fn from_env() -> Self {
        Self::parse(std::env::var("BRAIND_MAXSIM").ok().as_deref())
    }
}

/// In-place L2 normalization, zero-guarded — one definition so the guard
/// policy (leave a ~zero vector untouched rather than divide by ~0) is
/// decided once for every embedder.
pub(crate) fn normalize(v: &mut [f32]) {
    let n = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if n > 1e-8 {
        for x in v {
            *x /= n;
        }
    }
}

/// Embedded-text format versions (M4): v1 is `"{title} {chunk_text}"`;
/// v2 adds the chunk's heading breadcrumb. Stamped in the partition
/// manifest beside the model pin (`Partition::embed_text_format`); a
/// brain whose stamp differs from the running format is refused at
/// open, never silently searched, until `braind reembed` rebuilds it.
pub const EMBED_TEXT_FORMAT_LEGACY: i32 = 1;
pub const EMBED_TEXT_FORMAT: i32 = 2;

/// Which embed-text composition the write paths use (M4 A/B + rollback
/// flag). Per plan §3.5/§4 the unaccepted v2 format is opt-in only:
/// `BRAIND_EMBED_BREADCRUMB=on|breadcrumb|1|true` selects it; the
/// default (and `off|legacy|0|false`) is the v1 text until the candle
/// A/B meets the pre-registered acceptance, when the default flips in
/// a separate commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EmbedTextMode {
    Breadcrumb,
    #[default]
    Legacy,
}

impl EmbedTextMode {
    pub fn parse(value: Option<&str>) -> Self {
        match value {
            Some("on") | Some("breadcrumb") | Some("1") | Some("true") => Self::Breadcrumb,
            _ => Self::Legacy,
        }
    }

    pub fn from_env() -> Self {
        Self::parse(std::env::var("BRAIND_EMBED_BREADCRUMB").ok().as_deref())
    }

    pub fn format(self) -> i32 {
        match self {
            Self::Breadcrumb => EMBED_TEXT_FORMAT,
            Self::Legacy => EMBED_TEXT_FORMAT_LEGACY,
        }
    }
}

/// The embed-text mode this process writes under.
pub fn embed_text_mode() -> EmbedTextMode {
    EmbedTextMode::from_env()
}

/// The embed-text format this process writes (and requires at open).
pub fn current_embed_text_format() -> i32 {
    embed_text_mode().format()
}

/// The embedded text for a chunk (M4 format v2): title + heading
/// breadcrumb + chunk body. Every write path (learn, corpus import,
/// learn/corpus import via `embed_chunks`, and evals) composes doc text through
/// this one definition — a divergence would silently mismatch stored
/// vectors. An empty breadcrumb composes exactly the v1 text, so a
/// record with no headings embeds exactly as before.
pub fn embed_text(title: &str, breadcrumb: &str, chunk_text: &str) -> String {
    let breadcrumb = breadcrumb.trim();
    if breadcrumb.is_empty() {
        embed_text_legacy(title, chunk_text)
    } else {
        format!("{title} {breadcrumb} {chunk_text}")
    }
}

/// Format v1 composition, kept for the A/B arm and rollback re-embeds.
pub fn embed_text_legacy(title: &str, chunk_text: &str) -> String {
    format!("{title} {chunk_text}")
}

/// Compose under an explicit stored format (re-embed / A/B arms).
pub fn embed_text_for_format(
    format: i32,
    title: &str,
    breadcrumb: &str,
    chunk_text: &str,
) -> String {
    if format <= EMBED_TEXT_FORMAT_LEGACY {
        embed_text_legacy(title, chunk_text)
    } else {
        embed_text(title, breadcrumb, chunk_text)
    }
}

/// Compose under this process's mode (the daemon/eval write paths).
pub fn embed_text_current(title: &str, breadcrumb: &str, chunk_text: &str) -> String {
    embed_text_for_format(current_embed_text_format(), title, breadcrumb, chunk_text)
}

/// A/B variant (M4 follow-through): breadcrumb appended after the chunk
/// text (`"{title} {chunk_text} {breadcrumb}"`) instead of prepended.
/// Tests whether heading primacy/dilution at the front of the embedded
/// text hurts chunks whose distinctive content sits later in the body.
pub fn embed_text_append(title: &str, breadcrumb: &str, chunk_text: &str) -> String {
    let breadcrumb = breadcrumb.trim();
    if breadcrumb.is_empty() {
        embed_text_legacy(title, chunk_text)
    } else {
        format!("{title} {chunk_text} {breadcrumb}")
    }
}

/// A/B variant (M4 follow-through): breadcrumb only when the chunk text
/// does not already carry the breadcrumb's terms. A chunk that already
/// mentions most of its heading words gains nothing from repeating them
/// up front; the repetition only dilutes its distinctive terms. Tokens
/// are lowercase alphanumeric runs of length >= 3; a token counts as
/// carried when it appears as a substring of the lowercased chunk text
/// (so `attach` matches `attachment`, `tombstone` matches `tombstoning`).
pub fn embed_text_conditional(title: &str, breadcrumb: &str, chunk_text: &str) -> String {
    let crumb = breadcrumb.trim();
    if crumb.is_empty() {
        return embed_text_legacy(title, chunk_text);
    }
    let tokens: Vec<String> = crumb
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| t.chars().count() >= 3)
        .map(|t| t.to_lowercase())
        .collect();
    if tokens.is_empty() {
        return embed_text(title, breadcrumb, chunk_text);
    }
    let body = chunk_text.to_lowercase();
    let carried = tokens.iter().filter(|t| body.contains(t.as_str())).count();
    // At least half the breadcrumb terms already in situ: omit it.
    if carried * 2 >= tokens.len() {
        embed_text_legacy(title, chunk_text)
    } else {
        embed_text(title, breadcrumb, chunk_text)
    }
}

/// A/B variant (M4 breadcrumb-scoping follow-through): embed only the
/// breadcrumb segments that are *distinctive* for this record.
///
/// Diagnosis (M4-EVIDENCE "Variant follow-through"): q031's -0.1441 is
/// identical under prepend/append/conditional, implicating competitor
/// boosting from deep breadcrumbs in competitor docs. A segment is
/// therefore scoped out when it is not distinctive for this record:
/// the caller supplies the set of segments appearing in the
/// breadcrumbs of >= 2 distinct records (sibling-shared boilerplate
/// such as the personas' shared `Mandate` / `Quality bar` headings,
/// repeated on every chunk of every sibling and so able to boost a
/// whole family of competitors on a broad query). Segments unique to
/// one record keep their original order. When no segment survives,
/// the composition is byte-identical to legacy v1.
pub fn scope_breadcrumb(
    breadcrumb: &str,
    shared_segments: &std::collections::HashSet<String>,
) -> String {
    breadcrumb
        .split('›')
        .map(str::trim)
        .filter(|seg| !seg.is_empty())
        .filter(|seg| !shared_segments.contains(*seg))
        .collect::<Vec<_>>()
        .join(" › ")
}

/// Compose with [`scope_breadcrumb`] applied (M4 scoping variant).
pub fn embed_text_scoped(
    title: &str,
    breadcrumb: &str,
    chunk_text: &str,
    shared_segments: &std::collections::HashSet<String>,
) -> String {
    let scoped = scope_breadcrumb(breadcrumb, shared_segments);
    embed_text(title, &scoped, chunk_text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tm(rows: &[&[f32]]) -> TokenMatrix {
        let dim = rows.first().map_or(0, |r| r.len());
        TokenMatrix {
            dim,
            data: rows.iter().flat_map(|r| r.iter().copied()).collect(),
        }
    }

    #[test]
    fn only_a_measured_dense_model_has_a_rank_share() {
        let id = |model: &str, dim| ModelId {
            model: model.into(),
            revision: "r".into(),
            dim,
        };
        assert_eq!(dense_rank_share(&id(BGE_M3_REPO, 1024)), 0.30);
        // The share belongs to the model, whatever revision is pinned.
        assert_eq!(dense_rank_share(&id("BAAI/bge-m3", 1024)), 0.30);
        assert_eq!(dense_rank_share(&id("braind/hash-embed", 64)), 0.0);
        assert_eq!(dense_rank_share(&id("BAAI/bge-large-en", 1024)), 0.0);
        let hash = crate::hash_embed::HashEmbedder::new(64);
        assert_eq!(dense_rank_share(Embedder::id(&hash)), 0.0);
    }

    #[test]
    fn maxsim_scores_and_ranks() {
        // Query has two tokens along orthogonal axes.
        let query = tm(&[&[1.0, 0.0], &[0.0, 1.0]]);
        // Doc A matches both axes; doc B matches only the first.
        let doc_a = tm(&[&[1.0, 0.0], &[0.0, 1.0], &[0.5, 0.5]]);
        let doc_b = tm(&[&[1.0, 0.0], &[0.9, 0.1]]);

        let scores = NaiveMaxSim.maxsim(&query, &[&doc_a, &doc_b]);
        assert_eq!(scores.len(), 2);
        assert!(
            (scores[0] - 2.0).abs() < 1e-6,
            "A: max 1.0 per axis: {scores:?}"
        );
        assert!((scores[1] - 1.1).abs() < 1e-6, "B: 1.0 + 0.1: {scores:?}");
        assert!(scores[0] > scores[1]);
    }

    #[test]
    fn empty_doc_scores_zero() {
        let query = tm(&[&[1.0, 0.0]]);
        let empty = TokenMatrix {
            dim: 2,
            data: vec![],
        };
        let scores = NaiveMaxSim.maxsim(&query, &[&empty]);
        assert_eq!(scores, vec![0.0]);
    }

    // M4: breadcrumb composition — empty breadcrumb is byte-identical
    // to v1 (headingless records embed exactly as before); a deep
    // breadcrumb with `›` separators is carried verbatim between the
    // title and the chunk text; legacy/format dispatch never mixes.
    #[test]
    fn embed_text_includes_breadcrumb_unless_empty() {
        assert_eq!(embed_text("T", "", "body"), "T body");
        assert_eq!(
            embed_text("T", "   ", "body"),
            embed_text_legacy("T", "body")
        );
        assert_eq!(
            embed_text(
                "Paper",
                "Paper › 4 Evaluation › 4.2 Long-context",
                "finding"
            ),
            "Paper Paper › 4 Evaluation › 4.2 Long-context finding"
        );
        assert_eq!(embed_text("", "", "body"), " body");
        assert_eq!(
            embed_text_for_format(EMBED_TEXT_FORMAT_LEGACY, "T", "A › B", "body"),
            "T body"
        );
        assert_eq!(
            embed_text_for_format(EMBED_TEXT_FORMAT, "T", "A › B", "body"),
            "T A › B body"
        );
        assert_eq!(EmbedTextMode::Breadcrumb.format(), EMBED_TEXT_FORMAT);
        assert_eq!(EmbedTextMode::Legacy.format(), EMBED_TEXT_FORMAT_LEGACY);
        // §3.5: v2 is opt-in until candle acceptance; default is legacy.
        assert_eq!(EmbedTextMode::default(), EmbedTextMode::Legacy);
        assert_eq!(EmbedTextMode::parse(None), EmbedTextMode::Legacy);
        assert_eq!(EmbedTextMode::parse(Some("off")), EmbedTextMode::Legacy);
        assert_eq!(EmbedTextMode::parse(Some("on")), EmbedTextMode::Breadcrumb);
        assert_eq!(
            EmbedTextMode::parse(Some("breadcrumb")),
            EmbedTextMode::Breadcrumb
        );
        assert_ne!(
            embed_text("T", "A › B", "body"),
            embed_text("T", "", "body")
        );
    }

    #[test]
    fn embed_text_variants_append_and_conditional() {
        // Append: breadcrumb trails the body; empty == legacy.
        assert_eq!(embed_text_append("T", "A › B", "body"), "T body A › B");
        assert_eq!(embed_text_append("T", "", "body"), "T body");
        // Conditional: body already carrying the heading terms omits it
        // (attach ~ attachment, tombstone ~ tombstoning); a body that
        // lacks them keeps the prepended breadcrumb.
        assert_eq!(
            embed_text_conditional(
                "Forget — retire a record",
                "/forget — locate, confirm, tombstone",
                "forgetting it will leave a dangling edge; locate the target first"
            ),
            "Forget — retire a record forgetting it will leave a dangling edge; locate the target first"
        );
        assert_eq!(
            embed_text_conditional("T", "Alpha › Beta", "unrelated body text"),
            "T Alpha › Beta unrelated body text"
        );
        assert_eq!(embed_text_conditional("T", "", "body"), "T body");
    }

    #[test]
    fn embed_text_scoped_drops_only_shared_segments() {
        use std::collections::HashSet;
        let shared: HashSet<String> = ["Mandate".to_string()].into_iter().collect();
        // Shared boilerplate segment dropped; distinctive leaf kept.
        assert_eq!(
            scope_breadcrumb("Mandate › Dispatch contract", &shared),
            "Dispatch contract"
        );
        // A record-unique segment survives even when it restates the
        // title (sibling-distinctiveness is the only scoping rule).
        assert_eq!(
            embed_text_scoped(
                "Brains — attachment and registry management",
                "/brains — attach, detach, status, list, widen",
                "registry body",
                &shared
            ),
            "Brains — attachment and registry management /brains — attach, detach, status, list, widen registry body"
        );
        // Distinctive, non-title segment survives verbatim.
        assert_eq!(
            embed_text_scoped("Reground", "verify evidence still holds", "body", &shared),
            "Reground verify evidence still holds body"
        );
        assert_eq!(embed_text_scoped("T", "", "body", &shared), "T body");
        // All segments dropped == legacy; whitespace/separator-only too.
        let all_shared: std::collections::HashSet<String> =
            ["Mandate".to_string(), "Quality bar".to_string()]
                .into_iter()
                .collect();
        assert_eq!(
            embed_text_scoped("T", "Mandate › Quality bar", "body", &all_shared),
            embed_text_legacy("T", "body")
        );
        assert_eq!(embed_text_scoped("T", "  ›  ", "body", &shared), "T body");
        // Surviving segments keep their order.
        assert_eq!(
            scope_breadcrumb("Alpha › Mandate › Beta", &shared),
            "Alpha › Beta"
        );
    }

    #[test]
    fn maxsim_exhaustive_two_token_scores() {
        // One-hot queries expose every entry of the 2x2 score matrix.
        // Integer dots and sums here are exactly representable as f32.
        let query = tm(&[&[1., 0.], &[0., 1.]]);
        let empty = TokenMatrix {
            dim: 2,
            data: vec![],
        };
        let doc = tm(&[&[1., 2.]]);
        assert_eq!(
            BlockedMaxSim.maxsim(&empty, &[&doc])[0].to_bits(),
            NaiveMaxSim.maxsim(&empty, &[&doc])[0].to_bits()
        );
        for mut code in 0..625 {
            let [a, b, c, d] = std::array::from_fn(|_| {
                let entry = code % 5 - 2;
                code /= 5;
                entry
            });
            let x = [a as f32, b as f32];
            let y = [c as f32, d as f32];
            let one = tm(&[&x]);
            let both = tm(&[&x, &y]);
            let permuted = tm(&[&y, &x, &x]);
            let expected = (0.max(a).max(c) + 0.max(b).max(d)) as f32;
            let docs = [&empty, &one, &both, &permuted];
            let actual = BlockedMaxSim.maxsim(&query, &docs);
            assert_eq!(actual, NaiveMaxSim.maxsim(&query, &docs));
            assert_eq!(
                actual,
                [0., (0.max(a) + 0.max(b)) as f32, expected, expected]
            );
            assert!(actual[1] <= actual[2]);
        }
    }

    // M8 oracle parity: BlockedMaxSim vs NaiveMaxSim on deterministic
    // pseudo-random matrices, incl. empty, single-token, and non-finite
    // docs (naive folds NaN dots to 0 via f32::max; +inf propagates).
    #[test]
    fn blocked_maxsim_matches_naive_oracle() {
        struct Rng(u64);
        impl Rng {
            fn next(&mut self) -> f32 {
                self.0 = self
                    .0
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                ((self.0 >> 40) as f32 / (1u64 << 24) as f32) - 0.5
            }
        }
        let mut rng = Rng(0xA8);
        let mat = |rng: &mut Rng, tokens: usize, dim: usize| TokenMatrix {
            dim,
            data: (0..tokens * dim).map(|_| rng.next()).collect(),
        };
        // Parity also at dims that are not multiples of 4 (the
        // blocked kernel's remainder path), incl. real ColBERT dim 96.
        for dim in [1usize, 3, 5, 7, 13, 96] {
            let mut r2 = Rng(0xB0 + dim as u64);
            let qd = mat(&mut r2, 4, dim);
            let dd: Vec<TokenMatrix> = (0..5).map(|i| mat(&mut r2, i + 1, dim)).collect();
            let refs: Vec<&TokenMatrix> = dd.iter().collect();
            let a = NaiveMaxSim.maxsim(&qd, &refs);
            let b = BlockedMaxSim.maxsim(&qd, &refs);
            for (x, y) in a.iter().zip(&b) {
                assert!(
                    (x - y).abs() <= 1e-4 * (1.0 + x.abs()),
                    "dim {dim}: {x} vs {y}"
                );
            }
        }
        let query = mat(&mut rng, 7, 16);
        let docs: Vec<TokenMatrix> = (0..9).map(|i| mat(&mut rng, i * 3, 16)).collect();
        let refs: Vec<&TokenMatrix> = docs.iter().collect();
        let naive = NaiveMaxSim.maxsim(&query, &refs);
        let blocked = BlockedMaxSim.maxsim(&query, &refs);
        assert_eq!(naive.len(), blocked.len());
        for (a, b) in naive.iter().zip(&blocked) {
            assert!(
                (a - b).abs() <= 1e-4 * (1.0 + a.abs()),
                "naive {a} blocked {b}"
            );
        }
        // Empty and single-token docs score identically (exactly).
        let empty = TokenMatrix {
            dim: 16,
            data: vec![],
        };
        let single = mat(&mut Rng(7), 1, 16);
        assert_eq!(
            NaiveMaxSim.maxsim(&query, &[&empty, &single]),
            BlockedMaxSim.maxsim(&query, &[&empty, &single])
        );
        // Non-finite entries: NaN dot folds to 0 in both kernels; a doc
        // of pure NaN scores 0, a +inf-aligned doc scores +inf in both.
        let nan_doc = TokenMatrix {
            dim: 2,
            data: vec![f32::NAN, f32::NAN],
        };
        let inf_doc = TokenMatrix {
            dim: 2,
            data: vec![f32::INFINITY, 0.0],
        };
        let q2 = tm(&[&[1.0, 0.0]]);
        assert_eq!(BlockedMaxSim.maxsim(&q2, &[&nan_doc]), vec![0.0]);
        assert_eq!(NaiveMaxSim.maxsim(&q2, &[&nan_doc]), vec![0.0]);
        assert!(BlockedMaxSim.maxsim(&q2, &[&inf_doc])[0].is_infinite());
        assert!(NaiveMaxSim.maxsim(&q2, &[&inf_doc])[0].is_infinite());
        assert_eq!(MaxSimMode::parse(Some("naive")), MaxSimMode::Naive);
        assert_eq!(MaxSimMode::parse(None), MaxSimMode::Blocked);
    }

    #[test]
    fn documents_over_the_window_are_refused_not_cut() {
        assert_eq!(check_document_length(512, 0, 512), Ok(()));
        assert_eq!(
            check_document_length(513, 0, 512),
            Err(EmbedError::InputTooLong {
                tokens: 513,
                max: 512
            })
        );
        // Positions the encoder fills itself count against the window.
        assert_eq!(check_document_length(511, 1, 512), Ok(()));
        assert_eq!(
            check_document_length(512, 1, 512),
            Err(EmbedError::InputTooLong {
                tokens: 513,
                max: 512
            })
        );
    }

    #[test]
    fn query_truncation_keeps_the_closing_special_token() {
        let ids = |v: &[u32]| v.to_vec();
        assert_eq!(
            truncate_query_ids(ids(&[101, 1, 2, 3, 4, 102]), 4),
            [101, 1, 2, 102]
        );
        assert_eq!(truncate_query_ids(ids(&[101, 1, 102]), 3), [101, 1, 102]);
        assert_eq!(truncate_query_ids(ids(&[101, 1, 102]), 9), [101, 1, 102]);
    }

    #[test]
    fn token_matrix_shape() {
        let m = tm(&[&[1.0, 2.0, 3.0], &[4.0, 5.0, 6.0]]);
        assert_eq!(m.tokens(), 2);
        assert_eq!(m.row(1), &[4.0, 5.0, 6.0]);
    }
}
