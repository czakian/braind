//! The `Store` seam (§0.4 of docs/PLAN.md) and an in-memory mock.
//!
//! Phase 1 implements this against Lance (dataset-per-brain, MVCC snapshot
//! reads, atomic commits — §4). Phase 0 pins the contract: version-bumped
//! writes, snapshot reads, and tombstone-aware scans. Deliberately minimal —
//! retrieval (ANN/rerank) composes on top in Phase 2, behind its own traits.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::RwLock;

use crate::error::{BrainError, Result};
use crate::record::{Record, RecordId};

/// Monotonic per-brain dataset version. The writer bumps it *before*
/// releasing the write lock, which is what makes read-after-write hold (§6).
pub type Version = u64;

/// An immutable snapshot of one brain at a version. Readers clone a handle
/// and search lock-free against it (§6).
#[async_trait]
pub trait Snapshot: Send + Sync {
    fn version(&self) -> Version;
    async fn get(&self, id: RecordId) -> Result<Option<Record>>;
    /// All records, tombstones included — callers filter (§9 forget semantics).
    async fn scan(&self) -> Result<Vec<Record>>;
    /// Shared, zero-copy view of the same records. `scan` deep-clones every
    /// record per call — on the think/status hot paths that is the whole
    /// brain allocated per request; iterate this instead.
    fn records(&self) -> Arc<BTreeMap<RecordId, Record>>;
}

/// Write/read surface for one brain's dataset. Implementations must make
/// `commit` atomic (Lance manifest swap, §4) and only return once the write
/// is durable — the journal append has already happened by then (§6).
#[async_trait]
pub trait Store: Send + Sync {
    type Snap: Snapshot;

    /// Current committed version.
    async fn version(&self) -> Version;

    /// Snapshot the current version for lock-free reads.
    async fn snapshot(&self) -> Result<Self::Snap>;

    /// Upsert a batch of records as one atomic commit; returns the new
    /// version. Insert and update are deliberately one operation: the
    /// journal entry carries full post-op state, and so does this.
    async fn commit(&self, records: Vec<Record>) -> Result<Version>;

    /// Physically remove rows (purge/hard-forget §9). The journal remains
    /// the audit trail.
    async fn remove(&self, ids: Vec<RecordId>) -> Result<Version>;
}

/// In-memory store for tests and journal-replay verification (Phase 0 exit
/// criterion). Semantics match the contract; durability obviously doesn't.
#[derive(Default, Clone)]
pub struct MemoryStore {
    inner: Arc<RwLock<MemoryInner>>,
}

#[derive(Default)]
struct MemoryInner {
    version: Version,
    records: BTreeMap<RecordId, Record>,
}

#[derive(Clone)]
pub struct MemorySnapshot {
    version: Version,
    records: Arc<BTreeMap<RecordId, Record>>,
}

impl MemoryStore {
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
impl Snapshot for MemorySnapshot {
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
impl Store for MemoryStore {
    type Snap = MemorySnapshot;

    async fn version(&self) -> Version {
        self.inner.read().await.version
    }

    async fn snapshot(&self) -> Result<Self::Snap> {
        let inner = self.inner.read().await;
        Ok(MemorySnapshot {
            version: inner.version,
            records: Arc::new(inner.records.clone()),
        })
    }

    async fn commit(&self, records: Vec<Record>) -> Result<Version> {
        if records.is_empty() {
            return Err(BrainError::InvalidConfig("empty commit".into()));
        }
        let mut inner = self.inner.write().await;
        for r in records {
            inner.records.insert(r.id, r);
        }
        inner.version += 1;
        Ok(inner.version)
    }

    async fn remove(&self, ids: Vec<RecordId>) -> Result<Version> {
        // Symmetric with commit: an empty remove must not bump the version
        // (and invalidate every index cache) for a no-op.
        if ids.is_empty() {
            return Err(BrainError::InvalidConfig("empty remove".into()));
        }
        let mut inner = self.inner.write().await;
        for id in ids {
            inner.records.remove(&id);
        }
        inner.version += 1;
        Ok(inner.version)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::journal::{Actor, Journal, Op};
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
    async fn snapshot_isolation_and_read_after_write() {
        let store = MemoryStore::new();
        let r = record("a");
        let before = store.snapshot().await.unwrap();

        let v1 = store.commit(vec![r.clone()]).await.unwrap();
        assert_eq!(v1, 1);

        // The old snapshot is undisturbed (MVCC); a new one sees the write.
        assert!(before.get(r.id).await.unwrap().is_none());
        let after = store.snapshot().await.unwrap();
        assert_eq!(after.version(), v1);
        assert_eq!(after.get(r.id).await.unwrap().unwrap().title, "a");
    }

    /// Phase 0 exit criterion: journal replay rebuilds a brain that matches
    /// the store state produced by the same writes.
    #[tokio::test]
    async fn journal_replay_matches_store_state() {
        let dir = tempfile::tempdir().unwrap();
        let mut journal = Journal::open(dir.path()).unwrap();
        let store = MemoryStore::new();
        let actor = Actor {
            host: "t".into(),
            agent: "t".into(),
            session: None,
            job: None,
        };

        // Write path per §6: journal (fsync) then commit.
        let mut r1 = record("one");
        let r2 = record("two");
        for r in [&r1, &r2] {
            journal
                .append(Op::Learn, actor.clone(), None, (*r).clone(), Utc::now())
                .unwrap();
            store.commit(vec![(*r).clone()]).await.unwrap();
        }
        r1.tombstone = true;
        journal
            .append(Op::Forget, actor.clone(), None, r1.clone(), Utc::now())
            .unwrap();
        store.commit(vec![r1.clone()]).await.unwrap();

        // Rebuild from journal alone and compare against the store.
        let rebuilt = journal.rebuild().unwrap();
        let snap = store.snapshot().await.unwrap();
        let mut live = snap.scan().await.unwrap();
        live.sort_by_key(|r| r.id);
        let mut from_journal: Vec<_> = rebuilt.into_values().collect();
        from_journal.sort_by_key(|r| r.id);
        assert_eq!(live, from_journal);
    }
}
