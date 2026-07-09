//! Durable file-backed `Store` (PLAN 1.1).
//!
//! One directory per brain: `store/records.jsonl` (full snapshot, rewritten
//! atomically via temp-file + rename per commit) plus `store/VERSION`.
//! Design-conformant at v0 scale: below ~10k rows §4 prescribes exact
//! brute-force retrieval anyway, so a loaded snapshot is precisely the
//! search surface. The Lance implementation replaces this behind the same
//! `Store` seam (feature `lance`) without touching callers.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::RwLock;

use crate::error::{BrainError, Result};
use crate::record::{Record, RecordId};
use crate::store::{Snapshot, Store, Version};

pub struct FileStore {
    dir: PathBuf,
    state: RwLock<FileState>,
}

struct FileState {
    version: Version,
    records: Arc<BTreeMap<RecordId, Record>>,
}

#[derive(Clone)]
pub struct FileSnapshot {
    version: Version,
    records: Arc<BTreeMap<RecordId, Record>>,
}

impl FileStore {
    /// Open (creating if absent) the store under `dir`.
    pub fn open(dir: impl AsRef<Path>) -> Result<Self> {
        let dir = dir.as_ref().to_path_buf();
        fs::create_dir_all(&dir)?;
        let version = read_version(&dir)?;
        let records = read_records(&dir)?;
        Ok(Self {
            dir,
            state: RwLock::new(FileState {
                version,
                records: Arc::new(records),
            }),
        })
    }

    /// Atomically persist `records` at `version`: write temp files, fsync,
    /// rename over the live ones. Rename is the commit point (§6's atomic
    /// manifest swap, filesystem edition).
    fn persist(&self, version: Version, records: &BTreeMap<RecordId, Record>) -> Result<()> {
        let tmp_records = self.dir.join("records.jsonl.tmp");
        {
            let mut f = File::create(&tmp_records)?;
            for r in records.values() {
                let mut line = serde_json::to_vec(r)?;
                line.push(b'\n');
                f.write_all(&line)?;
            }
            f.sync_data()?;
        }
        let tmp_version = self.dir.join("VERSION.tmp");
        {
            let mut f = File::create(&tmp_version)?;
            f.write_all(version.to_string().as_bytes())?;
            f.sync_data()?;
        }
        // Records first, then VERSION: a crash between the two leaves an
        // old VERSION with new records — repaired by journal-tail replay,
        // never by trusting VERSION over the journal (§6).
        fs::rename(&tmp_records, self.dir.join("records.jsonl"))?;
        fs::rename(&tmp_version, self.dir.join("VERSION"))?;
        // Best-effort dir fsync so the renames themselves are durable.
        if let Ok(d) = File::open(&self.dir) {
            let _ = d.sync_all();
        }
        Ok(())
    }
}

fn read_version(dir: &Path) -> Result<Version> {
    match fs::read_to_string(dir.join("VERSION")) {
        Ok(s) => s
            .trim()
            .parse::<Version>()
            .map_err(|e| BrainError::JournalCorrupt {
                seq: 0,
                detail: format!("bad VERSION file: {e}"),
            }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(0),
        Err(e) => Err(e.into()),
    }
}

fn read_records(dir: &Path) -> Result<BTreeMap<RecordId, Record>> {
    let path = dir.join("records.jsonl");
    let mut map = BTreeMap::new();
    let file = match File::open(&path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(map),
        Err(e) => return Err(e.into()),
    };
    for line in BufReader::new(file).lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let r: Record = serde_json::from_str(&line)?;
        map.insert(r.id, r);
    }
    Ok(map)
}

impl FileStore {
    /// Full logical state (crash-repair comparison, §6).
    pub async fn state(&self) -> BTreeMap<RecordId, Record> {
        let st = self.state.read().await;
        (*st.records).clone()
    }

    /// Full replace (crash repair): persist `truth` — including removals —
    /// as the next version.
    pub async fn replace_all(&self, truth: &BTreeMap<RecordId, Record>) -> Result<Version> {
        let mut st = self.state.write().await;
        let version = st.version + 1;
        self.persist(version, truth)?;
        st.version = version;
        st.records = Arc::new(truth.clone());
        Ok(version)
    }
}

/// Append-only open helper used by the access log (not the mutation path).
pub fn append_line(path: &Path, line: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut f = OpenOptions::new().create(true).append(true).open(path)?;
    f.write_all(line)?;
    f.write_all(b"\n")?;
    Ok(())
}

#[async_trait]
impl Snapshot for FileSnapshot {
    fn version(&self) -> Version {
        self.version
    }

