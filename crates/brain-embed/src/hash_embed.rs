//! Deterministic hash embedder: real cosine geometry (shared tokens →
//! similarity) with zero model weight. Serves tests, the eval harness
//! baseline, and CPU-constrained environments until the candle encoders
//! (PLAN 2.2–2.3) land behind the same traits.

use async_trait::async_trait;

use crate::{EmbedError, Embedder, LateInteractionEncoder, ModelId, Result, TokenMatrix};

pub struct HashEmbedder {
    id: ModelId,
    dim: usize,
}

impl HashEmbedder {
    pub fn new(dim: usize) -> Self {
        Self {
            id: ModelId {
                model: "braind/hash-embed".into(),
                revision: "v1".into(),
                dim,
            },
            dim,
        }
    }

    fn token_vector(&self, token: &str) -> Vec<f32> {
        // FNV-1a seed → xorshift stream → unit vector. Deterministic per token.
        let mut seed: u64 = 0xcbf29ce484222325;
        for b in token.as_bytes() {
            seed ^= *b as u64;
            seed = seed.wrapping_mul(0x100000001b3);
        }
        let mut x = seed.max(1);
        let mut v: Vec<f32> = (0..self.dim)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                // Map to [-1, 1).
                (x as f64 / u64::MAX as f64 * 2.0 - 1.0) as f32
            })
            .collect();
        normalize(&mut v);
        v
    }

    fn tokens(text: &str) -> Vec<String> {
        text.to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|t| !t.is_empty())
            .map(str::to_string)
            .collect()
    }

    fn dense(&self, text: &str) -> Result<Vec<f32>> {
        let tokens = Self::tokens(text);
        if tokens.is_empty() {
            return Err(EmbedError::Backend("empty text".into()));
        }
        let mut acc = vec![0.0f32; self.dim];
        for t in &tokens {
            for (a, x) in acc.iter_mut().zip(self.token_vector(t)) {
                *a += x;
            }
        }
        normalize(&mut acc);
        Ok(acc)
    }

    fn matrix(&self, text: &str) -> Result<TokenMatrix> {
        let tokens = Self::tokens(text);
        if tokens.is_empty() {
            return Err(EmbedError::Backend("empty text".into()));
        }
        let mut data = Vec::with_capacity(tokens.len() * self.dim);
        for t in &tokens {
            data.extend(self.token_vector(t));
        }
        Ok(TokenMatrix {
            dim: self.dim,
            data,
        })
    }
}

fn normalize(v: &mut [f32]) {
    let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 0.0 {
        for x in v.iter_mut() {
            *x /= norm;
        }
    }
}

#[async_trait]
impl Embedder for HashEmbedder {
    fn id(&self) -> &ModelId {
        &self.id
    }
    fn dim(&self) -> usize {
        self.dim
    }
    async fn embed_docs(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        texts.iter().map(|t| self.dense(t)).collect()
    }
    async fn embed_query(&self, text: &str) -> Result<Vec<f32>> {
        self.dense(text)
    }
}

#[async_trait]
impl LateInteractionEncoder for HashEmbedder {
    fn id(&self) -> &ModelId {
        &self.id
    }
    async fn encode_doc(&self, text: &str) -> Result<TokenMatrix> {
        self.matrix(text)
    }
    async fn encode_query(&self, text: &str) -> Result<TokenMatrix> {
        self.matrix(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn shared_tokens_pull_similarity_up() {
        let e = HashEmbedder::new(64);
        let a = e.embed_query("tokio mpsc channel fan-in").await.unwrap();
        let b = e
            .embed_query("tokio mpsc channel throughput")
            .await
            .unwrap();
        let c = e
            .embed_query("postgres index vacuum planner")
            .await
            .unwrap();
        let cos = |x: &[f32], y: &[f32]| x.iter().zip(y).map(|(a, b)| a * b).sum::<f32>();
        assert!(
            cos(&a, &b) > cos(&a, &c) + 0.2,
            "{} vs {}",
            cos(&a, &b),
            cos(&a, &c)
        );
    }

    #[tokio::test]
    async fn deterministic() {
        let e = HashEmbedder::new(32);
        assert_eq!(
            e.embed_query("stable").await.unwrap(),
            e.embed_query("stable").await.unwrap()
        );
    }
}
