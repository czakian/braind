//! The ONE write-time embedding path (DESIGN-v1 §5 isolation semantics):
//! batch first, per-text retry, then `None` — one unembeddable text must
//! never brick a brain, and every source (chunks, row projections) gets
//! the same failure shape. Dense `None` means the row cannot be found
//! (the caller decides: skip the chunk, defer the projection); a missing
//! matrix only means it reranks neutrally (§9: the matrix is optional).

use crate::codec::colbert_to_f16_bytes;
use crate::{Embedder, LateInteractionEncoder};

/// One text's stored vectors.
#[derive(Debug, Clone, PartialEq)]
pub struct Embedded {
    pub dense: Option<Vec<f32>>,
    /// f16 token matrix bytes; `None` when the encoder failed for this
    /// text.
    pub colbert: Option<Vec<u8>>,
    pub colbert_tokens: i32,
}

/// Embed `texts` for storage. Never errors: failures isolate per text.
pub async fn embed_texts(
    embedder: &dyn Embedder,
    encoder: &dyn LateInteractionEncoder,
    texts: &[String],
) -> Vec<Embedded> {
    // Both encoders share a device. Single-chunk benchmarks also favor
    // sequential document inference, and it limits peak memory on batches.
    let dense: Vec<Option<Vec<f32>>> = match embedder.embed_docs(texts).await {
        Ok(d) if d.len() == texts.len() => d.into_iter().map(Some).collect(),
        Ok(d) => {
            tracing::warn!(
                got = d.len(),
                want = texts.len(),
                "batch embed returned a short batch; retrying per-text"
            );
            per_text_dense(embedder, texts).await
        }
        Err(e) => {
            tracing::warn!(error = %e, "batch embed failed; retrying per-text");
            per_text_dense(embedder, texts).await
        }
    };
    let mats: Vec<Option<Vec<u8>>> = match encoder.encode_docs(texts).await {
        Ok(m) if m.len() == texts.len() => {
            m.iter().map(|m| Some(colbert_to_f16_bytes(m))).collect()
        }
        Ok(m) => {
            tracing::warn!(
                got = m.len(),
                want = texts.len(),
                "batch encode returned a short batch; retrying per-text"
            );
            per_text_colbert(encoder, texts).await
        }
        Err(e) => {
            tracing::warn!(error = %e, "batch encode failed; retrying per-text");
            per_text_colbert(encoder, texts).await
        }
    };
    dense
        .into_iter()
        .zip(mats)
        .map(|(dense, colbert)| {
            let colbert_tokens = colbert
                .as_ref()
                .map_or(0, |b| (b.len() / 2 / encoder.id().dim.max(1)) as i32);
            Embedded {
                dense,
                colbert,
                colbert_tokens,
            }
        })
        .collect()
}

async fn per_text_dense(embedder: &dyn Embedder, texts: &[String]) -> Vec<Option<Vec<f32>>> {
    let mut out = Vec::with_capacity(texts.len());
    for t in texts {
        match embedder.embed_docs(std::slice::from_ref(t)).await {
            Ok(mut d) if d.len() == 1 => out.push(d.pop()),
            Ok(_) => out.push(None),
            Err(e) => {
                tracing::warn!(error = %e, "text unembeddable; storing without dense");
                out.push(None);
            }
        }
    }
    out
}

async fn per_text_colbert(
    encoder: &dyn LateInteractionEncoder,
    texts: &[String],
) -> Vec<Option<Vec<u8>>> {
    let mut out = Vec::with_capacity(texts.len());
    for t in texts {
        match encoder.encode_doc(t).await {
            Ok(m) => out.push(Some(colbert_to_f16_bytes(&m))),
            Err(e) => {
                tracing::warn!(error = %e, "text unencodable; storing without a matrix");
                out.push(None);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hash_embed::HashEmbedder;
    use crate::{EmbedError, ModelId, Result, TokenMatrix};
    use async_trait::async_trait;

    /// Fails on texts containing "bad" (dense) or "ugly" (colbert); the
    /// batch call fails if ANY text is bad, forcing the per-text path.
    struct Picky(HashEmbedder);

    #[async_trait]
    impl Embedder for Picky {
        fn id(&self) -> &ModelId {
            Embedder::id(&self.0)
        }
        fn dim(&self) -> usize {
            self.0.dim()
        }
        async fn embed_docs(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
            if texts.iter().any(|t| t.contains("bad")) {
                return Err(EmbedError::Backend("bad text".into()));
            }
            self.0.embed_docs(texts).await
        }
        async fn embed_query(&self, text: &str) -> Result<Vec<f32>> {
            self.0.embed_query(text).await
        }
    }

    #[async_trait]
    impl LateInteractionEncoder for Picky {
        fn id(&self) -> &ModelId {
            LateInteractionEncoder::id(&self.0)
        }
        async fn encode_doc(&self, text: &str) -> Result<TokenMatrix> {
            if text.contains("ugly") {
                return Err(EmbedError::Backend("ugly text".into()));
            }
            self.0.encode_doc(text).await
        }
        async fn encode_query(&self, text: &str) -> Result<TokenMatrix> {
            self.0.encode_query(text).await
        }
    }

    #[tokio::test]
    async fn failures_isolate_per_text_and_never_error() {
        let p = Picky(HashEmbedder::new(16));
        let texts: Vec<String> = ["fine one", "a bad one", "an ugly one", "fine two"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let out = embed_texts(&p, &p, &texts).await;
        assert_eq!(out.len(), 4);
        assert!(out[0].dense.is_some() && out[0].colbert.is_some());
        assert!(out[1].dense.is_none(), "bad text has no dense");
        assert!(out[1].colbert.is_some(), "but its matrix is fine");
        assert!(out[2].dense.is_some());
        assert!(out[2].colbert.is_none(), "ugly text has no matrix");
        assert_eq!(out[2].colbert_tokens, 0);
        assert!(out[3].dense.is_some() && out[3].colbert.is_some());
        assert!(out[3].colbert_tokens > 0);
        // A clean batch takes the batch path and agrees with per-text.
        let clean: Vec<String> = vec!["fine one".into(), "fine two".into()];
        let a = embed_texts(&p, &p, &clean).await;
        assert_eq!(a[0], out[0]);
        assert_eq!(a[1], out[3]);
    }
}
