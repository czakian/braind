//! brain-embed: the embedding seams (§5.2).
//!
//! Phase 0 pins the traits; candle implementations (bge-m3, ColBERT) land in
//! Phase 2, the `ort` fallback behind a feature flag. A brain records which
//! `ModelId` produced its vectors (§5.1) — vectors from different models
//! never mix.

use async_trait::async_trait;

#[cfg(feature = "candle")]
pub mod candle_embed;
pub mod hash_embed;
pub mod retrieval;
pub mod store_search;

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

pub type Result<T> = std::result::Result<T, EmbedError>;

#[derive(Debug, thiserror::Error)]
pub enum EmbedError {
    #[error("model unavailable: {0}")]
    ModelUnavailable(String),
    #[error("input too long: {tokens} tokens > {max}")]
    InputTooLong { tokens: usize, max: usize },
    #[error("backend error: {0}")]
    Backend(String),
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
    async fn embed_docs(&self, texts: &[String]) -> Result<Vec<Vec<f32>>>;
    async fn embed_query(&self, text: &str) -> Result<Vec<f32>>;
}

/// ColBERT-style per-token encoder (§5.3). Documents encode at write time;
/// only queries encode per call.
#[async_trait]
pub trait LateInteractionEncoder: Send + Sync {
    fn id(&self) -> &ModelId;
    async fn encode_doc(&self, text: &str) -> Result<TokenMatrix>;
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

/// Population mean/σ, used by the §5.3 score blend (z-scoring the MaxSim
/// pool).
pub(crate) fn mean_sd<'a>(xs: impl ExactSizeIterator<Item = &'a f32>) -> (f32, f32) {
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

    #[test]
    fn token_matrix_shape() {
        let m = tm(&[&[1.0, 2.0, 3.0], &[4.0, 5.0, 6.0]]);
        assert_eq!(m.tokens(), 2);
        assert_eq!(m.row(1), &[4.0, 5.0, 6.0]);
    }
}
