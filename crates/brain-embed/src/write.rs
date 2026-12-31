//! The ONE write-time embedding path (DESIGN-v1 §5 isolation semantics):
//! batch first, per-text retry, then `None` with the reason — one
//! unembeddable text must never brick a brain, and every source (chunks, row
//! projections) gets the same failure shape. Dense `None` means the row cannot be found
//! (the caller decides: skip the chunk, defer the projection); a missing
//! matrix only means it reranks neutrally (§9: the matrix is optional).
//!
//! The encoders refuse a document over their window instead of cutting it.
//! Chunks are sized by an estimate of the tokenizer, so a rare one still
//! lands over the window; retrying it can never succeed. Such a text is
//! embedded here as consecutive windows that cover all of it (see
//! [`halves`]): its matrix is the windows' matrices in order, its dense
//! vector their length-weighted mean. Nothing is cut off, and the text
//! keeps its one row.

use crate::codec::colbert_to_f16_bytes;
use crate::{EmbedError, Embedder, LateInteractionEncoder, Result};

/// One text's stored vectors.
#[derive(Debug, Clone, PartialEq)]
pub struct Embedded {
    pub dense: Option<Vec<f32>>,
    /// f16 token matrix bytes; `None` when the encoder failed for this
    /// text.
    pub colbert: Option<Vec<u8>>,
    pub colbert_tokens: i32,
    /// Why `dense` is `None`; `None` when it was embedded.
    pub dense_error: Option<EmbedError>,
    /// Why `colbert` is `None`; `None` when it was encoded.
    pub colbert_error: Option<EmbedError>,
}

/// The dense half of [`embed_texts`], for callers that need no matrix: one
/// result per text, batch first, then per text.
pub async fn embed_dense(embedder: &dyn Embedder, texts: &[String]) -> Vec<Result<Vec<f32>>> {
    if texts.is_empty() {
        return Vec::new();
    }
    match embedder.embed_docs(texts).await {
        Ok(d) if d.len() == texts.len() => d.into_iter().map(Ok).collect(),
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
    }
}

/// Embed `texts` for storage. Never errors: failures isolate per text and
/// are reported beside it.
pub async fn embed_texts(
    embedder: &dyn Embedder,
    encoder: &dyn LateInteractionEncoder,
    texts: &[String],
) -> Vec<Embedded> {
    // Both encoders share a device. Single-chunk benchmarks also favor
    // sequential document inference, and it limits peak memory on batches.
    let dense = embed_dense(embedder, texts).await;
    let mats: Vec<Result<Vec<u8>>> = match encoder.encode_docs(texts).await {
        Ok(m) if m.len() == texts.len() => m.iter().map(|m| Ok(colbert_to_f16_bytes(m))).collect(),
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
            let (dense, dense_error) = split(dense);
            let (colbert, colbert_error) = split(colbert);
            let colbert_tokens = colbert
                .as_ref()
                .map_or(0, |b| (b.len() / 2 / encoder.id().dim.max(1)) as i32);
            Embedded {
                dense,
                colbert,
                colbert_tokens,
                dense_error,
                colbert_error,
            }
        })
        .collect()
}

fn split<T>(result: Result<T>) -> (Option<T>, Option<EmbedError>) {
    match result {
        Ok(value) => (Some(value), None),
        Err(e) => (None, Some(e)),
    }
}

/// A piece shorter than this is not split further. A tokenizer spends at
/// most one position per byte, so a piece this small that is still refused
/// as too long is refused for another reason, and its refusal stands.
const MIN_WINDOW_BYTES: usize = 64;

/// `text` as two non-empty parts that concatenate back to it, cut after the
/// whitespace nearest its middle, or at the char boundary nearest the middle
/// when it has no such whitespace. A cut that would leave only whitespace on
/// one side is taken last. `None` for a text of fewer than two chars.
fn halves(text: &str) -> Option<(&str, &str)> {
    let mid = text.len() / 2;
    let nearest = |cuts: &mut dyn Iterator<Item = usize>| cuts.min_by_key(|cut| cut.abs_diff(mid));
    // Between these, both sides of a cut hold more than whitespace.
    let lead = text.len() - text.trim_start().len();
    let end = text.trim_end().len();
    let inner = |cut: &usize| *cut > lead && *cut < end;
    let boundaries = || text.char_indices().map(|(i, _)| i).filter(|&i| i > 0);
    let after_space = nearest(
        &mut text
            .char_indices()
            .filter(|(_, c)| c.is_whitespace())
            .map(|(i, c)| i + c.len_utf8())
            .filter(inner),
    );
    let cut = after_space
        .or_else(|| nearest(&mut boundaries().filter(inner)))
        .or_else(|| nearest(&mut boundaries()))?;
    Some(text.split_at(cut))
}

