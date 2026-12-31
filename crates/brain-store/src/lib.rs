//! brain-store: the v1 partition store (DESIGN-v1 §2, §6, §7).
//!
//! A brain partition is a self-contained directory — `state.sqlite` (the
//! exact plane: ledger, feedback, manifest, derived shadow/link indexes)
//! plus `knowledge.lance/` (the semantic plane: records, chunks, state
//! projections). The global catalog is a rebuildable index over the
//! partition directories; nothing is authoritative in an index.

pub mod bus;
pub mod catalog;
pub mod collections;
pub mod error;
pub mod knowledge;
pub mod ledger;
pub mod partition;
pub mod registry;
mod revision_kernel;
pub mod schema;

use std::path::{Path, PathBuf};

pub use bus::{
    closeout_event_id, durable_checkpoint_holds, encode_outbox_body, encode_outbox_body_within,
    is_retention_notice, live_window_floor_seq, matches, matches_on_host, merge_pages,
    merge_pages_for_delivery, parse_outbox_data, recover_group_settlement, resolve_ack_target,
    retention_overrun, AckState, ArchiveGap, Bus, BusCaps, BusCloseout, BusPin, ClearArchive,
    Cursor, DeliveryIdentity, DeliveryMode, Durability, Event, EventClass, GroupAssignment,
    GroupJoin, GroupRecovery, GroupRegistry, GroupScope, GroupSettlement, GroupSnapshot, NewEvent,
    OutboxEmit, OutboxRow, PendingGroupSettlement, RetentionHold, RetentionOverrun, SentIds,
    SettlementTarget, SkipSlots, SourcedEvent, SubscriptionSpec, SweepReport, ValidatedAck,
    EVENT_BODY_MAX, EVENT_CLASSES, OUTBOX_DATA_MARKER,
};
pub use catalog::{BrainEntry, Catalog, ScanReport};
pub use collections::{
    CollectionInfo, CollectionSchema, Collections, Document, FieldKind, FieldSpec, Filter,
    FilterOp, RowMatch, RowQuery,
};
pub use error::{Result, StoreError};
pub use knowledge::{
    compact_if_fragmented, hard_forget, heal, maintain, maintain_at, publish, publish_historical,
    reconcile_pending_writes, unresolved_published_intents, ChunkHit, ChunkRow, ChunkText,
    ChunkVector, Footprint, HardForget, Knowledge, MaintenanceReport, RecordRow, SearchSpec,
    StateHit, StateRow, TableFootprint, UnembeddedChunk, MAINTENANCE_FRAGMENT_THRESHOLD,
};
pub use ledger::{Item, ItemDetail, ItemFilter, ItemUpdate, Ledger, LedgerCloseout, NewItem};
pub use partition::{
    Backlink, Edge, Manifest, Outcome, Partition, QueryResult, RebuildStats, ShadowEntry,
    VersionMeta,
};
pub use registry::{
    AgentRow, AttachmentState, GroupCheckpointRow, PresenceEvent, PruneReport, Receipt,
    ReceiptClaim, ReceiptStatus, RegisterAgent, Registration, Registry, RestoredSession,
    RoleBinding, RoleState, SessionState, ROLE_DEFAULT_LEASE, TOMBSTONE_RETENTION,
};

pub use brain_core::{BrainName, HostOrigin, NameSpec, Pointer};

/// Path layout under the braind home (DESIGN-v1 §2).
#[derive(Debug, Clone)]
pub struct BraindHome {
    root: PathBuf,
}

impl BraindHome {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        BraindHome { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn catalog_path(&self) -> PathBuf {
        self.root.join("catalog.sqlite")
    }

    /// The durable agent registry's own file — authoritative session
    /// state, deliberately NOT a knowledge partition.
    pub fn registry_path(&self) -> PathBuf {
        self.root.join("registry.sqlite")
    }

    pub fn lock_path(&self) -> PathBuf {
        self.root.join("braind.lock")
    }

    pub fn token_path(&self) -> PathBuf {
        self.root.join("token")
    }

    pub fn brains_dir(&self) -> PathBuf {
        self.root.join(partition::BRAINS_DIR_NAME)
    }

    /// The directory for a brain: its validated segments nested under
    /// `brains/` (`plan/foo` → `brains/plan/foo`). A parsed name can never
    /// traverse outside `brains/`.
    pub fn brain_dir(&self, name: &BrainName) -> PathBuf {
        self.brains_dir().join(name.rel_path())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(dead_code)]
    fn brain_names_are_validated_in_core() {
        // The grammar lives in brain-core (BrainName); this only pins the
        // store-side consequence: a parsed name maps to nested dirs.
        for ok in [
            "braind",
            "maintenance-audit",
            "in8-proving",
            "x",
            "a2",
            "snake_case",
        ] {
            assert!(BrainName::parse(ok).is_ok(), "{ok:?} should be valid");
        }
        for bad in [
            "",
            "-leading",
            "_leading",
            "Upper",
            "has space",
            "dot.dot",
            "../escape",
        ] {
            assert!(BrainName::parse(bad).is_err(), "{bad:?} should be refused");
        }
    }

    #[test]
    fn home_paths() {
        let home = BraindHome::new("/tmp/x");
        assert_eq!(home.catalog_path(), PathBuf::from("/tmp/x/catalog.sqlite"));
        assert_eq!(
            home.registry_path(),
            PathBuf::from("/tmp/x/registry.sqlite")
        );
        assert_eq!(
            home.brain_dir(&BrainName::parse("alpha").unwrap()),
            PathBuf::from("/tmp/x/brains/alpha")
        );
        assert_eq!(
            home.brain_dir(&BrainName::parse("plan/foo/research").unwrap()),
            PathBuf::from("/tmp/x/brains/plan/foo/research")
        );
    }

    /// The runtime half of the P2 dependency spike: lancedb actually
    /// connects and serves a database directory in-process.
    #[tokio::test]
    async fn lancedb_connects_in_process() {
        let dir = tempfile::tempdir().unwrap();
        let db = lancedb::connect(dir.path().to_str().unwrap())
            .execute()
            .await
            .unwrap();
        let names = db.table_names().execute().await.unwrap();
        assert!(names.is_empty());
    }
}
