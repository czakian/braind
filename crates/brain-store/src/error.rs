pub type Result<T, E = StoreError> = std::result::Result<T, E>;

/// Error taxonomy for the partition store (DESIGN-v1 §2, §6, §7).
/// Machine-readable variants so tool handlers can refuse loudly with
/// `reason` fields instead of guessing.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("brain not found: {0}")]
    BrainNotFound(String),

    #[error("partition already exists: {0}")]
    AlreadyExists(String),

    #[error("not a brain partition (no state.sqlite): {0}")]
    NotAPartition(String),

    #[error(transparent)]
    Core(#[from] brain_core::BrainError),

    #[error("invalid manifest in {path}: {detail}")]
    InvalidManifest { path: String, detail: String },

    #[error(
        "state schema version {found} is newer than this build supports ({supported}): {path}"
    )]
    SchemaTooNew {
        path: String,
        found: i32,
        supported: i32,
    },

    #[error(
        "schema version {found} is behind this build ({supported}) with no migration path: {path}"
    )]
    SchemaBehind {
        path: String,
        found: i32,
        supported: i32,
    },

    #[error("unknown {what}: {value:?} (expected one of {expected})")]
    UnknownVocab {
        what: &'static str,
        value: String,
        expected: &'static str,
    },

    #[error(
        "index conflict for entity {entity_id}: rev {rev} maps to versions {existing} and {incoming}"
    )]
    RevConflict {
        entity_id: String,
        rev: i64,
        existing: String,
        incoming: String,
    },

    #[error(
        "partition {0} is poisoned: a post-publication failure could not be healed — reopen to recover"
    )]
    Poisoned(String),

    #[error("invalid id {0:?}: expected [A-Za-z0-9_-]+ (ULID charset)")]
    InvalidId(String),

    #[error("invalid publication: {0}")]
    InvalidPublication(String),

    #[error("item not found: {0}")]
    ItemNotFound(i64),

    #[error("event body is {bytes} bytes (at most {max})")]
    EventBodyTooLarge { bytes: usize, max: usize },

    #[error(
        "event identity conflict: event_id {event_id} and source_event_id {source_event_id} identify different events"
    )]
    EventKeyConflict {
        event_id: String,
        source_event_id: String,
    },

    #[error("invalid timestamp {0:?}: expected RFC 3339")]
    InvalidTimestamp(String),

    /// The space is at its bus ingest capacity (E4): this refuses NEW
    /// bus traffic only — ledger/knowledge writes in the same partition
    /// never pass through here, and an outbox row that hits it stays
    /// unpublished in its source instead of failing the state write.
    #[error(
        "bus rate limited: {in_last_minute} events in the last minute (burst {burst}), \
         {in_last_ten_minutes} in the last ten minutes (sustained {rate_per_min}/min); \
         new bus traffic refused, state writes unaffected"
    )]
    BusRateLimited {
        rate_per_min: u64,
        burst: u64,
        in_last_minute: i64,
        in_last_ten_minutes: i64,
    },

    /// A replay cursor sits before the live window (E4): events after
    /// `your_seq` have moved to the archive, so replaying would silently
    /// skip them. The caller must resync explicitly from `floor_seq`
    /// (the highest archived seq) toward `head_seq`.
    #[error(
        "resync required for source {source_brain}: cursor at seq {your_seq} precedes the live \
         window (floor seq {floor_seq}, head seq {head_seq}); replay would skip archived events"
    )]
    ResyncRequired {
        source_brain: String,
        your_seq: i64,
        floor_seq: i64,
        head_seq: i64,
    },

    #[error("invalid delivery cursor: {0}")]
    InvalidCursor(String),

    #[error("event not found: {0}")]
    EventNotFound(String),

    #[error(
        "ack gap for source {source_brain}: event {event_id} is at seq {found}, \
         but seq {expected} is still unacked (nothing advanced)"
    )]
    AckGap {
        source_brain: String,
        event_id: String,
        expected: i64,
        found: i64,
    },

    #[error("ack refused: {0}")]
    AckRefused(String),

    /// An ack named an event the session was never sent (T3a
    /// `mark_sent` evidence): stored in the partition is not received.
    #[error("event_id not yet sent to this session: {0}")]
    UnsentEvent(String),

    /// One event_id at two `(source, seq)` positions (or two ids in one
    /// slot): per-partition uniqueness does not make them one event.
    #[error("conflicting event position: {0}")]
    ConflictingEventPosition(String),

    /// The stored opaque cursor blob changed since an advance was
    /// computed from it; the stale write is refused whole (the daemon
    /// compares bytes only and owns no cursor semantics).
    #[error(
        "stale cursor checkpoint for session {0}: the stored blob changed since the \
         advance was computed (nothing written)"
    )]
    StaleCursor(String),

    #[error(
        "ambiguous source name for partition {path}: multiple plausible brains roots give \
         {candidates:?}; open with Partition::open_in under a known brains root or call \
         set_source_name before a tagged bus append"
    )]
    AmbiguousSourceName {
        path: String,
        candidates: Vec<String>,
    },

    #[error(
        "source name for partition {path} cannot be tied to its lexical catalog spelling \
         (the caller's path traverses to a different directory than the lexical `..` \
         resolution, e.g. through a symlink); open with Partition::open_in under a known \
         brains root or call set_source_name before a tagged bus append"
    )]
    UntiedSourceName { path: String },

    #[error("status conflict on item {id}: expected {expected:?}, is {actual:?}")]
    StatusConflict {
        id: i64,
        expected: String,
        actual: String,
    },

    #[error("dependency cycle: item {item} cannot require {requires}")]
    DependencyCycle { item: i64, requires: i64 },

    /// A docket transition the frozen table has no row for (D1):
    /// refused naming the from/to pair, the row untouched.
    #[error("illegal transition for item {id}: {from} -> {to} via {transition}")]
    IllegalTransition {
        id: i64,
        from: String,
        to: String,
        transition: &'static str,
    },

    /// A legal-shaped docket step refused by revalidation (accept)
    /// or by the caller/transition ownership split (`update` may
    /// never enter or leave `awaiting_review`).
    #[error("transition refused for item {id}: {reason}")]
    TransitionRefused { id: i64, reason: String },

    /// Space/bundle kind is set once at creation (D1): a later,
    /// different kind refuses.
    #[error("partition kind already set to {existing:?}; refusing to change it to {requested:?}")]
    PartitionKindConflict { existing: String, requested: String },

    #[error("invalid collection schema: {0}")]
    InvalidSchema(String),

    #[error("invalid document: {0}")]
    InvalidDocument(String),

    #[error("unknown collection: {0}")]
    UnknownCollection(String),

    #[error("session {0} has ended; re-register to resume it")]
    SessionEnded(String),

    #[error("write target {0} is not attached to this session")]
    WriteTargetNotCovered(String),

    #[error("invalid query: {0}")]
    InvalidQuery(String),

    #[error("query timed out after {0:?}")]
    QueryTimeout(std::time::Duration),

    #[error("knowledge tables at {path} predate this build ({detail}); rebuild them with `braind reembed <brain>` (daemon stopped)")]
    KnowledgeSchemaBehind { path: String, detail: String },

    /// A schema migration left dangling foreign keys: refused inside
    /// the migration transaction, so the database stays at its old
    /// version, untouched.
    #[error("foreign key check failed after schema migration: {0} violation(s)")]
    ForeignKeyCheckFailed(i64),

    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error("lance error: {0}")]
    Lance(#[from] lancedb::Error),

    #[error("arrow/query error: {0}")]
    Arrow(String),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}