/// The pieces of `text` that `embed` accepts, in order, each with its
/// result: `text` itself when it fits the window, otherwise its halves,
/// split again while they are refused as too long. Any other failure, and
/// a refusal of a piece too small to split, fails the whole text.
async fn in_windows<'a, T, F>(text: &'a str, mut embed: F) -> Result<Vec<(&'a str, T)>>
where
    F: FnMut(
        &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<T>> + Send + 'a>>,
{
    let mut done = Vec::new();
    let mut pending = vec![text];
    while let Some(piece) = pending.pop() {
        match embed(piece).await {
            Ok(value) => done.push((piece, value)),
            Err(e @ EmbedError::InputTooLong { .. }) => {
                match halves(piece).filter(|_| piece.len() >= MIN_WINDOW_BYTES) {
                    Some((head, tail)) => {
                        pending.push(tail);
                        pending.push(head);
                    }
                    None => return Err(e),
                }
            }
            Err(e) => return Err(e),
        }
    }
    Ok(done)
}

async fn dense_of_one(embedder: &dyn Embedder, text: &str) -> Result<Vec<f32>> {
    let text = text.to_string();
    embedder
        .embed_docs(std::slice::from_ref(&text))
        .await
        .and_then(|mut d| match (d.len(), d.pop()) {
            (1, Some(vector)) => Ok(vector),
            (got, _) => Err(EmbedError::Backend(format!(
                "embedder returned {got} vectors for one text"
            ))),
        })
}

/// The mean of the window vectors, weighted by window length and scaled to
/// their mean norm, so that a text of unit-norm windows has a unit-norm
/// vector.
fn mean_of_windows(windows: &[(&str, Vec<f32>)]) -> Vec<f32> {
    let total: f32 = windows.iter().map(|(piece, _)| piece.len() as f32).sum();
    let norm = |v: &[f32]| v.iter().map(|x| x * x).sum::<f32>().sqrt();
    let mut mean = vec![0.0f32; windows.first().map_or(0, |(_, v)| v.len())];
    let mut mean_norm = 0.0;
    for (piece, vector) in windows {
        let weight = piece.len() as f32 / total;
        mean_norm += weight * norm(vector);
        for (m, x) in mean.iter_mut().zip(vector) {
            *m += weight * x;
        }
    }
    let scale = norm(&mean);
    if scale > 0.0 {
        for m in &mut mean {
            *m *= mean_norm / scale;
        }
    }
    mean
}

async fn per_text_dense(embedder: &dyn Embedder, texts: &[String]) -> Vec<Result<Vec<f32>>> {
    let mut out = Vec::with_capacity(texts.len());
    for t in texts {
        let result = in_windows(t, |piece| Box::pin(dense_of_one(embedder, piece)))
            .await
            .map(|mut windows| match windows.len() {
                1 => windows.remove(0).1,
                _ => mean_of_windows(&windows),
            });
        if let Err(e) = &result {
            tracing::warn!(error = %e, "text has no dense vector");
        }
        out.push(result);
    }
    out
}

async fn per_text_colbert(
    encoder: &dyn LateInteractionEncoder,
    texts: &[String],
) -> Vec<Result<Vec<u8>>> {
    let mut out = Vec::with_capacity(texts.len());
    for t in texts {
        let result = in_windows(t, |piece| Box::pin(encoder.encode_doc(piece)))
            .await
            .map(|windows| {
                windows
                    .iter()
                    .flat_map(|(_, matrix)| colbert_to_f16_bytes(matrix))
                    .collect()
            });
        if let Err(e) = &result {
            tracing::warn!(error = %e, "text unencodable; storing without a matrix");
        }
        out.push(result);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hash_embed::HashEmbedder;
    use crate::{ModelId, Result, TokenMatrix};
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
            if text.contains("long") {
                return Err(EmbedError::InputTooLong {
                    tokens: 900,
                    max: 512,
                });
            }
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
        // Each failure carries its reason to the caller.
        assert_eq!(
            out[1].dense_error,
            Some(EmbedError::Backend("bad text".into()))
        );
        assert_eq!(
            out[2].colbert_error,
            Some(EmbedError::Backend("ugly text".into()))
        );
        for ok in [&out[0], &out[3]] {
            assert!(ok.dense_error.is_none() && ok.colbert_error.is_none());
        }
        // A refusal that no split can lift is reported as it was given.
        let long = embed_texts(&p, &p, &["a long one".to_string()]).await;
        assert_eq!(
            long[0].colbert_error,
            Some(EmbedError::InputTooLong {
                tokens: 900,
                max: 512
            })
        );
        assert!(long[0].dense.is_some() && long[0].dense_error.is_none());
        // A clean batch takes the batch path and agrees with per-text.
        let clean: Vec<String> = vec!["fine one".into(), "fine two".into()];
        let a = embed_texts(&p, &p, &clean).await;
        assert_eq!(a[0], out[0]);
        assert_eq!(a[1], out[3]);
    }

    /// Both encoders with a window of `0` whitespace-separated words: a
    /// longer document is refused, as the pinned encoders refuse one over
    /// their position window.
    struct Windowed(HashEmbedder, usize);

    impl Windowed {
        fn check(&self, text: &str) -> Result<()> {
            crate::check_document_length(text.split_whitespace().count(), 0, self.1)
        }
    }

    #[async_trait]
    impl Embedder for Windowed {
        fn id(&self) -> &ModelId {
            Embedder::id(&self.0)
        }
        fn dim(&self) -> usize {
            self.0.dim()
        }
        async fn embed_docs(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
            for t in texts {
                self.check(t)?;
            }
            self.0.embed_docs(texts).await
        }
        async fn embed_query(&self, text: &str) -> Result<Vec<f32>> {
            self.0.embed_query(text).await
        }
    }

    #[async_trait]
    impl LateInteractionEncoder for Windowed {
        fn id(&self) -> &ModelId {
            LateInteractionEncoder::id(&self.0)
        }
        async fn encode_doc(&self, text: &str) -> Result<TokenMatrix> {
            self.check(text)?;
            self.0.encode_doc(text).await
        }
        async fn encode_query(&self, text: &str) -> Result<TokenMatrix> {
            self.0.encode_query(text).await
        }
    }

    fn numbered(words: usize) -> String {
        (0..words)
            .map(|i| format!("word{i:04}"))
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[tokio::test]
    async fn a_text_over_the_window_is_embedded_as_its_windows() {
        let w = Windowed(HashEmbedder::new(16), 40);
        let long = numbered(150);
        let texts = vec!["short and fine".to_string(), long.clone()];
        let out = embed_texts(&w, &w, &texts).await;

        // The short text is what it would have been alone.
        let alone = embed_texts(&w, &w, &texts[..1]).await;
        assert_eq!(out[0], alone[0]);

        // The long one has both vectors, and no failure to report.
        let e = &out[1];
        assert!(
            e.dense_error.is_none() && e.colbert_error.is_none(),
            "{e:?}"
        );
        let dense = e.dense.as_ref().expect("a dense vector");
        assert_eq!(dense.len(), 16);
        assert!(dense.iter().all(|x| x.is_finite()));
        assert!(dense.iter().any(|x| *x != 0.0));

        // Its matrix is the matrices of consecutive windows that cover the
        // whole text, in order: nothing is cut off and nothing repeats.
        let pieces = windows(&long);
        assert!(pieces.len() >= 4, "{}", pieces.len());
        assert_eq!(pieces.concat(), long);
        let mut want = Vec::new();
        for piece in &pieces {
            assert!(piece.split_whitespace().count() <= 40, "{piece:?}");
            want.extend(colbert_to_f16_bytes(&w.0.encode_doc(piece).await.unwrap()));
        }
        assert_eq!(e.colbert.as_ref().expect("a matrix"), &want);
        assert_eq!(e.colbert_tokens as usize, want.len() / 2 / 16);

        // The dense vector is nearer to each window than an unrelated text
        // is: every part of the text can still be found.
        let unrelated = w.0.embed_docs(&["zebra quartz".to_string()]).await.unwrap();
        for piece in &pieces {
            let v = w.0.embed_docs(&[piece.to_string()]).await.unwrap();
            assert!(cos(dense, &v[0]) > cos(dense, &unrelated[0]), "{piece:?}");
        }

        /// The windows the fallback embeds: halves, until each fits.
        fn windows(text: &str) -> Vec<&str> {
            if text.split_whitespace().count() <= 40 {
                return vec![text];
            }
            let (a, b) = halves(text).expect("splittable");
            let mut out = windows(a);
            out.extend(windows(b));
            out
        }
        fn cos(a: &[f32], b: &[f32]) -> f32 {
            let dot: f32 = a.iter().zip(b).map(|(x, y)| x * y).sum();
            let n = |v: &[f32]| v.iter().map(|x| x * x).sum::<f32>().sqrt();
            dot / (n(a) * n(b))
        }
    }

    #[test]
    fn halves_cut_at_the_whitespace_nearest_the_middle() {
        assert_eq!(
            halves("alpha beta gamma delta"),
            Some(("alpha beta ", "gamma delta"))
        );
        // No whitespace: the char boundary nearest the middle.
        assert_eq!(halves("абвг"), Some(("аб", "вг")));
        assert_eq!(halves("ab"), Some(("a", "b")));
        // Whitespace only at an end is no place to cut.
        assert_eq!(halves(" ab"), Some((" a", "b")));
        assert_eq!(halves("ab \n"), Some(("a", "b \n")));
        assert_eq!(halves("   "), Some((" ", "  ")));
        assert_eq!(halves("é"), None);
        assert_eq!(halves(""), None);
        for text in ["a b", "日本語のテキスト", "x  y\n\nz", "tab\tsep"] {
            let (a, b) = halves(text).unwrap();
            assert!(!a.is_empty() && !b.is_empty());
            assert_eq!(format!("{a}{b}"), text);
        }
    }
}
