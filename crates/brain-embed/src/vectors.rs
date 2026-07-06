//! Persistent vector cache (v0 stand-in for Lance-native vectors, §4):
//! per-brain-set sidecar keyed by (model, sha256 of chunk text), so index
//! rebuilds after a version bump only embed *new* content, and the cosine
//! duplicate/dedupe gates (§9, §12.3) have stable vectors to compare.
//!
//! Format: one binary file per model slug. Vectors from different models
//! never mix (§5.1) — the model id is part of the filename and the header,
//! and a mismatch on open starts a fresh cache.

use std::collections::HashMap;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use brain_core::record::{BrainId, Record};
use sha2::{Digest, Sha256};

use crate::retrieval::Index;
use crate::{Embedder, LateInteractionEncoder, Result, TokenMatrix};

const MAGIC: &[u8; 8] = b"BRVEC001";

type Key = [u8; 32];

pub struct VectorCache {
    path: PathBuf,
    model: String,
    map: HashMap<Key, (Vec<f32>, TokenMatrix)>,
    dirty: bool,
}

fn key_of(text: &str) -> Key {
    let mut h = Sha256::new();
    h.update(text.as_bytes());
    h.finalize().into()
}

/// Filesystem-safe slug for a model id ("BAAI/bge-m3@abc" → "BAAI-bge-m3-abc").
fn model_slug(model: &str) -> String {
    model
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '.' {
                c
            } else {
                '-'
            }
        })
        .collect()
}

impl VectorCache {
    /// Open (or start) the cache for one model under `dir`. A corrupt or
    /// mismatched file is discarded, never trusted: worst case we re-embed.
    pub fn open(dir: &Path, model: &str) -> Self {
        let path = dir.join(format!("{}.vec", model_slug(model)));
        let map = Self::load(&path, model).unwrap_or_default();
        Self {
            path,
            model: model.to_string(),
            map,
            dirty: false,
        }
    }

    fn load(path: &Path, model: &str) -> Option<HashMap<Key, (Vec<f32>, TokenMatrix)>> {
        let mut f = std::fs::File::open(path).ok()?;
        let mut buf = Vec::new();
        f.read_to_end(&mut buf).ok()?;
        let mut r = &buf[..];

        let mut magic = [0u8; 8];
        r.read_exact(&mut magic).ok()?;
        if &magic != MAGIC {
            return None;
        }
        let model_len = read_u32(&mut r)? as usize;
        let mut mbytes = vec![0u8; model_len];
        r.read_exact(&mut mbytes).ok()?;
        if String::from_utf8(mbytes).ok()? != model {
            return None;
        }

        let mut map = HashMap::new();
        loop {
            let mut key = [0u8; 32];
            match r.read_exact(&mut key) {
                Ok(()) => {}
                Err(_) => break, // clean EOF or truncated tail: stop, keep what parsed
            }
            let dense_len = read_u32(&mut r)? as usize;
            let dense = read_f32s(&mut r, dense_len)?;
            let dim = read_u32(&mut r)? as usize;
            let data_len = read_u32(&mut r)? as usize;
            let data = read_f32s(&mut r, data_len)?;
            map.insert(key, (dense, TokenMatrix { dim, data }));
        }
        Some(map)
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    pub fn get(&self, text: &str) -> Option<&(Vec<f32>, TokenMatrix)> {
        self.map.get(&key_of(text))
    }

    pub fn put(&mut self, text: &str, dense: Vec<f32>, tokens: TokenMatrix) {
        self.map.insert(key_of(text), (dense, tokens));
        self.dirty = true;
    }

    /// Drop entries not in `live_texts` (post-build GC) and persist
    /// atomically (tmp + rename). No-op when nothing changed.
    pub fn flush(&mut self, live_texts: impl Iterator<Item = impl AsRef<str>>) -> io::Result<()> {
        let live: std::collections::HashSet<Key> = live_texts.map(|t| key_of(t.as_ref())).collect();
        let before = self.map.len();
        self.map.retain(|k, _| live.contains(k));
        if !self.dirty && self.map.len() == before {
            return Ok(());
        }
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut buf = Vec::new();
        buf.extend_from_slice(MAGIC);
        write_u32(&mut buf, self.model.len() as u32);
        buf.extend_from_slice(self.model.as_bytes());
        for (k, (dense, tokens)) in &self.map {
            buf.extend_from_slice(k);
            write_u32(&mut buf, dense.len() as u32);
            write_f32s(&mut buf, dense);
            write_u32(&mut buf, tokens.dim as u32);
            write_u32(&mut buf, tokens.data.len() as u32);
            write_f32s(&mut buf, &tokens.data);
        }
        let tmp = self.path.with_extension("vec.tmp");
        std::fs::write(&tmp, &buf)?;
        std::fs::rename(&tmp, &self.path)?;
        self.dirty = false;
        Ok(())
    }
}

fn read_u32(r: &mut &[u8]) -> Option<u32> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b).ok()?;
    Some(u32::from_le_bytes(b))
}