    async fn get(&self, id: RecordId) -> Result<Option<Record>> {
        Ok(self.records.get(&id).cloned())
    }

    async fn scan(&self) -> Result<Vec<Record>> {
        Ok(self.records.values().cloned().collect())
    }

    fn records(&self) -> Arc<BTreeMap<RecordId, Record>> {
        Arc::clone(&self.records)
    }
}

#[async_trait]
impl Store for FileStore {
    type Snap = FileSnapshot;

    async fn version(&self) -> Version {
        self.state.read().await.version
    }

    async fn snapshot(&self) -> Result<Self::Snap> {
        let st = self.state.read().await;
        Ok(FileSnapshot {
            version: st.version,
            records: Arc::clone(&st.records),
        })
    }

    async fn commit(&self, records: Vec<Record>) -> Result<Version> {
        if records.is_empty() {
            return Err(BrainError::InvalidConfig("empty commit".into()));
        }
        let mut st = self.state.write().await;
        let mut next: BTreeMap<RecordId, Record> = (*st.records).clone();
        for r in records {
            next.insert(r.id, r);
        }
        let version = st.version + 1;
        self.persist(version, &next)?;
        st.version = version;
        st.records = Arc::new(next);
        Ok(version)
    }

    async fn remove(&self, ids: Vec<RecordId>) -> Result<Version> {
        // Symmetric with commit: an empty remove must not bump the version
        // (and invalidate every index cache) for a no-op.
        if ids.is_empty() {
            return Err(BrainError::InvalidConfig("empty remove".into()));
        }
        let mut st = self.state.write().await;
        let mut next: BTreeMap<RecordId, Record> = (*st.records).clone();
        for id in ids {
            next.remove(&id);
        }
        let version = st.version + 1;
        self.persist(version, &next)?;
        st.version = version;
        st.records = Arc::new(next);
        Ok(version)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::{Kind, Origin};
    use chrono::Utc;

    fn record(title: &str) -> Record {
        Record::new(
            "perf",
            Kind::Fact,
            title,
            "body",
            vec![],
            0.5,
            Origin::default(),
            Utc::now(),
        )
    }

    #[tokio::test]
    async fn survives_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let r = record("persisted");
        {
            let store = FileStore::open(dir.path()).unwrap();
            store.commit(vec![r.clone()]).await.unwrap();
        }
        let store = FileStore::open(dir.path()).unwrap();
        assert_eq!(store.version().await, 1);
        let snap = store.snapshot().await.unwrap();
        assert_eq!(snap.get(r.id).await.unwrap().unwrap().title, "persisted");
    }

    #[tokio::test]
    async fn snapshot_isolation_holds() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileStore::open(dir.path()).unwrap();
        let r1 = record("a");
        store.commit(vec![r1.clone()]).await.unwrap();
        let snap = store.snapshot().await.unwrap();

        let r2 = record("b");
        store.commit(vec![r2.clone()]).await.unwrap();
        // Old snapshot unchanged; fresh one sees both.
        assert!(snap.get(r2.id).await.unwrap().is_none());
        assert_eq!(
            store.snapshot().await.unwrap().scan().await.unwrap().len(),
            2
        );
    }

    /// Chaos: a crash between temp-file write and rename leaves *.tmp
    /// litter but never a torn live file — reopen ignores it.
    #[tokio::test]
    async fn leftover_tmp_files_do_not_corrupt() {
        let dir = tempfile::tempdir().unwrap();
        let r = record("survives");
        {
            let store = FileStore::open(dir.path()).unwrap();
            store.commit(vec![r.clone()]).await.unwrap();
        }
        // Simulate dying mid-persist: garbage temp files alongside live ones.
        std::fs::write(dir.path().join("records.jsonl.tmp"), b"{torn").unwrap();
        std::fs::write(dir.path().join("VERSION.tmp"), b"9999").unwrap();

        let store = FileStore::open(dir.path()).unwrap();
        assert_eq!(store.version().await, 1, "VERSION.tmp must be ignored");
        let snap = store.snapshot().await.unwrap();
        assert_eq!(snap.get(r.id).await.unwrap().unwrap().title, "survives");
    }

    #[tokio::test]
    async fn remove_purges_rows() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileStore::open(dir.path()).unwrap();
        let r = record("gone");
        store.commit(vec![r.clone()]).await.unwrap();
        store.remove(vec![r.id]).await.unwrap();
        let store2 = FileStore::open(dir.path()).unwrap();
        assert!(store2
            .snapshot()
            .await
            .unwrap()
            .get(r.id)
            .await
            .unwrap()
            .is_none());
        assert_eq!(store2.version().await, 2);
    }
}
