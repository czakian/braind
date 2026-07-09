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
use std::sync::Arc;

use brain_core::record::{BrainId, Record};
use sha2::{Digest, Sha256};

use crate::retrieval::{embed_isolated, embed_text, Index};
use crate::{Embedder, LateInteractionEncoder, Result, TokenMatrix};

const MAGIC: &[u8; 8] = b"BRVEC001";

type Key = [u8; 32];

/// Entries are `Arc`-shared with the live `Index` — the corpus's vectors are
/// the daemon's dominant memory consumer, and owning a second copy here
/// doubled it.
type Entry = (Arc<Vec<f32>>, Arc<TokenMatrix>);

pub struct VectorCache {
    path: PathBuf,
    model: String,
    map: HashMap<Key, Entry>,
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

    fn load(path: &Path, model: &str) -> Option<HashMap<Key, Entry>> {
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
        if model_len > r.len() {
            // Corrupt header length — a blind `vec![0u8; n]` here would try
            // to allocate up to 4 GiB from four flipped bits.
            return None;
        }
        let mut mbytes = vec![0u8; model_len];
        r.read_exact(&mut mbytes).ok()?;
        if String::from_utf8(mbytes).ok()? != model {
            return None;
        }

        // Per-entry parse failures (truncation mid-entry, corrupt length,
        // non-finite payload) stop the scan but KEEP the entries already
        // parsed — worst case is re-embedding the tail, never the corpus.
        let mut map = HashMap::new();
        let mut dropped = false;
        loop {
            let mut key = [0u8; 32];
            match r.read_exact(&mut key) {
                Ok(()) => {}
                Err(_) => break, // clean EOF or truncated tail
            }
            let Some(entry) = read_entry(&mut r) else {
                dropped = true;
                break;
            };
            map.insert(key, entry);
        }
        if dropped {
            tracing::warn!(
                cache = %path.display(),
                kept = map.len(),
                "vector cache truncated mid-entry — kept parsed prefix, tail will re-embed"
            );
        }
        Some(map)
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    pub fn get(&self, text: &str) -> Option<&Entry> {
        self.map.get(&key_of(text))
    }

    pub fn put(&mut self, text: &str, dense: Arc<Vec<f32>>, tokens: Arc<TokenMatrix>) {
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

/// One `(dense, tokens)` entry. `None` on truncation, a length prefix larger
/// than the remaining buffer (corrupt lengths must not drive allocation), or
/// a non-finite payload (NaN dense values would sort above every finite
/// stage-1 score and permanently hijack the candidate pool).
fn read_entry(r: &mut &[u8]) -> Option<Entry> {
    let dense_len = read_u32(r)? as usize;
    let dense = read_f32s(r, dense_len)?;
    let dim = read_u32(r)? as usize;
    let data_len = read_u32(r)? as usize;
    let data = read_f32s(r, data_len)?;
    if dense.iter().chain(&data).any(|x| !x.is_finite()) {
        return None;
    }
    Some((Arc::new(dense), Arc::new(TokenMatrix { dim, data })))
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
    // Bound the length against the remaining buffer BEFORE allocating: a
    // corrupt u32 length would otherwise `with_capacity` up to 16 GiB.
    if n.checked_mul(4)? > r.len() {
        return None;
    }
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
    // First pass: build the vectorless surface to learn the chunk texts
    // (`embed_text` — the cache key — has exactly one definition).
    let shell = Index::build(records, None, None).await?;
    let texts: Vec<String> = shell
        .chunks
        .iter()
        .map(|c| {
            let r = &shell.records[&c.record];
            embed_text(&r.title, &c.chunk.text)
        })
        .collect();

    // Embed only the misses. `embed_isolated` yields empty vectors for texts
    // the model cannot embed — those are NOT cached (a transient failure
    // must heal on the next rebuild, and an empty entry would look like a
    // permanent vector), and zipping text-with-result directly removes the
    // index arithmetic that silently mis-associated on a batch-size edit.
    let miss_texts: Vec<String> = texts
        .iter()
        .filter(|t| cache.get(t).is_none())
        .cloned()
        .collect();
    if !miss_texts.is_empty() {
        let (dense, tokens) = embed_isolated(&miss_texts, embedder, encoder).await;
        for ((text, d), t) in miss_texts.iter().zip(dense).zip(tokens) {
            if !d.is_empty() {
                cache.put(text, d, t);
            }
        }
    }

    let mut index = shell;
    for (i, c) in index.chunks.iter_mut().enumerate() {
        if let Some((dense, tokens)) = cache.get(&texts[i]) {
            c.dense = Arc::clone(dense);
            c.tokens = Arc::clone(tokens);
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

    /// Corruption recovery contract: a truncated tail keeps the parsed
    /// prefix; a length-bomb header yields a fresh cache instead of a
    /// multi-GiB allocation; a NaN payload drops the entry (NaN dense
    /// scores would hijack the stage-1 top-K on every query).
    #[tokio::test]
    async fn corrupt_cache_files_degrade_safely() {
        let dir = tempfile::tempdir().unwrap();
        let e = HashEmbedder::new(32);
        let mut cache = VectorCache::open(dir.path(), "m@1");
        let (_, texts) = build_index_cached(
            vec![rec("a", "alpha"), rec("b", "beta"), rec("c", "gamma")],
            &e,
            &e,
            &mut cache,
        )
        .await
        .unwrap();
        cache.flush(texts.iter()).unwrap();
        let path = dir.path().join(format!("{}.vec", model_slug("m@1")));
        let pristine = std::fs::read(&path).unwrap();

        // Truncate mid-final-entry: the parsed prefix survives.
        std::fs::write(&path, &pristine[..pristine.len() - 7]).unwrap();
        let cache = VectorCache::open(dir.path(), "m@1");
        assert_eq!(cache.len(), 2, "prefix entries must be kept");

        // Length bomb in an entry header: stop at the corrupt entry, keep
        // the prefix, and never allocate from the bogus length.
        let mut bomb = pristine.clone();
        // First entry starts after MAGIC(8) + model_len(4) + model bytes.
        let entry_start = 8 + 4 + "m@1".len() + 32;
        bomb[entry_start..entry_start + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        std::fs::write(&path, &bomb).unwrap();
        let cache = VectorCache::open(dir.path(), "m@1");
        assert_eq!(cache.len(), 0, "corrupt first entry → empty, no huge alloc");

        // NaN payload with valid framing: the poisoned entry is dropped.
        let mut nan = pristine.clone();
        let dense_start = entry_start + 4;
        nan[dense_start..dense_start + 4].copy_from_slice(&f32::NAN.to_le_bytes());
        std::fs::write(&path, &nan).unwrap();
        let cache = VectorCache::open(dir.path(), "m@1");
        assert!(cache.len() < 3, "NaN entry must not load");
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