fn write_u32(buf: &mut Vec<u8>, v: u32) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn read_f32s(r: &mut &[u8], n: usize) -> Option<Vec<f32>> {
    let mut out = Vec::with_capacity(n);
    let mut b = [0u8; 4];
    for _ in 0..n {
        r.read_exact(&mut b).ok()?;
        out.push(f32::from_le_bytes(b));
    }
    Some(out)
}

fn write_f32s(buf: &mut Vec<u8>, xs: &[f32]) {
    for x in xs {
        buf.extend_from_slice(&x.to_le_bytes());
    }
}

/// `Index::build` with cache: hits skip the model entirely; misses embed
/// and land in the cache. The caller flushes (GC + persist) after.
pub async fn build_index_cached(
    records: Vec<(BrainId, Record)>,
    embedder: &dyn Embedder,
    encoder: &dyn LateInteractionEncoder,
    cache: &mut VectorCache,
) -> Result<(Index, Vec<String>)> {
    // First pass: build the text-only surface to learn the chunk texts.
    let degraded = Index::build(records, None, None).await?;
    let texts: Vec<String> = degraded
        .chunks
        .iter()
        .map(|c| {
            let r = &degraded.records[&c.record];
            format!("{} {}", r.title, c.chunk.text)
        })
        .collect();

    // Embed only the misses, batched.
    let miss_idx: Vec<usize> = (0..texts.len())
        .filter(|i| cache.get(&texts[*i]).is_none())
        .collect();
    let miss_texts: Vec<String> = miss_idx.iter().map(|i| texts[*i].clone()).collect();
    if !miss_texts.is_empty() {
        for (batch_i, batch) in miss_texts.chunks(64).enumerate() {
            let dense = embedder.embed_docs(batch).await?;
            let tokens = encoder.encode_docs(batch).await?;
            for (j, (d, t)) in dense.into_iter().zip(tokens).enumerate() {
                cache.put(&miss_texts[batch_i * 64 + j], d, t);
            }
        }
    }

    let mut index = degraded;
    for (i, c) in index.chunks.iter_mut().enumerate() {
        if let Some((dense, tokens)) = cache.get(&texts[i]) {
            c.dense = dense.clone();
            c.tokens = tokens.clone();
        }
    }
    Ok((index, texts))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hash_embed::HashEmbedder;
    use brain_core::record::{Kind, Origin, Record};
    use chrono::Utc;

    fn rec(title: &str, body: &str) -> (BrainId, Record) {
        (
            "perf".to_string(),
            Record::new(
                "perf",
                Kind::Fact,
                title,
                body,
                vec![],
                0.8,
                Origin::default(),
                Utc::now(),
            ),
        )
    }

    #[tokio::test]
    async fn cache_round_trip_and_reuse() {
        let dir = tempfile::tempdir().unwrap();
        let e = HashEmbedder::new(32);
        let mut cache = VectorCache::open(dir.path(), "braind/hash-embed@v1");

        let (idx, texts) = build_index_cached(
            vec![rec("a", "alpha body"), rec("b", "beta body")],
            &e,
            &e,
            &mut cache,
        )
        .await
        .unwrap();
        assert_eq!(cache.len(), 2);
        assert!(idx.chunks.iter().all(|c| !c.dense.is_empty()));
        cache.flush(texts.iter()).unwrap();

        // Reopen: vectors identical without touching the embedder.
        let cache2 = VectorCache::open(dir.path(), "braind/hash-embed@v1");
        assert_eq!(cache2.len(), 2);
        for (i, c) in idx.chunks.iter().enumerate() {
            let hit = cache2.get(&texts[i]).expect("cached");
            assert_eq!(hit.0, c.dense);
            assert_eq!(hit.1, c.tokens);
        }

        // Different model id → fresh cache (§5.1: geometries never mix).
        let other = VectorCache::open(dir.path(), "BAAI/bge-m3@rev");
        assert_eq!(other.len(), 0);
    }

    #[tokio::test]
    async fn flush_gc_drops_dead_entries() {
        let dir = tempfile::tempdir().unwrap();
        let e = HashEmbedder::new(32);
        let mut cache = VectorCache::open(dir.path(), "m@1");
        let (_, texts) = build_index_cached(
            vec![rec("a", "alpha"), rec("b", "beta")],
            &e,
            &e,
            &mut cache,
        )
        .await
        .unwrap();
        cache.flush(texts.iter()).unwrap();
        assert_eq!(cache.len(), 2);

        // Rebuild with only one record: GC drops the other on flush.
        let mut cache = VectorCache::open(dir.path(), "m@1");
        let (_, texts) = build_index_cached(vec![rec("a", "alpha")], &e, &e, &mut cache)
            .await
            .unwrap();
        cache.flush(texts.iter()).unwrap();
        assert_eq!(cache.len(), 1);
        let reopened = VectorCache::open(dir.path(), "m@1");
        assert_eq!(reopened.len(), 1);
    }
}
