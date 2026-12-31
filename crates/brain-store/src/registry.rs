//! The host-level durable agent registry (bus epic 1 / R1): agents,
//! durable session state, and append-only presence events in their own
//! `registry.sqlite` under the braind home — the catalog's file pattern,
//! but AUTHORITATIVE operational state (exact plane), never a knowledge
//! partition and never rebuildable from a scan. Registration creates
//! zero knowledge records and opens no partition.
//!
//! Identity here is addressing, presence, provenance, and session
//! continuity only (trusted-local model): labels are self-described,
//! stored verbatim, and never validated as authority. This store knows
//! no credentials, tokens, grants, or authorization.
//!
//! Time is always caller-supplied (`at` / `now`): the daemon owns the
//! clock (and tests inject one); persisted truth is wall-clock RFC 3339
//! text like every other store timestamp.

use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use brain_core::{BrainName, NameSpec};
use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};

use crate::error::{Result, StoreError};

/// Frozen retention for the compact session→agent tombstone (the agents
/// row) plus session_state (write target, attachments, cursor recovery):
/// presence prunes at the session TTL, but an expired session stays
/// distinguishable from a never-seen one for the full 90-day live
/// window; beyond it, prune removes the rows and restore is `None`
/// (the caller's explicit-resync signal).
pub const TOMBSTONE_RETENTION: Duration = Duration::from_secs(90 * 24 * 3600);

pub const REGISTRY_SCHEMA_VERSION: i32 = 4;
/// Default role lease when claimed via registration (matches session TTL default).
pub const ROLE_DEFAULT_LEASE: Duration = Duration::from_secs(24 * 3600);
/// `application_id` ownership magic, "BNDR" big-endian ASCII — checked
/// before any pragma touches the file, like state/catalog (schema.rs).
pub const REGISTRY_APP_ID: i32 = 0x424E4452;

const REGISTRY_DDL: &str = r#"
-- Self-described provenance labels (harness/model/persona/...) are
-- stored verbatim, never validated as authority. agent_id is
-- daemon-assigned at first registration; session_id is the ordinary
-- transport session string and the idempotent-resume key.
CREATE TABLE agents (
  agent_id         TEXT PRIMARY KEY,
  session_id       TEXT UNIQUE NOT NULL,
  harness          TEXT,
  model            TEXT,
  harness_session  TEXT,
  cwd              TEXT,
  persona          TEXT,
  parent_agent_id  TEXT,
  registered_at    TEXT NOT NULL,
  last_heartbeat_at TEXT NOT NULL,
  ended_at         TEXT
);
CREATE INDEX idx_agents_heartbeat ON agents(last_heartbeat_at);

-- Durable session state, keyed by session_id alone: a legacy
-- unregistered session still persists its attach state (R2), so there
-- is deliberately NO foreign key to agents.
CREATE TABLE session_state (
  session_id        TEXT PRIMARY KEY,
  attachments_json  TEXT NOT NULL DEFAULT '[]',
  write_target      TEXT,
  subscriptions_json TEXT NOT NULL DEFAULT '[]',
  cursor_blob       BLOB,
  role              TEXT,
  role_generation   INTEGER,
  updated_at        TEXT NOT NULL
);

-- Append-only presence log; pruned at the presence TTL while the
-- agents/session_state rows live on to the tombstone retention.
CREATE TABLE presence_events (
  id       INTEGER PRIMARY KEY,
  agent_id TEXT NOT NULL,
  at       TEXT NOT NULL,
  kind     TEXT NOT NULL CHECK (kind IN ('register','heartbeat','end'))
);
CREATE INDEX idx_presence_agent ON presence_events(agent_id, id);
"#;

/// v2 (item 28): durable gRPC write receipts, keyed by
/// (session_id, request_id). A row is claimed BEFORE dispatch and
/// completed with the exact result bytes BEFORE any reply chunk
/// streams, so a dropped reply retried in the same session replays
/// the stored result instead of re-executing. `payload_hash` is the
/// caller-computed sha256 of the canonical `verb||args_json` bytes;
/// reusing the key under a different hash is refused by the caller
/// from the stored row. Retention is the 90-day tombstone window.
const RECEIPTS_DDL: &str = r#"
CREATE TABLE receipts (
  session_id   TEXT NOT NULL,
  request_id   TEXT NOT NULL,
  verb         TEXT NOT NULL,
  payload_hash BLOB NOT NULL,
  status       TEXT NOT NULL CHECK (status IN ('claimed','completed')),
  result_json  TEXT,
  is_error     INTEGER CHECK (is_error IN (0, 1)),
  created_at   TEXT NOT NULL,
  completed_at TEXT,
  PRIMARY KEY (session_id, request_id)
);
CREATE INDEX idx_receipts_created ON receipts(created_at);
"#;

/// v3 (N2, plan 4.3/A4): persistent opt-in role identity. `role` is an
/// explicit identity distinct from shareable persona labels.
const ROLES_DDL: &str = r#"
CREATE TABLE role_bindings (
  role             TEXT PRIMARY KEY,
  agent_id         TEXT NOT NULL,
  session_id       TEXT NOT NULL,
  harness          TEXT,
  claim_generation INTEGER NOT NULL,
  lease_until      TEXT NOT NULL,
  claimed_at       TEXT NOT NULL
);
CREATE INDEX idx_role_bindings_agent ON role_bindings(agent_id);
CREATE TABLE role_state (
  role               TEXT PRIMARY KEY,
  subscriptions_json TEXT NOT NULL DEFAULT '[]',
  cursor_blob        BLOB,
  updated_at         TEXT NOT NULL
);
"#;

/// v4 (N1 group wiring): durable group checkpoint state.
/// `last_settled_json` was added compatibly within v4 (nullable
/// column, added on open when missing): rows written before it
/// existed carry NULL, which means "no persisted settled identity"
/// and keeps the pre-existing replay behaviour.
const GROUPS_DDL: &str = r#"
CREATE TABLE group_state (
  name             TEXT PRIMARY KEY,
  scope_json       TEXT NOT NULL,
  checkpoint_blob  BLOB,
  next_generation  INTEGER NOT NULL DEFAULT 0,
  last_settled_json TEXT,
  updated_at       TEXT NOT NULL
);
"#;

/// One durable `group_state` row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupCheckpointRow {
    pub name: String,
    pub scope_json: String,
    pub checkpoint_blob: Option<Vec<u8>>,
    pub next_generation: u64,
    pub last_settled_json: Option<String>,
    pub updated_at: DateTime<Utc>,
}

/// What a registering agent says about itself. Every label is
/// self-described provenance, stored verbatim.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RegisterAgent {
    pub session_id: String,
    pub harness: Option<String>,
    pub model: Option<String>,
    pub harness_session: Option<String>,
    pub cwd: Option<String>,
    pub persona: Option<String>,
    pub parent_agent_id: Option<String>,
    /// N2 opt-in explicit role identity (distinct from shareable `persona`).
    pub role: Option<String>,
    /// Owner force-reassign: take a live role from its current holder.
    pub force_role: bool,
    /// The bus subscriptions this registration itself names. `None`
    /// means the caller supplied none, so whatever the proposed scope
    /// holds is carried state.
    pub subscriptions: Option<Vec<String>>,
}

/// One `role_bindings` row (N2/A4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleBinding {
    pub role: String,
    pub agent_id: String,
    pub session_id: String,
    pub harness: Option<String>,
    pub claim_generation: u64,
    pub lease_until: DateTime<Utc>,
    pub claimed_at: DateTime<Utc>,
}
impl RoleBinding {
    pub fn is_live(&self, now: DateTime<Utc>) -> bool {
        self.lease_until > now
    }
}

/// Durable role-owned subscription/checkpoint state (N2/A4): survives holder death.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleState {
    pub role: String,
    pub subscriptions: Vec<String>,
    pub cursor_blob: Option<Vec<u8>>,
    pub updated_at: DateTime<Utc>,
}

/// One `agents` row — the roster projection's unit (R3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentRow {
    pub agent_id: String,
    pub session_id: String,
    pub harness: Option<String>,
    pub model: Option<String>,
    pub harness_session: Option<String>,
    pub cwd: Option<String>,
    pub persona: Option<String>,
    pub parent_agent_id: Option<String>,
    pub registered_at: DateTime<Utc>,
    pub last_heartbeat_at: DateTime<Utc>,
    pub ended_at: Option<DateTime<Utc>>,
}

impl AgentRow {
    /// The frozen presence derivation: present = not ended AND the
    /// last heartbeat is younger than `ttl` at `now`.
    pub fn is_present(&self, now: DateTime<Utc>, ttl: Duration) -> bool {
        self.ended_at.is_none()
            && now.signed_duration_since(self.last_heartbeat_at) < to_chrono(ttl)
    }
}

/// One persisted attachment: the daemon's `Attachment` shape
/// (`spec` + `window`), stored in `attachments_json`. The window
/// triple-state is load-bearing: `None` = manifest default,
/// `Some(None)` = unbounded, `Some(Some(days))` = that many days.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachmentState {
    pub spec: NameSpec,
    pub window: Option<Option<u32>>,
}

/// One `session_state` row. `cursor_blob` is opaque (semantics owned
/// by the delivery layer) and stored verbatim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionState {
    pub session_id: String,
    pub attachments: Vec<AttachmentState>,
    pub write_target: Option<BrainName>,
    pub subscriptions: Vec<String>,
    pub cursor_blob: Option<Vec<u8>>,
    pub updated_at: DateTime<Utc>,
}

/// Everything durable about one session. Either half may exist alone:
/// a registered agent with no state yet, or legacy state with no agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoredSession {
    pub session_id: String,
    pub agent: Option<AgentRow>,
    pub state: Option<SessionState>,
    /// Persisted fencing witness: the (role, claim_generation) this
    /// session last committed under, kept even after the binding
    /// expires or is taken over, so a rebuilt session still fences.
    pub role: Option<String>,
    pub role_generation: Option<u64>,
}

/// What one register (or register-and-commit) transaction actually
/// committed: the resumed-or-assigned agent_id and the EFFECTIVE
/// `last_heartbeat_at` — the SQL maximum of the prior heartbeat,
/// the prior `ended_at`, and the caller's timestamp. A caller that
/// publishes activity from its own clock instead (a rolled-back
/// wall clock, say) can expire the session in memory earlier than
/// the durable row does, so caches must publish this value verbatim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Registration {
    pub agent_id: String,
    pub last_heartbeat_at: DateTime<Utc>,
    pub role_binding: Option<RoleBinding>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresenceEvent {
    pub agent_id: String,
    pub at: DateTime<Utc>,
    /// One of `register` | `heartbeat` | `end` (closed by CHECK).
    pub kind: String,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct PruneReport {
    pub presence_events_deleted: usize,
    pub agents_deleted: usize,
    pub session_states_deleted: usize,
    pub receipts_deleted: usize,
    pub role_bindings_deleted: usize,
    pub role_states_deleted: usize,
}

/// One receipt's lifecycle state (closed by the table CHECK).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReceiptStatus {
    Claimed,
    Completed,
}

impl ReceiptStatus {
    fn as_str(&self) -> &'static str {
        match self {
            ReceiptStatus::Claimed => "claimed",
            ReceiptStatus::Completed => "completed",
        }
    }

    fn parse(s: &str) -> Result<Self> {
        match s {
            "claimed" => Ok(ReceiptStatus::Claimed),
            "completed" => Ok(ReceiptStatus::Completed),
            other => Err(StoreError::InvalidDocument(format!(
                "registry receipts status {other:?}"
            ))),
        }
    }
}

/// One `receipts` row: the durable outcome of one
/// (session_id, request_id) verb call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Receipt {
    pub session_id: String,
    pub request_id: String,
    pub verb: String,
    pub payload_hash: Vec<u8>,
    pub status: ReceiptStatus,
    pub result_json: Option<String>,
    pub is_error: Option<bool>,
    pub created_at: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
}

/// What one `receipt_claim` found: a `Fresh` claim (the caller
/// dispatches), a `Completed` replay (the caller streams the stored
/// result, never re-dispatches), an `InFlight` earlier claim under
/// the same payload (the outcome is indeterminate — never
/// re-dispatch), or a `Mismatch` (the key was already used for a
/// different verb or payload hash — refuse loudly).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReceiptClaim {
    Fresh,
    Completed(Receipt),
    InFlight(Receipt),
    Mismatch(Receipt),
}

pub struct Registry {
    conn: Mutex<Connection>,
}

fn fmt_ts(at: DateTime<Utc>) -> String {
    at.to_rfc3339()
}

fn parse_ts(s: &str) -> Result<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(s)
        .map(|t| t.with_timezone(&Utc))
        .map_err(|e| StoreError::InvalidDocument(format!("registry timestamp {s:?}: {e}")))
}

fn to_chrono(d: Duration) -> chrono::Duration {
    chrono::Duration::from_std(d).unwrap_or(chrono::Duration::MAX)
}

fn check_session_id(session_id: &str) -> Result<()> {
    if session_id.is_empty() {
        return Err(StoreError::InvalidId(session_id.to_string()));
    }
    Ok(())
}

#[cfg(test)]
thread_local! {
    /// One-shot test seam: fires between the version read and the
    /// app/schema reads in `registry_markers`, so a test can force a
    /// creator to commit mid-check. Thread-local so parallel tests
    /// never consume each other's hook.
    static BETWEEN_MARKERS_HOOK: std::cell::RefCell<Option<Box<dyn FnMut()>>> =
        std::cell::RefCell::new(None);
    /// One-shot test seam: fires just before the first WAL attempt.
    static BEFORE_WAL_HOOK: std::cell::RefCell<Option<Box<dyn FnMut()>>> =
        std::cell::RefCell::new(None);
}

#[cfg(test)]
fn run_between_markers_hook() {
    BETWEEN_MARKERS_HOOK.with(|h| {
        if let Some(mut f) = h.borrow_mut().take() {
            f();
        }
    });
}

#[cfg(test)]
fn run_before_wal_hook() {
    BEFORE_WAL_HOOK.with(|h| {
        if let Some(mut f) = h.borrow_mut().take() {
            f();
        }
    });
}

/// `(user_version, application_id, schema_is_empty)` — read-only, so
/// safe to call on a file we may end up refusing.
fn registry_markers(conn: &Connection) -> Result<(i32, i32, bool)> {
    let version: i32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    #[cfg(test)]
    run_between_markers_hook();
    let app: i32 = conn.query_row("PRAGMA application_id", [], |r| r.get(0))?;
    let objects: i64 = conn.query_row("SELECT COUNT(*) FROM sqlite_master", [], |r| r.get(0))?;
    Ok((version, app, objects == 0))
}

/// The initial markers come from ONE deferred snapshot: separate
/// autocommit reads can straddle a concurrent creator's commit and
/// combine (version from before, app/schema from after) into a tuple
/// that looks foreign. The snapshot is rolled back before returning —
/// holding SHARED into the `BEGIN IMMEDIATE` recheck / WAL switch
/// below would block the creator's commit and trip SQLite's
/// lock-upgrade deadlock avoidance.
fn registry_markers_snapshot(conn: &mut Connection) -> Result<(i32, i32, bool)> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Deferred)?;
    let markers = registry_markers(&tx)?;
    tx.rollback()?;
    Ok(markers)
}

/// Within-v4 compat: add `group_state.last_settled_json` when a
/// v4 file predates it. No version bump — NULL means "no persisted
/// settled identity" and preserves the old replay behaviour.
fn group_settled_column_missing(conn: &Connection) -> Result<bool> {
    // Plain autocommit read: never takes a write lock, so a racing
    // opener's RESERVED lock cannot stall this check.
    let has_table: bool = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='group_state'",
        [],
        |r| r.get::<_, i64>(0),
    )? > 0;
    if !has_table {
        return Ok(false);
    }
    let mut stmt = conn.prepare("PRAGMA table_info(group_state)")?;
    let cols: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(!cols.iter().any(|c| c == "last_settled_json"))
}

/// Within-v4 compat: add session_state role witness columns when a
/// v4 file predates them. No version bump; NULL = no witness.
fn session_role_columns_missing(conn: &Connection) -> Result<bool> {
    // Plain autocommit read: never takes a write lock (mirrors the
    // group_state settled-column compat check).
    let has_table: bool = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='session_state'",
        [],
        |r| r.get::<_, i64>(0),
    )? > 0;
    if !has_table {
        return Ok(false);
    }
    let mut stmt = conn.prepare("PRAGMA table_info(session_state)")?;
    let cols: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(!cols.iter().any(|c| c == "role") || !cols.iter().any(|c| c == "role_generation"))
}

fn ensure_session_role_columns(conn: &mut Connection) -> Result<()> {
    if !session_role_columns_missing(conn)? {
        return Ok(());
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    // Re-check inside the write lock: a concurrent opener may have
    // added the columns first (duplicate-column errors otherwise).
    let mut stmt = tx.prepare("PRAGMA table_info(session_state)")?;
    let cols: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    drop(stmt);
    if !cols.iter().any(|c| c == "role") {
        tx.execute("ALTER TABLE session_state ADD COLUMN role TEXT", [])?;
    }
    if !cols.iter().any(|c| c == "role_generation") {
        tx.execute(
            "ALTER TABLE session_state ADD COLUMN role_generation INTEGER",
            [],
        )?;
    }
    tx.commit()?;
    Ok(())
}

fn ensure_group_settled_column(conn: &mut Connection) -> Result<()> {
    if !group_settled_column_missing(conn)? {
        return Ok(());
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    // Re-check inside the write lock: a concurrent opener may have
    // added the column first.
    let missing = {
        let mut stmt = tx.prepare("PRAGMA table_info(group_state)")?;
        let cols: Vec<String> = stmt
            .query_map([], |r| r.get::<_, String>(1))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        !cols.iter().any(|c| c == "last_settled_json")
    };
    if missing {
        tx.execute(
            "ALTER TABLE group_state ADD COLUMN last_settled_json TEXT",
            [],
        )?;
    }
    tx.commit()?;
    Ok(())
}

/// Create-or-open gate mirroring schema.rs: version and ownership are
/// read BEFORE any pragma that touches the file, so a foreign file at
/// the registry path is refused untouched (header, schema, journal
/// mode preserved). A version-0 file is adoptable only when it is
/// unmarked-or-ours AND its schema is empty — an ordinary SQLite
/// database has user_version 0 too. Unlike the derived catalog, this
/// store is authoritative — a foreign or outdated file is never replaced.
fn ensure_registry(conn: &mut Connection, path: &str) -> Result<()> {
    // Connection-local only (never persisted): lets a concurrent
    // first-open wait out the creator's initialization below.
    conn.pragma_update(None, "busy_timeout", 5_000)?;
    let (found, app, schema_empty) = registry_markers_snapshot(conn)?;
    if found == REGISTRY_SCHEMA_VERSION && app == REGISTRY_APP_ID {
        ensure_group_settled_column(conn)?;
        return apply_pragmas(conn);
    }
    if found > REGISTRY_SCHEMA_VERSION {
        return Err(StoreError::SchemaTooNew {
            path: path.to_string(),
            found,
            supported: REGISTRY_SCHEMA_VERSION,
        });
    }
    if found == 3 {
        if app != REGISTRY_APP_ID {
            return Err(StoreError::NotAPartition(path.to_string()));
        }
        return migrate_registry_v3(conn, path);
    }
    if found == 2 {
        if app != REGISTRY_APP_ID {
            return Err(StoreError::NotAPartition(path.to_string()));
        }
        return migrate_registry_v2(conn, path);
    }
    if found == 1 {
        if app != REGISTRY_APP_ID {
            return Err(StoreError::NotAPartition(path.to_string()));
        }
        return migrate_registry_v1(conn, path);
    }
    if found != 0 {
        if app != REGISTRY_APP_ID {
            return Err(StoreError::NotAPartition(path.to_string()));
        }
        return Err(StoreError::SchemaBehind {
            path: path.to_string(),
            found,
            supported: REGISTRY_SCHEMA_VERSION,
        });
    }
    // Version 0: only an unmarked-or-ours, schema-empty file is a
    // fresh registry. Refuse before WAL or any DDL touches it.
    if (app != 0 && app != REGISTRY_APP_ID) || !schema_empty {
        return Err(StoreError::NotAPartition(path.to_string()));
    }
    // Serialize the initialization decision: re-check under
    // BEGIN IMMEDIATE so two concurrent first-opens cannot both run
    // the DDL — the loser sees the winner's committed registry.
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let (found, app, schema_empty) = registry_markers(&tx)?;
    if found == REGISTRY_SCHEMA_VERSION && app == REGISTRY_APP_ID {
        tx.rollback()?;
        ensure_group_settled_column(conn)?;
        return apply_pragmas(conn);
    }
    if found == 3 && app == REGISTRY_APP_ID {
        tx.execute_batch(&format!(
            "{GROUPS_DDL}\nPRAGMA user_version = {REGISTRY_SCHEMA_VERSION};"
        ))?;
        tx.commit()?;
        return apply_pragmas(conn);
    }
    if found == 2 && app == REGISTRY_APP_ID {
        tx.execute_batch(&format!(
            "{ROLES_DDL}{GROUPS_DDL}\nPRAGMA user_version = {REGISTRY_SCHEMA_VERSION};"
        ))?;
        tx.commit()?;
        return apply_pragmas(conn);
    }
    if found == 1 && app == REGISTRY_APP_ID {
        tx.execute_batch(&format!(
            "{RECEIPTS_DDL}{ROLES_DDL}{GROUPS_DDL}\nPRAGMA user_version = {REGISTRY_SCHEMA_VERSION};"
        ))?;
        tx.commit()?;
        return apply_pragmas(conn);
    }
    if found != 0 || (app != 0 && app != REGISTRY_APP_ID) || !schema_empty {
        return Err(StoreError::NotAPartition(path.to_string()));
    }
    tx.execute_batch(&format!(
        "{REGISTRY_DDL}{RECEIPTS_DDL}{ROLES_DDL}{GROUPS_DDL}\nPRAGMA application_id = {REGISTRY_APP_ID};\nPRAGMA user_version = {REGISTRY_SCHEMA_VERSION};"
    ))?;
    tx.commit()?;
    apply_pragmas(conn)
}

/// v1 → v2 in place (item 28): add the receipts table and bump
/// `user_version`, under `BEGIN IMMEDIATE` with the markers
/// re-checked inside, so two concurrent openers cannot both run
/// the DDL — the loser sees the winner's committed v2 registry.
fn migrate_registry_v1(conn: &mut Connection, path: &str) -> Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let (found, app, _) = registry_markers(&tx)?;
    if found == REGISTRY_SCHEMA_VERSION && app == REGISTRY_APP_ID {
        tx.rollback()?;
        ensure_group_settled_column(conn)?;
        return apply_pragmas(conn);
    }
    if found != 1 || app != REGISTRY_APP_ID {
        return Err(StoreError::NotAPartition(path.to_string()));
    }
    tx.execute_batch(&format!(
        "{RECEIPTS_DDL}{ROLES_DDL}{GROUPS_DDL}\nPRAGMA user_version = {REGISTRY_SCHEMA_VERSION};"
    ))?;
    tx.commit()?;
    apply_pragmas(conn)
}

fn migrate_registry_v3(conn: &mut Connection, path: &str) -> Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let (found, app, _) = registry_markers(&tx)?;
    if found == REGISTRY_SCHEMA_VERSION && app == REGISTRY_APP_ID {
        tx.rollback()?;
        ensure_group_settled_column(conn)?;
        return apply_pragmas(conn);
    }
    if found != 3 || app != REGISTRY_APP_ID {
        return Err(StoreError::NotAPartition(path.to_string()));
    }
    tx.execute_batch(&format!(
        "{GROUPS_DDL}\nPRAGMA user_version = {REGISTRY_SCHEMA_VERSION};"
    ))?;
    tx.commit()?;
    apply_pragmas(conn)
}

fn migrate_registry_v2(conn: &mut Connection, path: &str) -> Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let (found, app, _) = registry_markers(&tx)?;
    if found == REGISTRY_SCHEMA_VERSION && app == REGISTRY_APP_ID {
        tx.rollback()?;
        ensure_group_settled_column(conn)?;
        return apply_pragmas(conn);
    }
    if found != 2 || app != REGISTRY_APP_ID {
        return Err(StoreError::NotAPartition(path.to_string()));
    }
    tx.execute_batch(&format!(
        "{ROLES_DDL}{GROUPS_DDL}\nPRAGMA user_version = {REGISTRY_SCHEMA_VERSION};"
    ))?;
    tx.commit()?;
    apply_pragmas(conn)
}

/// Switch to WAL with a bounded SQLITE_BUSY retry. The creator
/// commits its schema before this runs, and another opener that saw
/// the still-empty file can hold RESERVED (`BEGIN IMMEDIATE` recheck)
/// in that gap; the journal-mode switch upgrades its read transaction
/// to a write one, and that upgrade returns SQLITE_BUSY immediately
/// (busy_timeout is not consulted — deadlock avoidance). The failed
/// pragma has released its read lock, so retrying is safe; the bound
/// matches the connection busy_timeout.
fn enable_wal(conn: &Connection) -> Result<()> {
    #[cfg(test)]
    run_before_wal_hook();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match conn.pragma_update(None, "journal_mode", "WAL") {
            Ok(()) => return Ok(()),
            Err(rusqlite::Error::SqliteFailure(e, _))
                if e.code == rusqlite::ErrorCode::DatabaseBusy && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(e) => return Err(e.into()),
        }
    }
}

fn apply_pragmas(conn: &Connection) -> Result<()> {
    enable_wal(conn)?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    conn.pragma_update(None, "busy_timeout", 5_000)?;
    Ok(())
}

const AGENT_COLS: &str = "agent_id, session_id, harness, model, harness_session, cwd, persona, \
                          parent_agent_id, registered_at, last_heartbeat_at, ended_at";

fn row_to_agent(r: &rusqlite::Row<'_>) -> rusqlite::Result<AgentRow> {
    let bad = |e: StoreError| {
        rusqlite::Error::FromSqlConversionFailure(8, rusqlite::types::Type::Text, Box::new(e))
    };
    let ended: Option<String> = r.get(10)?;
    Ok(AgentRow {
        agent_id: r.get(0)?,
        session_id: r.get(1)?,
        harness: r.get(2)?,
        model: r.get(3)?,
        harness_session: r.get(4)?,
        cwd: r.get(5)?,
        persona: r.get(6)?,
        parent_agent_id: r.get(7)?,
        registered_at: parse_ts(&r.get::<_, String>(8)?).map_err(bad)?,
        last_heartbeat_at: parse_ts(&r.get::<_, String>(9)?).map_err(bad)?,
        ended_at: ended.map(|s| parse_ts(&s)).transpose().map_err(bad)?,
    })
}

fn agent_by_session(conn: &Connection, session_id: &str) -> Result<Option<AgentRow>> {
    Ok(conn
        .query_row(
            &format!("SELECT {AGENT_COLS} FROM agents WHERE session_id = ?1"),
            params![session_id],
            row_to_agent,
        )
        .optional()?)
}

fn state_by_session(conn: &Connection, session_id: &str) -> Result<Option<SessionState>> {
    let row = conn
        .query_row(
            "SELECT attachments_json, write_target, subscriptions_json, cursor_blob, updated_at \
             FROM session_state WHERE session_id = ?1",
            params![session_id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<Vec<u8>>>(3)?,
                    r.get::<_, String>(4)?,
                ))
            },
        )
        .optional()?;
    let Some((attachments_json, write_target, subs_json, cursor_blob, updated_at)) = row else {
        return Ok(None);
    };
    Ok(Some(SessionState {
        session_id: session_id.to_string(),
        attachments: decode_attachments(&attachments_json)?,
        write_target: write_target.map(|s| BrainName::parse(&s)).transpose()?,
        subscriptions: serde_json::from_str(&subs_json).map_err(|e| {
            StoreError::InvalidDocument(format!("registry subscriptions_json: {e}"))
        })?,
        cursor_blob,
        updated_at: parse_ts(&updated_at)?,
    }))
}

/// Register-or-resume on an open transaction: first sight assigns a
/// fresh agent_id; a re-register returns the SAME agent_id, refreshes
/// labels and heartbeat, and clears `ended_at`. Appends the `register`
/// presence event in the caller's transaction.
fn register_on(conn: &Connection, input: &RegisterAgent, at: &str) -> Result<Registration> {
    register_on_with_lease(conn, input, at, ROLE_DEFAULT_LEASE)
}

fn register_on_with_lease(
    conn: &Connection,
    input: &RegisterAgent,
    at: &str,
    lease: Duration,
) -> Result<Registration> {
    let candidate = ulid::Ulid::new().to_string();
    let (agent_id, heartbeat) = conn.query_row(
        "INSERT INTO agents (agent_id, session_id, harness, model, harness_session, cwd, \
                             persona, parent_agent_id, registered_at, last_heartbeat_at, ended_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9, NULL) \
         ON CONFLICT(session_id) DO UPDATE SET \
           harness = excluded.harness, model = excluded.model, \
           harness_session = excluded.harness_session, cwd = excluded.cwd, \
           persona = excluded.persona, parent_agent_id = excluded.parent_agent_id, \
           last_heartbeat_at = MAX(last_heartbeat_at, \
                                   COALESCE(ended_at, last_heartbeat_at), \
                                   excluded.last_heartbeat_at), \
           ended_at = NULL \
         RETURNING agent_id, last_heartbeat_at",
        params![
            candidate,
            input.session_id,
            input.harness,
            input.model,
            input.harness_session,
            input.cwd,
            input.persona,
            input.parent_agent_id,
            at,
        ],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
    )?;
    conn.execute(
        "INSERT INTO presence_events (agent_id, at, kind) VALUES (?1, ?2, 'register')",
        params![agent_id, at],
    )?;
    // N2: opt-in role claim in the same transaction (rolls back with registration on conflict).
    let role_binding = match &input.role {
        Some(role) => Some(claim_role_on(
            conn,
            role,
            &agent_id,
            &input.session_id,
            input.harness.as_deref(),
            parse_ts(at)?,
            lease,
            input.force_role,
        )?),
        _ => None,
    };
    Ok(Registration {
        agent_id,
        last_heartbeat_at: parse_ts(&heartbeat)?,
        role_binding,
    })
}

const ROLE_COLS: &str =
    "role, agent_id, session_id, harness, claim_generation, lease_until, claimed_at";
fn row_to_role(r: &rusqlite::Row<'_>) -> rusqlite::Result<RoleBinding> {
    let bad = |e: StoreError| {
        rusqlite::Error::FromSqlConversionFailure(5, rusqlite::types::Type::Text, Box::new(e))
    };
    let raw_gen: i64 = r.get(4)?;
    let claim_generation = u64::try_from(raw_gen).map_err(|_| {
        rusqlite::Error::FromSqlConversionFailure(
            4,
            rusqlite::types::Type::Integer,
            Box::new(StoreError::InvalidDocument(format!(
                "negative role claim_generation {raw_gen}"
            ))),
        )
    })?;
    Ok(RoleBinding {
        role: r.get(0)?,
        agent_id: r.get(1)?,
        session_id: r.get(2)?,
        harness: r.get(3)?,
        claim_generation,
        lease_until: parse_ts(&r.get::<_, String>(5)?).map_err(bad)?,
        claimed_at: parse_ts(&r.get::<_, String>(6)?).map_err(bad)?,
    })
}
fn role_by_name(conn: &Connection, role: &str) -> Result<Option<RoleBinding>> {
    Ok(conn
        .query_row(
            &format!("SELECT {ROLE_COLS} FROM role_bindings WHERE role=?1"),
            params![role],
            row_to_role,
        )
        .optional()?)
}
fn check_role(role: &str) -> Result<()> {
    if role.is_empty() {
        return Err(StoreError::InvalidDocument("role is empty".into()));
    }
    Ok(())
}
/// Atomic single-row claim/reassign (A4). Same holder renews without generation bump;
/// free/expired/forced takeover increments generation monotonically.
#[allow(clippy::too_many_arguments)]
fn claim_role_on(
    conn: &Connection,
    role: &str,
    agent_id: &str,
    session_id: &str,
    harness: Option<&str>,
    now: DateTime<Utc>,
    lease: Duration,
    force: bool,
) -> Result<RoleBinding> {
    check_role(role)?;
    // One live role per agent: claiming a new role releases any
    // other live binding this agent holds (no orphaned locks).
    conn.execute(
        "UPDATE role_bindings SET lease_until=?1 WHERE agent_id=?2 AND role!=?3 AND lease_until>?1",
        params![fmt_ts(now), agent_id, role],
    )?;
    let lease_until = now + to_chrono(lease);
    match role_by_name(conn, role)? {
        None => {
            conn.execute("INSERT INTO role_bindings (role,agent_id,session_id,harness,claim_generation,lease_until,claimed_at) VALUES (?1,?2,?3,?4,1,?5,?6)",
                params![role, agent_id, session_id, harness, fmt_ts(lease_until), fmt_ts(now)])?;
        }
        Some(b) if b.agent_id == agent_id && b.session_id == session_id && b.is_live(now) => {
            let until = b.lease_until.max(lease_until);
            conn.execute(
                "UPDATE role_bindings SET lease_until=?1, harness=?2 WHERE role=?3",
                params![fmt_ts(until), harness, role],
            )?;
        }
        Some(b) if !b.is_live(now) || force => {
            let next_gen = b
                .claim_generation
                .checked_add(1)
                .and_then(|g| i64::try_from(g).ok())
                .ok_or_else(|| {
                    StoreError::InvalidDocument("role claim_generation overflow".into())
                })?;
            conn.execute("UPDATE role_bindings SET agent_id=?1, session_id=?2, harness=?3, claim_generation=?4, lease_until=?5, claimed_at=?6 WHERE role=?7",
                params![agent_id, session_id, harness, next_gen, fmt_ts(lease_until), fmt_ts(now), role])?;
        }
        Some(b) => {
            return Err(StoreError::RoleHeld {
                role: role.into(),
                holder_agent_id: b.agent_id,
                holder_session_id: b.session_id,
                claim_generation: b.claim_generation,
            });
        }
    }
    role_by_name(conn, role)?
        .ok_or_else(|| StoreError::InvalidDocument("role binding vanished".into()))
}
fn check_role_on(
    conn: &Connection,
    role: &str,
    agent_id: &str,
    generation: u64,
    now: DateTime<Utc>,
) -> Result<RoleBinding> {
    let b = role_by_name(conn, role)?;
    // An ended agent holds no live role, however fresh the lease looks.
    let ended: Option<Option<String>> = conn
        .query_row(
            "SELECT ended_at FROM agents WHERE agent_id=?1",
            params![agent_id],
            |r| r.get(0),
        )
        .optional()?;
    if matches!(ended, Some(Some(_))) {
        return Err(StoreError::RoleFenced {
            role: role.into(),
            expected: b.as_ref().map(|x| x.claim_generation),
            holder: b.as_ref().map(|x| x.agent_id.clone()),
            found: Some(generation),
        });
    }
    match &b {
        Some(b) if b.agent_id == agent_id && b.claim_generation == generation && b.is_live(now) => {
            Ok(b.clone())
        }
        _ => Err(StoreError::RoleFenced {
            role: role.into(),
            expected: b.as_ref().map(|x| x.claim_generation),
            holder: b.as_ref().map(|x| x.agent_id.clone()),
            found: Some(generation),
        }),
    }
}

fn role_state_on(conn: &Connection, role: &str) -> Result<Option<RoleState>> {
    let row = conn
        .query_row(
            "SELECT subscriptions_json,cursor_blob,updated_at FROM role_state WHERE role=?1",
            params![role],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<Vec<u8>>>(1)?,
                    r.get::<_, String>(2)?,
                ))
            },
        )
        .optional()?;
    match row {
        None => Ok(None),
        Some((subs, blob, at)) => Ok(Some(RoleState {
            role: role.into(),
            subscriptions: serde_json::from_str(&subs)
                .map_err(|e| StoreError::InvalidDocument(format!("role subscriptions: {e}")))?,
            cursor_blob: blob,
            updated_at: parse_ts(&at)?,
        })),
    }
}

fn upsert_role_state_on(conn: &Connection, state: &RoleState) -> Result<()> {
    let subs = serde_json::to_string(&state.subscriptions)
        .map_err(|e| StoreError::InvalidDocument(format!("role subscriptions: {e}")))?;
    conn.execute("INSERT INTO role_state (role,subscriptions_json,cursor_blob,updated_at) VALUES (?1,?2,?3,?4) ON CONFLICT(role) DO UPDATE SET subscriptions_json=excluded.subscriptions_json, cursor_blob=excluded.cursor_blob, updated_at=MAX(updated_at,excluded.updated_at)",
        params![state.role, subs, state.cursor_blob, fmt_ts(state.updated_at)])?;
    Ok(())
}

fn upsert_state_on(conn: &Connection, state: &SessionState) -> Result<()> {
    check_session_id(&state.session_id)?;
    let attachments_json = encode_attachments(&state.attachments)?;
    let subscriptions_json = serde_json::to_string(&state.subscriptions)
        .map_err(|e| StoreError::InvalidDocument(format!("registry subscriptions_json: {e}")))?;
    conn.execute(
        "INSERT INTO session_state (session_id, attachments_json, write_target, \
                                     subscriptions_json, cursor_blob, updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
         ON CONFLICT(session_id) DO UPDATE SET \
           attachments_json = excluded.attachments_json, \
           write_target = excluded.write_target, \
           subscriptions_json = excluded.subscriptions_json, \
           cursor_blob = excluded.cursor_blob, \
           updated_at = MAX(updated_at, excluded.updated_at)",
        params![
            state.session_id,
            attachments_json,
            state.write_target.as_ref().map(|n| n.as_str()),
            subscriptions_json,
            state.cursor_blob,
            fmt_ts(state.updated_at),
        ],
    )?;
    Ok(())
}

const RECEIPT_COLS: &str = "session_id, request_id, verb, payload_hash, status, result_json, \
                            is_error, created_at, completed_at";

fn row_to_receipt(r: &rusqlite::Row<'_>) -> rusqlite::Result<Receipt> {
    let bad = |e: StoreError| {
        rusqlite::Error::FromSqlConversionFailure(4, rusqlite::types::Type::Text, Box::new(e))
    };
    let status: String = r.get(4)?;
    let is_error: Option<i64> = r.get(6)?;
    let completed: Option<String> = r.get(8)?;
    Ok(Receipt {
        session_id: r.get(0)?,
        request_id: r.get(1)?,
        verb: r.get(2)?,
        payload_hash: r.get(3)?,
        status: ReceiptStatus::parse(&status).map_err(bad)?,
        result_json: r.get(5)?,
        is_error: is_error.map(|v| v != 0),
        created_at: parse_ts(&r.get::<_, String>(7)?).map_err(bad)?,
        completed_at: completed.map(|s| parse_ts(&s)).transpose().map_err(bad)?,
    })
}

fn receipt_by_key(
    conn: &Connection,
    session_id: &str,
    request_id: &str,
) -> Result<Option<Receipt>> {
    Ok(conn
        .query_row(
            &format!(
                "SELECT {RECEIPT_COLS} FROM receipts WHERE session_id = ?1 AND request_id = ?2"
            ),
            params![session_id, request_id],
            row_to_receipt,
        )
        .optional()?)
}

fn check_request_id(request_id: &str) -> Result<()> {
    if request_id.is_empty() {
        return Err(StoreError::InvalidId(request_id.to_string()));
    }
    Ok(())
}

fn restored(conn: &Connection, session_id: &str) -> Result<Option<RestoredSession>> {
    let agent = agent_by_session(conn, session_id)?;
    let state = state_by_session(conn, session_id)?;
    if agent.is_none() && state.is_none() {
        return Ok(None);
    }
    let witness: Option<(Option<String>, Option<i64>)> = conn
        .query_row(
            "SELECT role, role_generation FROM session_state WHERE session_id=?1",
            params![session_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let (role, role_generation) = match witness {
        Some((r, Some(v))) => (
            r,
            Some(u64::try_from(v).map_err(|_| {
                StoreError::InvalidDocument(format!("negative session role_generation {v}"))
            })?),
        ),
        Some((r, None)) => (r, None),
        None => (None, None),
    };
    Ok(Some(RestoredSession {
        session_id: session_id.to_string(),
        agent,
        state,
        role,
        role_generation,
    }))
}

impl Registry {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut conn = Connection::open(path)?;
        ensure_registry(&mut conn, &path.display().to_string())?;
        ensure_session_role_columns(&mut conn)?;
        Ok(Registry {
            conn: Mutex::new(conn),
        })
    }

    /// Register (or idempotently resume) the agent for `input.session_id`:
    /// first sight assigns a fresh agent_id; a re-register returns the
    /// SAME agent_id, refreshes the labels and heartbeat, and clears
    /// `ended_at`. Appends a `register` presence event either way.
    pub fn register(&self, input: &RegisterAgent, at: DateTime<Utc>) -> Result<String> {
        check_session_id(&input.session_id)?;
        let at = fmt_ts(at);
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let registration = register_on(&tx, input, &at)?;
        tx.commit()?;
        Ok(registration.agent_id)
    }

    /// Atomic labelled-attach commit: registration (or re-registration,
    /// clearing `ended_at`) and the proposed session scope land in ONE
    /// transaction. Committing registration first and the scope second
    /// left a fresh heartbeat over the OLD scope when the scope write
    /// failed, reviving an expired session's write target on restart
    /// (activity is the max of heartbeat and state write). Returns
    /// what the transaction committed ([`Registration`]): the
    /// resumed-or-assigned agent_id AND the effective heartbeat
    /// (prior `ended_at` included), so the caller's cache publishes
    /// exactly the activity SQLite holds. Registration writes only
    /// this registry: zero knowledge records, no partition opened.
    pub fn register_and_commit_session(
        &self,
        state: &SessionState,
        input: &RegisterAgent,
    ) -> Result<Registration> {
        let (registration, ()) =
            self.register_and_commit_session_with(input, |_| Ok((state.clone(), ())))?;
        Ok(registration)
    }

    /// [`Self::register_and_commit_session`] with the proposed scope
    /// built from the durable pre-registration row read INSIDE the
    /// same `Immediate` transaction: `build` receives the
    /// [`RestoredSession`] as committed before this registration
    /// (or `None`), and returns the scope to commit plus a
    /// caller-owned value to publish on success. Reading the ended
    /// state here — under the registry connection lock, in the
    /// transaction that clears it — is what closes the race where
    /// `end` commits between a caller's seed selection and this
    /// commit: an `end` that lands first is seen by `build` (which
    /// can then rebuild the scope); one that waits on the lock ends
    /// the resumed agent afterwards, in commit order. A `build`
    /// error, a session-id mismatch, or an aborted scope write
    /// rolls the registration back with it.
    pub fn register_and_commit_session_with<T>(
        &self,
        input: &RegisterAgent,
        build: impl FnOnce(Option<&RestoredSession>) -> Result<(SessionState, T)>,
    ) -> Result<(Registration, T)> {
        check_session_id(&input.session_id)?;
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let prior = restored(&tx, &input.session_id)?;
        let (state, built) = build(prior.as_ref())?;
        check_session_id(&state.session_id)?;
        if input.session_id != state.session_id {
            return Err(StoreError::InvalidDocument(format!(
                "registry register+commit session mismatch: agent {:?} vs state {:?}",
                input.session_id, state.session_id
            )));
        }
        let at = fmt_ts(state.updated_at);
        let registration = register_on(&tx, input, &at)?;
        upsert_state_on(&tx, &state)?;
        tx.commit()?;
        Ok((registration, built))
    }

    /// Single-transaction registration + role claim + role_state
    /// merge + session_state mirror (A4): existing role_state is
    /// authoritative — its cursor always wins, and its subscriptions
    /// replace the proposed set unless an already-known session names
    /// its own (`input.subscriptions`), which then replaces the
    /// role's. A carried set or a fresh session's launch defaults
    /// therefore never roll the role back. A role with no state yet
    /// takes the proposed set; after a switch from another role, only
    /// the named subscriptions. Omitting `role` releases the agent's
    /// live bindings in the same transaction.
    /// Returns the final committed session_state for the caller to
    /// mirror into memory.
    pub fn register_and_commit_session_with_role_state<T>(
        &self,
        input: &RegisterAgent,
        lease: Duration,
        build: impl FnOnce(Option<&RestoredSession>) -> Result<(SessionState, T)>,
    ) -> Result<(Registration, T, SessionState)> {
        check_session_id(&input.session_id)?;
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let prior = restored(&tx, &input.session_id)?;
        let (mut state, built) = build(prior.as_ref())?;
        check_session_id(&state.session_id)?;
        if input.session_id != state.session_id {
            return Err(StoreError::InvalidDocument(format!(
                "registry register+commit session mismatch: agent {:?} vs state {:?}",
                input.session_id, state.session_id
            )));
        }
        let at = fmt_ts(state.updated_at);
        let registration = register_on_with_lease(&tx, input, &at, lease)?;
        if let Some(b) = &registration.role_binding {
            let prior_state_exists = prior.as_ref().is_some_and(|p| p.state.is_some());
            let switched = prior
                .as_ref()
                .and_then(|p| p.role.as_deref())
                .is_some_and(|r| r != b.role);
            match role_state_on(&tx, &b.role)? {
                Some(rs) => {
                    state.cursor_blob = rs.cursor_blob.clone();
                    // Replace only when an already-known session names
                    // its subscriptions (already prechecked). A fresh
                    // cross-parent session and a carried cached set
                    // inherit role_state, so shim defaults and stale
                    // holders cannot roll subscriptions back.
                    if !(prior_state_exists && input.subscriptions.is_some()) {
                        state.subscriptions = rs.subscriptions.clone();
                    }
                }
                None => {
                    // Brand-new role: a session switching from another
                    // role must not leak that role's set or cursor in.
                    if switched {
                        state.subscriptions = input.subscriptions.clone().unwrap_or_default();
                        state.cursor_blob = None;
                    }
                }
            }
            upsert_role_state_on(
                &tx,
                &RoleState {
                    role: b.role.clone(),
                    subscriptions: state.subscriptions.clone(),
                    cursor_blob: state.cursor_blob.clone(),
                    updated_at: state.updated_at,
                },
            )?;
        } else if input.role.is_none() {
            tx.execute(
                "UPDATE role_bindings SET lease_until=?1 WHERE agent_id=?2 AND lease_until>?1",
                params![at, registration.agent_id],
            )?;
        }
        upsert_state_on(&tx, &state)?;
        // Persist the fencing witness in the same transaction.
        match &registration.role_binding {
            Some(b) => {
                let gen_i64 = i64::try_from(b.claim_generation).map_err(|_| {
                    StoreError::InvalidDocument("role claim_generation overflow".into())
                })?;
                tx.execute(
                    "UPDATE session_state SET role=?1, role_generation=?2 WHERE session_id=?3",
                    params![b.role, gen_i64, state.session_id],
                )?;
            }
            None => {
                tx.execute(
                    "UPDATE session_state SET role=NULL, role_generation=NULL WHERE session_id=?1",
                    params![state.session_id],
                )?;
            }
        }
        let final_state = state.clone();
        tx.commit()?;
        Ok((registration, built, final_state))
    }

    /// Refresh `last_heartbeat_at` and append a `heartbeat` event.
    /// `Ok(false)` for an unknown or already-ended agent — never a
    /// fabricated row; re-register is the resume path. Activity
    /// timestamps are monotonic (an out-of-order write never moves
    /// retention/presence backwards); the event log keeps the
    /// caller-supplied timestamp verbatim.
    pub fn heartbeat(&self, agent_id: &str, at: DateTime<Utc>) -> Result<bool> {
        let at = fmt_ts(at);
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        // An ended agent does not heartbeat back to life; re-register
        // is the resume path. Unknown or ended -> Ok(false), no event.
        let changed = tx.execute(
            "UPDATE agents SET last_heartbeat_at = MAX(last_heartbeat_at, ?1) \
             WHERE agent_id = ?2 AND ended_at IS NULL",
            params![at, agent_id],
        )?;
        if changed == 0 {
            return Ok(false);
        }
        tx.execute(
            "INSERT INTO presence_events (agent_id, at, kind) VALUES (?1, ?2, 'heartbeat')",
            params![agent_id, at],
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// Mark the agent ended and append an `end` event. `Ok(false)`
    /// for an unknown or already-ended agent.
    pub fn end(&self, agent_id: &str, at: DateTime<Utc>) -> Result<bool> {
        let at = fmt_ts(at);
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = tx.execute(
            "UPDATE agents SET ended_at = ?1 WHERE agent_id = ?2 AND ended_at IS NULL",
            params![at, agent_id],
        )?;
        if changed == 0 {
            return Ok(false);
        }
        tx.execute(
            "INSERT INTO presence_events (agent_id, at, kind) VALUES (?1, ?2, 'end')",
            params![agent_id, at],
        )?;
        // N2: ending an agent frees its roles immediately (lease expiry at `at`).
        tx.execute(
            "UPDATE role_bindings SET lease_until=?1 WHERE agent_id=?2 AND lease_until>?1",
            params![at, agent_id],
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// Write-through upsert of one session's durable state (full-row
    /// replace). The SQL row commits before this returns.
    pub fn upsert_state(&self, state: &SessionState) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        upsert_state_on(&conn, state)
    }

    /// Batch upsert of session states in ONE transaction: every row
    /// commits or none does. The delete-brain sweep relies on this —
    /// a failure on any affected row must not leave earlier rows
    /// durably cleared while the delete itself is refused.
    pub fn upsert_states(&self, states: &[SessionState]) -> Result<()> {
        if states.is_empty() {
            return Ok(());
        }
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for state in states {
            upsert_state_on(&tx, state)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Atomic registered-session commit: the agent heartbeat, its
    /// presence event, and the session scope land in ONE transaction.
    /// Splitting them let a failed (or crashed) scope write leave a
    /// fresh heartbeat over the OLD scope, reviving an expired
    /// session's write target on restart (activity is the max of
    /// heartbeat and state write). An ended agent's session refuses
    /// with `SessionEnded` — an ordinary scope commit never
    /// resurrects it; re-register is the resume path. A legacy or
    /// unknown agent (`agent_id` absent or no matching row) commits
    /// the scope alone, exactly as the old heartbeat-then-upsert did
    /// when `heartbeat` returned `Ok(false)`.
    pub fn commit_session(&self, state: &SessionState, agent_id: Option<&str>) -> Result<()> {
        self.commit_session_inner(state, agent_id, None, ROLE_DEFAULT_LEASE)
    }

    /// Fenced single-transaction commit (A4): heartbeat renewal,
    /// session_state, and role_state land together; a superseded
    /// generation refuses with RoleFenced and writes nothing.
    pub fn commit_session_fenced(
        &self,
        state: &SessionState,
        agent_id: Option<&str>,
        role: Option<(&str, u64)>,
        lease: Duration,
    ) -> Result<()> {
        self.commit_session_inner(state, agent_id, role, lease)
    }

    fn commit_session_inner(
        &self,
        state: &SessionState,
        agent_id: Option<&str>,
        role: Option<(&str, u64)>,
        lease: Duration,
    ) -> Result<()> {
        check_session_id(&state.session_id)?;
        let at = fmt_ts(state.updated_at);
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(agent) = agent_by_session(&tx, &state.session_id)? {
            if agent.ended_at.is_some() {
                return Err(StoreError::SessionEnded(state.session_id.clone()));
            }
            if let Some((r, gen)) = role {
                check_role_on(&tx, r, &agent.agent_id, gen, state.updated_at)?;
                if let Some(aid) = agent_id.filter(|aid| *aid != agent.agent_id) {
                    check_role_on(&tx, r, aid, gen, state.updated_at)?;
                }
            }
            if agent_id == Some(agent.agent_id.as_str()) {
                tx.execute(
                    "UPDATE agents SET last_heartbeat_at = MAX(last_heartbeat_at, ?1) \
                     WHERE agent_id = ?2 AND ended_at IS NULL",
                    params![at, agent.agent_id],
                )?;
                tx.execute(
                    "INSERT INTO presence_events (agent_id, at, kind) VALUES (?1, ?2, 'heartbeat')",
                    params![agent.agent_id, at],
                )?;
                let role_until = fmt_ts(parse_ts(&at)? + to_chrono(lease));
                match role {
                    Some((r, _)) => {
                        tx.execute(
                            "UPDATE role_bindings SET lease_until=MAX(lease_until, ?1) WHERE role=?2",
                            params![role_until, r],
                        )?;
                    }
                    None => {
                        tx.execute(
                            "UPDATE role_bindings SET lease_until=MAX(lease_until, ?1) WHERE agent_id=?2 AND lease_until>?3",
                            params![role_until, agent.agent_id, at],
                        )?;
                    }
                }
            }
        } else if let Some((r, gen)) = role {
            // No agents row (legacy/test sessions): still fence on the binding itself.
            check_role_on(&tx, r, agent_id.unwrap_or(""), gen, state.updated_at)?;
        }
        upsert_state_on(&tx, state)?;
        if let (Some((r, gen)), Some(_)) = (role, agent_id) {
            let gen_i64 = i64::try_from(gen).map_err(|_| {
                StoreError::InvalidDocument("role claim_generation overflow".into())
            })?;
            tx.execute(
                "UPDATE session_state SET role=?1, role_generation=?2 WHERE session_id=?3",
                params![r, gen_i64, state.session_id],
            )?;
            upsert_role_state_on(
                &tx,
                &RoleState {
                    role: r.to_string(),
                    subscriptions: state.subscriptions.clone(),
                    cursor_blob: state.cursor_blob.clone(),
                    updated_at: state.updated_at,
                },
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// The durable truth for one session, or `None` when neither an
    /// agents row nor a session_state row exists — a never-seen
    /// session, never a fabricated default. TTL is NOT applied here:
    /// an expired-but-retained session returns `Some` with its stale
    /// heartbeat, which is exactly how callers tell expired from
    /// never-seen and rebuild loudly.
    pub fn restore(&self, session_id: &str) -> Result<Option<RestoredSession>> {
        // One deferred read transaction: the agent and state halves
        // come from a single committed snapshot even when another
        // handle commits a prune between the two SELECTs.
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Deferred)?;
        restored(&tx, session_id)
    }

    /// Every restorable session (the daemon's rehydration seam, R2),
    /// ordered by session_id. Same no-TTL rule as `restore`.
    pub fn restore_all(&self) -> Result<Vec<RestoredSession>> {
        // ID enumeration and every row read share one snapshot.
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Deferred)?;
        let ids: Vec<String> = {
            let mut stmt = tx.prepare(
                "SELECT session_id FROM (\
                   SELECT session_id FROM agents \
                   UNION SELECT session_id FROM session_state) ORDER BY session_id",
            )?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            rows.collect::<std::result::Result<Vec<_>, _>>()?
        };
        ids.iter()
            .filter_map(|id| restored(&tx, id).transpose())
            .collect()
    }

    /// Every agents row (the roster projection's input, R3), ordered
    /// by registration.
    pub fn roster_rows(&self) -> Result<Vec<AgentRow>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT {AGENT_COLS} FROM agents ORDER BY registered_at, agent_id"
        ))?;
        let rows = stmt.query_map([], row_to_agent)?;
        rows.map(|r| Ok(r?)).collect()
    }

    pub fn presence_events(&self, agent_id: &str) -> Result<Vec<PresenceEvent>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt =
            conn.prepare("SELECT at, kind FROM presence_events WHERE agent_id = ?1 ORDER BY id")?;
        let rows = stmt.query_map(params![agent_id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        rows.map(|r| {
            let (at, kind) = r?;
            Ok(PresenceEvent {
                agent_id: agent_id.to_string(),
                at: parse_ts(&at)?,
                kind,
            })
        })
        .collect()
    }

    /// Claim the receipt for `(session_id, request_id)` BEFORE
    /// dispatch (item 28): the insert commits in its own transaction,
    /// so a crash after the effect but before completion leaves a
    /// claimed row — the indeterminate signal — never a silently
    /// repeatable request. An existing row is classified without
    /// touching it: same verb + payload hash replays (`Completed`)
    /// or is still in flight (`InFlight`); a different verb or hash
    /// is a `Mismatch` the caller refuses before dispatch.
    pub fn receipt_claim(
        &self,
        session_id: &str,
        request_id: &str,
        verb: &str,
        payload_hash: &[u8],
        at: DateTime<Utc>,
    ) -> Result<ReceiptClaim> {
        check_session_id(session_id)?;
        check_request_id(request_id)?;
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let inserted = tx.execute(
            "INSERT OR IGNORE INTO receipts \
               (session_id, request_id, verb, payload_hash, status, created_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                session_id,
                request_id,
                verb,
                payload_hash,
                ReceiptStatus::Claimed.as_str(),
                fmt_ts(at),
            ],
        )?;
        if inserted == 1 {
            tx.commit()?;
            return Ok(ReceiptClaim::Fresh);
        }
        let existing = receipt_by_key(&tx, session_id, request_id)?.ok_or_else(|| {
            StoreError::InvalidDocument(format!(
                "receipt {session_id:?}/{request_id:?} vanished inside its claim transaction"
            ))
        })?;
        tx.commit()?;
        if existing.verb != verb || existing.payload_hash != payload_hash {
            return Ok(ReceiptClaim::Mismatch(existing));
        }
        Ok(match existing.status {
            ReceiptStatus::Completed => ReceiptClaim::Completed(existing),
            ReceiptStatus::Claimed => ReceiptClaim::InFlight(existing),
        })
    }

    /// Complete a claimed receipt with the exact result bytes; the
    /// commit lands BEFORE the caller streams any of them. `Ok(false)`
    /// when no claimed row exists (unknown key, or already
    /// completed) — a completed result is never overwritten.
    pub fn receipt_complete(
        &self,
        session_id: &str,
        request_id: &str,
        result_json: &str,
        is_error: bool,
        at: DateTime<Utc>,
    ) -> Result<bool> {
        check_session_id(session_id)?;
        check_request_id(request_id)?;
        let conn = self.conn.lock().unwrap();
        let changed = conn.execute(
            "UPDATE receipts SET status = ?1, result_json = ?2, is_error = ?3, \
                                 completed_at = ?4 \
             WHERE session_id = ?5 AND request_id = ?6 AND status = ?7",
            params![
                ReceiptStatus::Completed.as_str(),
                result_json,
                is_error as i64,
                fmt_ts(at),
                session_id,
                request_id,
                ReceiptStatus::Claimed.as_str(),
            ],
        )?;
        Ok(changed == 1)
    }

    /// Drop an unfinished claim so the same key can be dispatched
    /// again, for an effect that wrote nothing and was refused for a
    /// passing reason. `Ok(false)` when no claimed row exists: a
    /// completed result is never removed.
    pub fn receipt_release(&self, session_id: &str, request_id: &str) -> Result<bool> {
        check_session_id(session_id)?;
        check_request_id(request_id)?;
        let conn = self.conn.lock().unwrap();
        let changed = conn.execute(
            "DELETE FROM receipts WHERE session_id = ?1 AND request_id = ?2 AND status = ?3",
            params![session_id, request_id, ReceiptStatus::Claimed.as_str()],
        )?;
        Ok(changed == 1)
    }

    /// The stored receipt for one key, or `None`.
    pub fn receipt_get(&self, session_id: &str, request_id: &str) -> Result<Option<Receipt>> {
        let conn = self.conn.lock().unwrap();
        receipt_by_key(&conn, session_id, request_id)
    }

    /// Delete receipts whose last activity (completion, else claim)
    /// is older than the 90-day tombstone retention at `now`.
    /// Returns the count deleted. The ordinary [`Self::prune`]
    /// applies the same cutoff to receipts in its transaction.
    pub fn receipt_prune(&self, now: DateTime<Utc>) -> Result<usize> {
        let Some(cutoff) = now
            .checked_sub_signed(to_chrono(TOMBSTONE_RETENTION))
            .map(fmt_ts)
        else {
            return Ok(0);
        };
        let conn = self.conn.lock().unwrap();
        Ok(conn.execute(
            "DELETE FROM receipts WHERE COALESCE(completed_at, created_at) < ?1",
            params![cutoff],
        )?)
    }

    // ── N2 role identity (A4) ──────────────────────────────────────
    #[allow(clippy::too_many_arguments)]
    pub fn claim_role(
        &self,
        role: &str,
        agent_id: &str,
        session_id: &str,
        harness: Option<&str>,
        now: DateTime<Utc>,
        lease: Duration,
        force: bool,
    ) -> Result<RoleBinding> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let b = claim_role_on(&tx, role, agent_id, session_id, harness, now, lease, force)?;
        tx.commit()?;
        Ok(b)
    }
    /// Heartbeat renewal checked against claim generation (A4): fenced holder refuses loudly.
    pub fn renew_role(
        &self,
        role: &str,
        agent_id: &str,
        generation: u64,
        now: DateTime<Utc>,
        lease: Duration,
    ) -> Result<RoleBinding> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let b = check_role_on(&tx, role, agent_id, generation, now)?;
        let until = b.lease_until.max(now + to_chrono(lease));
        tx.execute(
            "UPDATE role_bindings SET lease_until=?1 WHERE role=?2",
            params![fmt_ts(until), role],
        )?;
        // Also refresh agent heartbeat so presence follows role holder.
        let changed = tx.execute("UPDATE agents SET last_heartbeat_at=MAX(last_heartbeat_at,?1) WHERE agent_id=?2 AND ended_at IS NULL", params![fmt_ts(now), agent_id])?;
        let agent_exists: bool = tx
            .query_row(
                "SELECT COUNT(*) FROM agents WHERE agent_id=?1",
                params![agent_id],
                |r| r.get::<_, i64>(0),
            )
            .map(|n| n > 0)?;
        if agent_exists && changed == 0 {
            return Err(StoreError::RoleFenced {
                role: role.into(),
                expected: Some(generation),
                holder: Some(agent_id.into()),
                found: Some(generation),
            });
        }
        if changed > 0 {
            tx.execute(
                "INSERT INTO presence_events (agent_id, at, kind) VALUES (?1, ?2, 'heartbeat')",
                params![agent_id, fmt_ts(now)],
            )?;
        }
        let out = role_by_name(&tx, role)?
            .ok_or_else(|| StoreError::InvalidDocument("role binding vanished".into()))?;
        tx.commit()?;
        Ok(out)
    }
    /// Generation check for WakeRouter routing (N3 seam) and settlement (group ack): fenced refuses.
    pub fn check_role_generation(
        &self,
        role: &str,
        agent_id: &str,
        generation: u64,
        now: DateTime<Utc>,
    ) -> Result<RoleBinding> {
        let conn = self.conn.lock().unwrap();
        check_role_on(&conn, role, agent_id, generation, now)
    }
    pub fn release_role(
        &self,
        role: &str,
        agent_id: &str,
        generation: u64,
        now: DateTime<Utc>,
    ) -> Result<bool> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if role_by_name(&tx, role)?.is_none() {
            return Ok(false);
        }
        check_role_on(&tx, role, agent_id, generation, now)?;
        tx.execute(
            "UPDATE role_bindings SET lease_until=?1 WHERE role=?2",
            params![fmt_ts(now), role],
        )?;
        tx.commit()?;
        Ok(true)
    }
    pub fn role_binding(&self, role: &str) -> Result<Option<RoleBinding>> {
        let conn = self.conn.lock().unwrap();
        role_by_name(&conn, role)
    }
    pub fn role_bindings(&self) -> Result<Vec<RoleBinding>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT {ROLE_COLS} FROM role_bindings ORDER BY role"
        ))?;
        let rows = stmt.query_map([], row_to_role)?;
        rows.map(|r| Ok(r?)).collect()
    }
    pub fn role_for_agent(&self, agent_id: &str) -> Result<Option<RoleBinding>> {
        let conn = self.conn.lock().unwrap();
        Ok(conn
            .query_row(
                &format!("SELECT {ROLE_COLS} FROM role_bindings WHERE agent_id=?1 ORDER BY role"),
                params![agent_id],
                row_to_role,
            )
            .optional()?)
    }
    /// Live-only role for an agent at `now`: an expired row never
    /// shadows a live one (restart rehydration, rebuild seeds).
    pub fn role_for_agent_live(
        &self,
        agent_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<RoleBinding>> {
        let conn = self.conn.lock().unwrap();
        Ok(conn
            .query_row(
                &format!(
                    "SELECT {ROLE_COLS} FROM role_bindings WHERE agent_id=?1 AND lease_until>?2 ORDER BY role"
                ),
                params![agent_id, fmt_ts(now)],
                row_to_role,
            )
            .optional()?)
    }
    pub fn upsert_role_state(
        &self,
        state: &RoleState,
        agent_id: &str,
        generation: u64,
        now: DateTime<Utc>,
    ) -> Result<()> {
        check_role(&state.role)?;
        let subs = serde_json::to_string(&state.subscriptions)
            .map_err(|e| StoreError::InvalidDocument(format!("role subscriptions: {e}")))?;
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        check_role_on(&tx, &state.role, agent_id, generation, now)?;
        tx.execute("INSERT INTO role_state (role,subscriptions_json,cursor_blob,updated_at) VALUES (?1,?2,?3,?4) ON CONFLICT(role) DO UPDATE SET subscriptions_json=excluded.subscriptions_json, cursor_blob=excluded.cursor_blob, updated_at=MAX(updated_at,excluded.updated_at)",
            params![state.role, subs, state.cursor_blob, fmt_ts(state.updated_at)])?;
        tx.commit()?;
        Ok(())
    }
    /// Replace one session's stored cursor blob, compare-and-swap on
    /// `expected`, without recording session activity: the repair of a
    /// position its source log no longer reaches, which must neither
    /// revive an expired session nor extend its retention.
    pub fn rewrite_session_cursor(
        &self,
        session_id: &str,
        expected: &[u8],
        blob: &[u8],
    ) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        Ok(conn.execute(
            "UPDATE session_state SET cursor_blob = ?3 \
             WHERE session_id = ?1 AND cursor_blob = ?2",
            params![session_id, expected, blob],
        )? > 0)
    }

    /// [`Self::rewrite_session_cursor`] for a role's inherited state.
    pub fn rewrite_role_cursor(&self, role: &str, expected: &[u8], blob: &[u8]) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        Ok(conn.execute(
            "UPDATE role_state SET cursor_blob = ?3 WHERE role = ?1 AND cursor_blob = ?2",
            params![role, expected, blob],
        )? > 0)
    }

    pub fn role_state(&self, role: &str) -> Result<Option<RoleState>> {
        let conn = self.conn.lock().unwrap();
        let row = conn
            .query_row(
                "SELECT subscriptions_json,cursor_blob,updated_at FROM role_state WHERE role=?1",
                params![role],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<Vec<u8>>>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()?;
        match row {
            None => Ok(None),
            Some((subs, blob, at)) => Ok(Some(RoleState {
                role: role.into(),
                subscriptions: serde_json::from_str(&subs)
                    .map_err(|e| StoreError::InvalidDocument(format!("role subscriptions: {e}")))?,
                cursor_blob: blob,
                updated_at: parse_ts(&at)?,
            })),
        }
    }

    pub fn group_state(&self, name: &str) -> Result<Option<GroupCheckpointRow>> {
        let conn = self.conn.lock().unwrap();
        let row = conn.query_row("SELECT scope_json,checkpoint_blob,next_generation,last_settled_json,updated_at FROM group_state WHERE name=?1", params![name], |r| Ok((r.get::<_,String>(0)?, r.get::<_,Option<Vec<u8>>>(1)?, r.get::<_,i64>(2)?, r.get::<_,Option<String>>(3)?, r.get::<_,String>(4)?))).optional()?;
        match row {
            None => Ok(None),
            Some((s, b, g, ls, at)) => Ok(Some(GroupCheckpointRow {
                name: name.into(),
                scope_json: s,
                checkpoint_blob: b,
                next_generation: u64::try_from(g).map_err(|_| {
                    StoreError::InvalidDocument(format!(
                        "negative group next_generation {g} for {name:?}"
                    ))
                })?,
                last_settled_json: ls,
                updated_at: parse_ts(&at)?,
            })),
        }
    }
    pub fn list_group_states(&self) -> Result<Vec<GroupCheckpointRow>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT name,scope_json,checkpoint_blob,next_generation,last_settled_json,updated_at FROM group_state ORDER BY name")?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<Vec<u8>>>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, String>(5)?,
                ))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let mut out = Vec::new();
        for (n, s, b, g, ls, at) in rows {
            out.push(GroupCheckpointRow {
                next_generation: u64::try_from(g).map_err(|_| {
                    StoreError::InvalidDocument(format!(
                        "negative group next_generation {g} for {n:?}"
                    ))
                })?,
                name: n,
                scope_json: s,
                checkpoint_blob: b,
                last_settled_json: ls,
                updated_at: parse_ts(&at)?,
            });
        }
        Ok(out)
    }
    /// CAS publish: succeeds only when stored blob equals `expected` (None = row absent or blob NULL).
    #[allow(clippy::too_many_arguments)]
    pub fn publish_group_checkpoint(
        &self,
        name: &str,
        scope_json: &str,
        expected: Option<&[u8]>,
        new_blob: &[u8],
        next_generation: u64,
        last_settled_json: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<bool> {
        let next_gen_i64 = i64::try_from(next_generation).map_err(|_| {
            StoreError::InvalidDocument(format!(
                "group next_generation overflow for {name:?}: {next_generation}"
            ))
        })?;
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let cur: Option<Option<Vec<u8>>> = tx
            .query_row(
                "SELECT checkpoint_blob FROM group_state WHERE name=?1",
                params![name],
                |r| r.get::<_, Option<Vec<u8>>>(0),
            )
            .optional()?;
        let matches = match (&cur, expected) {
            (None, None) => true,
            (Some(b), e) => b.as_deref() == e,
            _ => false,
        };
        if !matches {
            return Ok(false);
        }
        // Scope is immutable once created (A2): the DO UPDATE keeps
        // the stored scope_json, advancing only checkpoint/generation/
        // last_settled in this same transaction.
        tx.execute("INSERT INTO group_state (name,scope_json,checkpoint_blob,next_generation,last_settled_json,updated_at) VALUES (?1,?2,?3,?4,?5,?6) ON CONFLICT(name) DO UPDATE SET checkpoint_blob=excluded.checkpoint_blob, next_generation=excluded.next_generation, last_settled_json=excluded.last_settled_json, updated_at=excluded.updated_at", params![name,scope_json,new_blob,next_gen_i64,last_settled_json,fmt_ts(now)])?;
        tx.commit()?;
        Ok(true)
    }

    /// Presence events older than `now - presence_ttl` are deleted;
    /// agents and session_state rows only once their last activity is
    /// older than `now - max(presence_ttl, TOMBSTONE_RETENTION)`, so
    /// an expired session's mapping and cursor survive presence pruning.
    pub fn prune(&self, now: DateTime<Utc>, presence_ttl: Duration) -> Result<PruneReport> {
        // Checked: a TTL whose cutoff falls below the representable
        // range (e.g. Duration::MAX) means nothing is old enough to
        // delete — skip that deletion instead of panicking.
        let presence_cutoff = now.checked_sub_signed(to_chrono(presence_ttl)).map(fmt_ts);
        let retention = presence_ttl.max(TOMBSTONE_RETENTION);
        let tombstone_cutoff = now.checked_sub_signed(to_chrono(retention)).map(fmt_ts);
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let presence_events_deleted = match &presence_cutoff {
            Some(cutoff) => {
                tx.execute("DELETE FROM presence_events WHERE at < ?1", params![cutoff])?
            }
            None => 0,
        };
        // A session counts as active at the LATEST of its heartbeat,
        // its end, and its last state write: an out-of-order (clock-
        // skewed) timestamp can never shorten retention, and neither
        // half is deleted out from under a still-retained other half.
        let (agents_deleted, session_states_deleted) = match &tombstone_cutoff {
            Some(cutoff) => {
                let agents_deleted = tx.execute(
                    "DELETE FROM agents \
                     WHERE MAX(last_heartbeat_at, COALESCE(ended_at, last_heartbeat_at)) < ?1 \
                       AND session_id NOT IN (SELECT session_id FROM session_state WHERE updated_at >= ?1)",
                    params![cutoff],
                )?;
                let session_states_deleted = tx.execute(
                    "DELETE FROM session_state \
                     WHERE updated_at < ?1 \
                       AND session_id NOT IN (SELECT session_id FROM agents)",
                    params![cutoff],
                )?;
                (agents_deleted, session_states_deleted)
            }
            None => (0, 0),
        };
        // Receipts ride the same tombstone retention (item 28).
        let receipts_deleted = match &tombstone_cutoff {
            Some(cutoff) => tx.execute(
                "DELETE FROM receipts WHERE COALESCE(completed_at, created_at) < ?1",
                params![cutoff],
            )?,
            None => 0,
        };
        let (role_bindings_deleted, role_states_deleted) = match &tombstone_cutoff {
            Some(cutoff) => (
                tx.execute("DELETE FROM role_bindings WHERE lease_until < ?1", params![cutoff])?,
                tx.execute("DELETE FROM role_state WHERE updated_at < ?1 AND role NOT IN (SELECT role FROM role_bindings)", params![cutoff])?,
            ),
            None => (0, 0),
        };
        tx.commit()?;
        Ok(PruneReport {
            presence_events_deleted,
            agents_deleted,
            session_states_deleted,
            receipts_deleted,
            role_bindings_deleted,
            role_states_deleted,
        })
    }
}

// ── attachments_json encoding ────────────────────────────────────────
// serde_json cannot distinguish Option<Option<u32>>'s None from
// Some(None) (both encode as null), so the window is stored as an
// explicit tagged shape: field absent/null = manifest default,
// "unbounded" = Some(None), {"days": n} = Some(Some(n)).

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum WindowJson {
    Unbounded,
    Days(u32),
}

#[derive(Serialize, Deserialize)]
struct AttachmentJson {
    /// The spec as written by a caller: exact name, or `name/` prefix.
    spec: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    window: Option<WindowJson>,
}

fn encode_attachments(attachments: &[AttachmentState]) -> Result<String> {
    let json: Vec<AttachmentJson> = attachments
        .iter()
        .map(|a| AttachmentJson {
            spec: a.spec.to_string(),
            window: match a.window {
                None => None,
                Some(None) => Some(WindowJson::Unbounded),
                Some(Some(days)) => Some(WindowJson::Days(days)),
            },
        })
        .collect();
    serde_json::to_string(&json)
        .map_err(|e| StoreError::InvalidDocument(format!("registry attachments_json: {e}")))
}

fn decode_attachments(json: &str) -> Result<Vec<AttachmentState>> {
    let parsed: Vec<AttachmentJson> = serde_json::from_str(json)
        .map_err(|e| StoreError::InvalidDocument(format!("registry attachments_json: {e}")))?;
    parsed
        .into_iter()
        .map(|a| {
            Ok(AttachmentState {
                spec: NameSpec::parse(&a.spec)?,
                window: match a.window {
                    None => None,
                    Some(WindowJson::Unbounded) => Some(None),
                    Some(WindowJson::Days(days)) => Some(Some(days)),
                },
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use std::sync::{Arc, Barrier};

    fn t(hour: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 27, hour, 0, 0).unwrap()
    }

    fn open_at(dir: &Path) -> Registry {
        Registry::open(&dir.join("registry.sqlite")).unwrap()
    }

    fn labels(session_id: &str) -> RegisterAgent {
        RegisterAgent {
            session_id: session_id.into(),
            harness: Some("muse".into()),
            model: Some("model-x".into()),
            harness_session: Some(format!("hs-{session_id}")),
            cwd: Some("/home/user/code/proj".into()),
            persona: Some("personas:01EXAMPLE".into()),
            parent_agent_id: None,
            role: None,
            force_role: false,
            subscriptions: None,
        }
    }
    fn labels_with_role(session_id: &str, role: &str) -> RegisterAgent {
        let mut l = labels(session_id);
        l.role = Some(role.into());
        l
    }

    /// A registration that names its own subscriptions.
    fn naming(mut input: RegisterAgent, subscriptions: &[&str]) -> RegisterAgent {
        input.subscriptions = Some(subscriptions.iter().map(|s| s.to_string()).collect());
        input
    }

    fn blank_state(session_id: &str, at: DateTime<Utc>) -> SessionState {
        SessionState {
            session_id: session_id.into(),
            attachments: vec![AttachmentState {
                spec: NameSpec::parse("toolbox").unwrap(),
                window: None,
            }],
            write_target: Some(BrainName::parse("toolbox").unwrap()),
            subscriptions: vec![],
            cursor_blob: None,
            updated_at: at,
        }
    }

    /// Fault injection: session_state writes for one session abort
    /// until the triggers are dropped.
    fn fail_state_for(home: &Path, session: &str, on: bool) {
        let conn = rusqlite::Connection::open(home.join("registry.sqlite")).unwrap();
        if on {
            conn.execute_batch(&format!(
                "CREATE TRIGGER rf_ins BEFORE INSERT ON session_state \
                 WHEN NEW.session_id = '{session}' \
                 BEGIN SELECT RAISE(ABORT, 'injected'); END; \
                 CREATE TRIGGER rf_upd BEFORE UPDATE ON session_state \
                 WHEN NEW.session_id = '{session}' \
                 BEGIN SELECT RAISE(ABORT, 'injected'); END;"
            ))
            .unwrap();
        } else {
            conn.execute_batch("DROP TRIGGER IF EXISTS rf_ins; DROP TRIGGER IF EXISTS rf_upd;")
                .unwrap();
        }
    }

    // (1) commit_session is one transaction: an aborted scope write
    // rolls back the heartbeat and its presence event too.
    #[test]
    fn registry_commit_session_heartbeat_and_scope_are_atomic() {
        let home = tempfile::tempdir().unwrap();
        let reg = open_at(home.path());
        let agent = reg.register(&labels("sess-a"), t(0)).unwrap();
        let events_before = reg.presence_events(&agent).unwrap().len();
        fail_state_for(home.path(), "sess-a", true);
        let err = reg.commit_session(&blank_state("sess-a", t(5)), Some(&agent));
        assert!(err.is_err(), "aborted scope must refuse: {err:?}");
        fail_state_for(home.path(), "sess-a", false);
        let row = &reg.roster_rows().unwrap()[0];
        assert_eq!(row.last_heartbeat_at, t(0), "heartbeat must roll back");
        assert_eq!(
            reg.presence_events(&agent).unwrap().len(),
            events_before,
            "presence event must roll back"
        );
        assert!(reg.restore("sess-a").unwrap().unwrap().state.is_none());
        // Unfailed, both halves land together.
        reg.commit_session(&blank_state("sess-a", t(5)), Some(&agent))
            .unwrap();
        assert_eq!(reg.roster_rows().unwrap()[0].last_heartbeat_at, t(5));
        assert!(reg.restore("sess-a").unwrap().unwrap().state.is_some());
    }

    // Turn-4 (1, store half) register_and_commit_session is one
    // transaction: an aborted scope write rolls back the registration
    // (heartbeat, ended-clear, presence event) with it; unfailed, an
    // ended agent resumes under the SAME agent_id with its new scope.
    #[test]
    fn registry_register_and_commit_session_is_atomic() {
        let home = tempfile::tempdir().unwrap();
        let reg = open_at(home.path());
        let agent = reg.register(&labels("sess-a"), t(0)).unwrap();
        reg.end(&agent, t(1)).unwrap();
        let events_before = reg.presence_events(&agent).unwrap().len();
        fail_state_for(home.path(), "sess-a", true);
        let err = reg.register_and_commit_session(&blank_state("sess-a", t(5)), &labels("sess-a"));
        assert!(err.is_err(), "aborted scope must refuse: {err:?}");
        fail_state_for(home.path(), "sess-a", false);
        let row = &reg.roster_rows().unwrap()[0];
        assert_eq!(row.last_heartbeat_at, t(0), "heartbeat must roll back");
        assert_eq!(row.ended_at, Some(t(1)), "ended_at clear must roll back");
        assert_eq!(reg.presence_events(&agent).unwrap().len(), events_before);
        assert!(reg.restore("sess-a").unwrap().unwrap().state.is_none());
        let resumed = reg
            .register_and_commit_session(&blank_state("sess-a", t(5)), &labels("sess-a"))
            .unwrap();
        assert_eq!(
            resumed.agent_id, agent,
            "re-register resumes the same agent_id"
        );
        assert_eq!(resumed.last_heartbeat_at, t(5));
        let row = &reg.roster_rows().unwrap()[0];
        assert_eq!(row.last_heartbeat_at, t(5));
        assert_eq!(row.ended_at, None);
        assert!(reg.restore("sess-a").unwrap().unwrap().state.is_some());
    }

    // Turn-5 (store half): the `with` build closure sees the durable
    // pre-registration row INSIDE the transaction (ended_at still
    // set, prior cursor/state intact), and the returned Registration
    // carries the effective heartbeat — a resume at 09:00 after an
    // end at 10:00 commits 10:00, not 09:00.
    #[test]
    fn registry_register_and_commit_with_sees_ended_and_returns_effective_heartbeat() {
        let home = tempfile::tempdir().unwrap();
        let reg = open_at(home.path());
        let agent = reg.register(&labels("sess-a"), t(8)).unwrap();
        let mut prior_state = blank_state("sess-a", t(8));
        prior_state.cursor_blob = Some(vec![7, 7]);
        prior_state.subscriptions = vec!["bus/".into()];
        reg.upsert_state(&prior_state).unwrap();
        reg.end(&agent, t(10)).unwrap();
        let (registration, saw_ended) = reg
            .register_and_commit_session_with(&labels("sess-a"), |prior| {
                let prior = prior.expect("prior row inside tx");
                let ended = prior.agent.as_ref().and_then(|a| a.ended_at);
                assert_eq!(ended, Some(t(10)), "build sees the committed end");
                let mut state = blank_state("sess-a", t(9));
                state.attachments.clear();
                state.write_target = None;
                // Recovery state carries over from the durable row.
                let durable = prior.state.as_ref().expect("durable state");
                state.cursor_blob = durable.cursor_blob.clone();
                state.subscriptions = durable.subscriptions.clone();
                Ok((state, ended.is_some()))
            })
            .unwrap();
        assert!(saw_ended);
        assert_eq!(registration.agent_id, agent);
        assert_eq!(
            registration.last_heartbeat_at,
            t(10),
            "effective heartbeat includes the prior ended_at"
        );
        let row = &reg.roster_rows().unwrap()[0];
        assert_eq!(row.last_heartbeat_at, t(10));
        assert_eq!(row.ended_at, None);
        let state = reg.restore("sess-a").unwrap().unwrap().state.unwrap();
        assert!(state.attachments.is_empty() && state.write_target.is_none());
        assert_eq!(state.cursor_blob.as_deref(), Some(&[7u8, 7][..]));
        assert_eq!(state.subscriptions, ["bus/"]);
    }

    // (4, store half) commit_session refuses an ended agent's
    // session; no scope is written. A legacy session (no agent row)
    // still commits its scope alone.
    #[test]
    fn registry_commit_session_refuses_ended_legacy_commits() {
        let home = tempfile::tempdir().unwrap();
        let reg = open_at(home.path());
        let agent = reg.register(&labels("sess-dead"), t(0)).unwrap();
        reg.end(&agent, t(1)).unwrap();
        let err = reg.commit_session(&blank_state("sess-dead", t(2)), Some(&agent));
        assert!(matches!(err, Err(StoreError::SessionEnded(_))), "{err:?}");
        assert!(reg.restore("sess-dead").unwrap().unwrap().state.is_none());
        reg.register(&labels("sess-dead"), t(3)).unwrap();
        reg.commit_session(&blank_state("sess-dead", t(3)), Some(&agent))
            .unwrap();
        reg.commit_session(&blank_state("sess-legacy", t(3)), None)
            .unwrap();
        assert!(reg.restore("sess-legacy").unwrap().unwrap().state.is_some());
    }

    // (3, store half) upsert_states is all-or-nothing across rows.
    #[test]
    fn registry_upsert_states_is_all_or_nothing() {
        let home = tempfile::tempdir().unwrap();
        let reg = open_at(home.path());
        fail_state_for(home.path(), "sess-b", true);
        let err = reg.upsert_states(&[blank_state("sess-a", t(1)), blank_state("sess-b", t(1))]);
        assert!(err.is_err());
        fail_state_for(home.path(), "sess-b", false);
        assert!(
            reg.restore("sess-a").unwrap().is_none(),
            "earlier row must roll back with the failed one"
        );
        reg.upsert_states(&[blank_state("sess-a", t(1)), blank_state("sess-b", t(1))])
            .unwrap();
        assert!(reg.restore("sess-a").unwrap().is_some());
        assert!(reg.restore("sess-b").unwrap().is_some());
    }

    // (a) Same cwd + persona, distinct session_ids -> distinct agents,
    // both durable across drop + reopen.
    #[test]
    fn registry_same_cwd_distinct_sessions_restore_after_reopen() {
        let home = tempfile::tempdir().unwrap();
        let (a, b) = {
            let reg = open_at(home.path());
            let a = reg.register(&labels("sess-a"), t(0)).unwrap();
            let b = reg.register(&labels("sess-b"), t(0)).unwrap();
            assert_ne!(a, b, "same-cwd sessions must get distinct agent ids");
            (a, b)
        };
        let reg = open_at(home.path());
        let ra = reg.restore("sess-a").unwrap().expect("sess-a restores");
        let rb = reg.restore("sess-b").unwrap().expect("sess-b restores");
        assert_eq!(ra.agent.as_ref().unwrap().agent_id, a);
        assert_eq!(rb.agent.as_ref().unwrap().agent_id, b);
        assert_eq!(
            ra.agent.unwrap().cwd.as_deref(),
            Some("/home/user/code/proj")
        );
        let all = reg.restore_all().unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(reg.roster_rows().unwrap().len(), 2);
    }

    // (b) Re-registering the same session_id resumes the same agent
    // and refreshes its labels.
    #[test]
    fn registry_reregister_is_idempotent_resume() {
        let home = tempfile::tempdir().unwrap();
        let reg = open_at(home.path());
        let first = reg.register(&labels("sess-a"), t(0)).unwrap();
        reg.end(&first, t(1)).unwrap();
        let mut again = labels("sess-a");
        again.model = Some("model-y".into());
        again.parent_agent_id = Some("parent-1".into());
        let second = reg.register(&again, t(2)).unwrap();
        assert_eq!(first, second, "resume must not mint a second agent");
        let rows = reg.roster_rows().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].model.as_deref(), Some("model-y"));
        assert_eq!(rows[0].parent_agent_id.as_deref(), Some("parent-1"));
        assert_eq!(rows[0].registered_at, t(0), "first registration stands");
        assert_eq!(rows[0].last_heartbeat_at, t(2));
        assert_eq!(rows[0].ended_at, None, "resume clears the end mark");
    }

    // (c) session_state round-trips exactly, incl. the window
    // triple-state and prefix attachments.
    #[test]
    fn registry_session_state_round_trips() {
        let home = tempfile::tempdir().unwrap();
        let reg = open_at(home.path());
        reg.register(&labels("sess-a"), t(0)).unwrap();
        let state = SessionState {
            session_id: "sess-a".into(),
            attachments: vec![
                AttachmentState {
                    spec: NameSpec::parse("plan/").unwrap(),
                    window: Some(None),
                },
                AttachmentState {
                    spec: NameSpec::parse("plan/foo").unwrap(),
                    window: Some(Some(7)),
                },
                AttachmentState {
                    spec: NameSpec::parse("toolbox").unwrap(),
                    window: None,
                },
            ],
            write_target: Some(BrainName::parse("plan/foo").unwrap()),
            subscriptions: vec!["bus/".into(), "alerts".into()],
            cursor_blob: Some(vec![0u8, 1, 2, 250, 255]),
            updated_at: t(1),
        };
        reg.upsert_state(&state).unwrap();
        let got = reg.restore("sess-a").unwrap().unwrap().state.unwrap();
        assert_eq!(got, state);

        // Full-row replace: clearing the write target sticks (the R2
        // delete-brain case must not resurrect after restart).
        let cleared = SessionState {
            write_target: None,
            cursor_blob: None,
            updated_at: t(2),
            ..state.clone()
        };
        reg.upsert_state(&cleared).unwrap();
        drop(reg);
        let reg = open_at(home.path());
        let got = reg.restore("sess-a").unwrap().unwrap().state.unwrap();
        assert_eq!(got, cleared);
    }

    // (d) Unknown session is None, never a fabricated default row.
    #[test]
    fn registry_restore_unknown_is_none() {
        let home = tempfile::tempdir().unwrap();
        let reg = open_at(home.path());
        assert!(reg.restore("never-seen").unwrap().is_none());
        assert!(reg.roster_rows().unwrap().is_empty());
        assert!(reg.restore_all().unwrap().is_empty());
    }

    // (e) register/heartbeat/end append presence events in order and
    // move the agents row's timestamps.
    #[test]
    fn registry_presence_events_append_in_order() {
        let home = tempfile::tempdir().unwrap();
        let reg = open_at(home.path());
        let agent = reg.register(&labels("sess-a"), t(0)).unwrap();
        assert!(reg.heartbeat(&agent, t(1)).unwrap());
        assert!(reg.end(&agent, t(2)).unwrap());
        let events = reg.presence_events(&agent).unwrap();
        let kinds: Vec<_> = events.iter().map(|e| e.kind.as_str()).collect();
        assert_eq!(kinds, ["register", "heartbeat", "end"]);
        let row = &reg.roster_rows().unwrap()[0];
        assert_eq!(row.last_heartbeat_at, t(1));
        assert_eq!(row.ended_at, Some(t(2)));
        assert!(
            !row.is_present(t(2), Duration::from_secs(3600)),
            "ended is never present"
        );

        // Unknown agents: no fabricated rows, no events.
        assert!(!reg.heartbeat("nope", t(3)).unwrap());
        assert!(!reg.end("nope", t(3)).unwrap());
        assert!(reg.presence_events("nope").unwrap().is_empty());
        assert_eq!(reg.roster_rows().unwrap().len(), 1);
    }

    // (f) Registration touches nothing under brains/.
    #[test]
    fn registry_registration_creates_no_knowledge_files() {
        let home = tempfile::tempdir().unwrap();
        let reg = open_at(home.path());
        let agent = reg.register(&labels("sess-a"), t(0)).unwrap();
        reg.heartbeat(&agent, t(1)).unwrap();
        let brains = home.path().join("brains");
        assert!(
            !brains.exists() || std::fs::read_dir(&brains).unwrap().next().is_none(),
            "registration must create zero knowledge files"
        );
        assert!(home.path().join("registry.sqlite").is_file());
    }

    // Retention split: presence prunes at TTL; the session→agent
    // mapping and cursor state survive to the 90-day tombstone window,
    // keeping expired distinguishable from never-seen.
    #[test]
    fn registry_prune_presence_at_ttl_retains_tombstone_90d() {
        let home = tempfile::tempdir().unwrap();
        let reg = open_at(home.path());
        let agent = reg.register(&labels("sess-a"), t(0)).unwrap();
        reg.upsert_state(&SessionState {
            session_id: "sess-a".into(),
            attachments: vec![],
            write_target: None,
            subscriptions: vec![],
            cursor_blob: Some(vec![9, 9]),
            updated_at: t(0),
        })
        .unwrap();
        let ttl = Duration::from_secs(24 * 3600);
        let after_ttl = t(0) + chrono::Duration::days(2);
        let report = reg.prune(after_ttl, ttl).unwrap();
        assert_eq!(report.presence_events_deleted, 1);
        assert_eq!(report.agents_deleted, 0);
        assert_eq!(report.session_states_deleted, 0);
        let expired = reg
            .restore("sess-a")
            .unwrap()
            .expect("expired != never-seen");
        assert_eq!(expired.agent.unwrap().agent_id, agent);
        assert_eq!(expired.state.unwrap().cursor_blob, Some(vec![9, 9]));

        let past_window = t(0) + chrono::Duration::days(91);
        let report = reg.prune(past_window, ttl).unwrap();
        assert_eq!(report.agents_deleted, 1);
        assert_eq!(report.session_states_deleted, 1);
        assert!(
            reg.restore("sess-a").unwrap().is_none(),
            "beyond the window: resync signal"
        );
    }

    // ── T2b durable receipts (plan/braind-next item 28) ─────────────

    fn hash(seed: u8) -> Vec<u8> {
        vec![seed; 32]
    }

    #[test]
    fn receipt_claim_complete_get_round_trip() {
        let home = tempfile::tempdir().unwrap();
        let reg = open_at(home.path());
        let claim = reg
            .receipt_claim("sess-a", "req-1", "learn", &hash(1), t(0))
            .unwrap();
        assert_eq!(claim, ReceiptClaim::Fresh);
        let got = reg.receipt_get("sess-a", "req-1").unwrap().unwrap();
        assert_eq!(got.status, ReceiptStatus::Claimed);
        assert_eq!(got.verb, "learn");
        assert_eq!(got.payload_hash, hash(1));
        assert_eq!(got.result_json, None);
        assert_eq!(got.is_error, None);
        assert_eq!(got.completed_at, None);

        // The same claim again while in flight: never a second Fresh.
        let again = reg
            .receipt_claim("sess-a", "req-1", "learn", &hash(1), t(1))
            .unwrap();
        assert!(
            matches!(again, ReceiptClaim::InFlight(_)),
            "claimed + same hash is in-flight: {again:?}"
        );

        assert!(reg
            .receipt_complete("sess-a", "req-1", "{\"ref\":\"notes:01X\"}", false, t(2))
            .unwrap());
        let got = reg.receipt_get("sess-a", "req-1").unwrap().unwrap();
        assert_eq!(got.status, ReceiptStatus::Completed);
        assert_eq!(got.result_json.as_deref(), Some("{\"ref\":\"notes:01X\"}"));
        assert_eq!(got.is_error, Some(false));
        assert_eq!(got.completed_at, Some(t(2)));

        // A completed receipt replays; a second complete never overwrites.
        let replay = reg
            .receipt_claim("sess-a", "req-1", "learn", &hash(1), t(3))
            .unwrap();
        let ReceiptClaim::Completed(stored) = replay else {
            panic!("completed + same hash must replay: {replay:?}");
        };
        assert_eq!(
            stored.result_json.as_deref(),
            Some("{\"ref\":\"notes:01X\"}")
        );
        assert!(!reg
            .receipt_complete("sess-a", "req-1", "{}", true, t(4))
            .unwrap());
        let got = reg.receipt_get("sess-a", "req-1").unwrap().unwrap();
        assert_eq!(got.result_json.as_deref(), Some("{\"ref\":\"notes:01X\"}"));
        assert_eq!(got.is_error, Some(false));

        // Keys are per-session: the same request_id elsewhere is fresh,
        // and an unknown key gets nothing.
        assert_eq!(
            reg.receipt_claim("sess-b", "req-1", "learn", &hash(1), t(0))
                .unwrap(),
            ReceiptClaim::Fresh
        );
        assert!(reg.receipt_get("sess-a", "never").unwrap().is_none());
        assert!(!reg
            .receipt_complete("sess-a", "never", "{}", false, t(0))
            .unwrap());
    }

    #[test]
    fn receipt_claim_payload_mismatch_is_detectable() {
        let home = tempfile::tempdir().unwrap();
        let reg = open_at(home.path());
        assert_eq!(
            reg.receipt_claim("sess-a", "req-1", "learn", &hash(1), t(0))
                .unwrap(),
            ReceiptClaim::Fresh
        );
        // Different payload under the same key, while claimed…
        let mismatch = reg
            .receipt_claim("sess-a", "req-1", "learn", &hash(2), t(1))
            .unwrap();
        let ReceiptClaim::Mismatch(existing) = mismatch else {
            panic!("different hash must mismatch: {mismatch:?}");
        };
        assert_eq!(existing.payload_hash, hash(1), "original claim untouched");
        // …and after completion (the refusal precedes any dispatch).
        assert!(reg
            .receipt_complete("sess-a", "req-1", "{}", false, t(2))
            .unwrap());
        let mismatch = reg
            .receipt_claim("sess-a", "req-1", "learn", &hash(9), t(3))
            .unwrap();
        assert!(
            matches!(mismatch, ReceiptClaim::Mismatch(_)),
            "completed + different hash must mismatch: {mismatch:?}"
        );
        // Same hash but a different verb is a different payload too.
        let mismatch = reg
            .receipt_claim("sess-a", "req-1", "think", &hash(1), t(3))
            .unwrap();
        assert!(
            matches!(mismatch, ReceiptClaim::Mismatch(_)),
            "{mismatch:?}"
        );
    }

    /// The v1 schema exactly as shipped before item 28 (agents,
    /// session_state, presence_events; no receipts).
    const V1_DDL: &str = r#"
CREATE TABLE agents (
  agent_id TEXT PRIMARY KEY, session_id TEXT UNIQUE NOT NULL,
  harness TEXT, model TEXT, harness_session TEXT, cwd TEXT, persona TEXT,
  parent_agent_id TEXT, registered_at TEXT NOT NULL,
  last_heartbeat_at TEXT NOT NULL, ended_at TEXT
);
CREATE INDEX idx_agents_heartbeat ON agents(last_heartbeat_at);
CREATE TABLE session_state (
  session_id TEXT PRIMARY KEY, attachments_json TEXT NOT NULL DEFAULT '[]',
  write_target TEXT, subscriptions_json TEXT NOT NULL DEFAULT '[]',
  cursor_blob BLOB, updated_at TEXT NOT NULL
);
CREATE TABLE presence_events (
  id INTEGER PRIMARY KEY, agent_id TEXT NOT NULL, at TEXT NOT NULL,
  kind TEXT NOT NULL CHECK (kind IN ('register','heartbeat','end'))
);
CREATE INDEX idx_presence_agent ON presence_events(agent_id, id);
"#;

    fn v1_fixture(path: &Path, app_id: i32) {
        let conn = Connection::open(path).unwrap();
        conn.execute_batch(V1_DDL).unwrap();
        conn.pragma_update(None, "application_id", app_id).unwrap();
        conn.pragma_update(None, "user_version", 1).unwrap();
        conn.execute(
            "INSERT INTO agents (agent_id, session_id, registered_at, last_heartbeat_at) \
             VALUES ('agent-v1', 'sess-v1', ?1, ?1)",
            params![fmt_ts(t(0))],
        )
        .unwrap();
    }

    #[test]
    fn group_last_settled_persists_and_old_v4_rows_stay_compatible() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("registry.sqlite");
        let reg = Registry::open(&path).unwrap();
        // Publish without a settled identity (pre-existing behaviour).
        assert!(reg
            .publish_group_checkpoint("workers", "{}", None, &[1, 2, 3], 1, None, t(1))
            .unwrap());
        let row = reg.group_state("workers").unwrap().unwrap();
        assert_eq!(row.last_settled_json, None);
        // Publish with one: persisted verbatim, CAS still enforced.
        assert!(reg
            .publish_group_checkpoint(
                "workers",
                "{}",
                Some(&[1, 2, 3]),
                &[4, 5],
                2,
                Some("{\"event_id\":\"e1\"}"),
                t(2),
            )
            .unwrap());
        // CAS mismatch refuses and leaves last_settled untouched.
        assert!(!reg
            .publish_group_checkpoint(
                "workers",
                "{}",
                Some(&[9, 9, 9]),
                &[7],
                3,
                Some("{\"event_id\":\"other\"}"),
                t(3),
            )
            .unwrap());
        assert_eq!(
            reg.group_state("workers")
                .unwrap()
                .unwrap()
                .last_settled_json
                .as_deref(),
            Some("{\"event_id\":\"e1\"}")
        );
        drop(reg);
        let reg2 = Registry::open(&path).unwrap();
        let row = reg2.group_state("workers").unwrap().unwrap();
        assert_eq!(
            row.last_settled_json.as_deref(),
            Some("{\"event_id\":\"e1\"}")
        );
        assert_eq!(row.next_generation, 2);
        drop(reg2);

        // A v4 file whose group_state predates the column opens
        // compatibly: column added, settled reads as None.
        let home2 = tempfile::tempdir().unwrap();
        let path2 = home2.path().join("registry.sqlite");
        {
            let conn = Connection::open(&path2).unwrap();
            conn.execute_batch(
                "CREATE TABLE group_state (name TEXT PRIMARY KEY, scope_json TEXT NOT NULL, checkpoint_blob BLOB, next_generation INTEGER NOT NULL DEFAULT 0, updated_at TEXT NOT NULL);",
            )
            .unwrap();
            conn.pragma_update(None, "application_id", REGISTRY_APP_ID)
                .unwrap();
            conn.pragma_update(None, "user_version", REGISTRY_SCHEMA_VERSION)
                .unwrap();
            conn.execute(
                "INSERT INTO group_state VALUES ('legacy','{}',X'0102',7,'2026-11-27T00:00:00Z')",
                [],
            )
            .unwrap();
        }
        let reg3 = Registry::open(&path2).unwrap();
        let row = reg3.group_state("legacy").unwrap().unwrap();
        assert_eq!(row.last_settled_json, None);
        assert_eq!(row.next_generation, 7);
    }

    #[test]
    fn receipt_v1_registry_file_upgrades_to_current() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("registry.sqlite");
        v1_fixture(&path, REGISTRY_APP_ID);
        let reg = Registry::open(&path).unwrap();
        // Prior rows survive the migration…
        let rows = reg.roster_rows().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].agent_id, "agent-v1");
        // …and receipts work on the upgraded file.
        assert_eq!(
            reg.receipt_claim("sess-v1", "req-1", "learn", &hash(3), t(1))
                .unwrap(),
            ReceiptClaim::Fresh
        );
        drop(reg);
        let conn = Connection::open(&path).unwrap();
        let version: i32 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, REGISTRY_SCHEMA_VERSION);
        let receipts: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='receipts'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(receipts, 1);
    }

    #[test]
    fn receipt_foreign_v1_file_refused_untouched() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("registry.sqlite");
        v1_fixture(&path, 123);
        match Registry::open(&path) {
            Ok(_) => panic!("foreign v1 database must be refused"),
            Err(e) => assert!(matches!(e, StoreError::NotAPartition(_)), "{e:?}"),
        }
        let conn = Connection::open(&path).unwrap();
        let version: i32 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, 1, "foreign file untouched");
        let receipts: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE name='receipts'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(receipts, 0, "no migration DDL in a foreign file");
    }

    #[test]
    fn receipt_prune_keeps_younger_than_90_days() {
        let home = tempfile::tempdir().unwrap();
        let reg = open_at(home.path());
        let base = t(0);
        // Completed long ago, claimed-only long ago, completed recently.
        reg.receipt_claim("s", "old-done", "learn", &hash(1), base)
            .unwrap();
        reg.receipt_complete("s", "old-done", "{}", false, base)
            .unwrap();
        reg.receipt_claim("s", "old-claimed", "learn", &hash(1), base)
            .unwrap();
        let recent = base + chrono::Duration::days(89);
        reg.receipt_claim("s", "recent", "learn", &hash(1), recent)
            .unwrap();
        reg.receipt_complete("s", "recent", "{}", false, recent)
            .unwrap();

        let now = base + chrono::Duration::days(91);
        assert_eq!(reg.receipt_prune(now).unwrap(), 2);
        assert!(reg.receipt_get("s", "old-done").unwrap().is_none());
        assert!(reg.receipt_get("s", "old-claimed").unwrap().is_none());
        assert!(
            reg.receipt_get("s", "recent").unwrap().is_some(),
            "younger than the 90d tombstone retention survives"
        );

        // The ordinary registry prune carries receipts with it.
        let later = recent + chrono::Duration::days(91);
        let report = reg.prune(later, Duration::from_secs(3600)).unwrap();
        assert_eq!(report.receipts_deleted, 1);
        assert!(reg.receipt_get("s", "recent").unwrap().is_none());
    }

    // Legacy seam (R2): state persists for a session that never
    // registered, and restores with agent = None.
    #[test]
    fn registry_state_only_legacy_session_restores() {
        let home = tempfile::tempdir().unwrap();
        let reg = open_at(home.path());
        reg.upsert_state(&SessionState {
            session_id: "legacy-1".into(),
            attachments: vec![AttachmentState {
                spec: NameSpec::parse("braind").unwrap(),
                window: None,
            }],
            write_target: Some(BrainName::parse("braind").unwrap()),
            subscriptions: vec![],
            cursor_blob: None,
            updated_at: t(0),
        })
        .unwrap();
        let got = reg.restore("legacy-1").unwrap().unwrap();
        assert!(got.agent.is_none());
        assert_eq!(got.state.unwrap().write_target.unwrap().as_str(), "braind");
        assert_eq!(reg.restore_all().unwrap().len(), 1);
    }

    // ── Codex review a2f4 regressions ────────────────────────────────

    fn day(offset: i64) -> DateTime<Utc> {
        t(0) + chrono::Duration::days(offset)
    }

    fn cursor_state(session_id: &str, updated_at: DateTime<Utc>) -> SessionState {
        SessionState {
            session_id: session_id.into(),
            attachments: vec![],
            write_target: None,
            subscriptions: vec![],
            cursor_blob: Some(vec![7, 7, 7]),
            updated_at,
        }
    }

    // (1) A foreign version-0 file at the registry path is refused
    // untouched: header, schema and journal mode all preserved.
    fn foreign_db_refused(app_id: Option<i32>) {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("registry.sqlite");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE accounting (id INTEGER PRIMARY KEY, note TEXT);
                 INSERT INTO accounting VALUES (1, 'keep me');",
            )
            .unwrap();
            if let Some(id) = app_id {
                conn.pragma_update(None, "application_id", id).unwrap();
            }
            let mode: String = conn
                .query_row("PRAGMA journal_mode", [], |r| r.get(0))
                .unwrap();
            assert_eq!(mode, "delete", "precondition: default journal mode");
        }
        match Registry::open(&path) {
            Ok(_) => panic!("foreign database must be refused"),
            Err(e) => assert!(
                matches!(e, StoreError::NotAPartition(_)),
                "expected NotAPartition, got {e:?}"
            ),
        }
        let conn = Connection::open(&path).unwrap();
        let version: i32 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        let app: i32 = conn
            .query_row("PRAGMA application_id", [], |r| r.get(0))
            .unwrap();
        let mode: String = conn
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, 0, "user_version preserved");
        assert_eq!(app, app_id.unwrap_or(0), "application_id preserved");
        assert_eq!(mode, "delete", "journal mode preserved (no WAL flip)");
        let note: String = conn
            .query_row("SELECT note FROM accounting WHERE id = 1", [], |r| r.get(0))
            .unwrap();
        assert_eq!(note, "keep me");
        let registry_tables: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master \
                 WHERE name IN ('agents','session_state','presence_events')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(registry_tables, 0, "no registry DDL in a foreign file");
    }

    #[test]
    fn registry_refuses_unmarked_foreign_db() {
        foreign_db_refused(None);
    }

    #[test]
    fn registry_refuses_foreign_application_id_db() {
        foreign_db_refused(Some(123));
    }

    // (2) A delayed (older) heartbeat must not move last_heartbeat_at
    // backwards, and retention must run from the latest activity.
    #[test]
    fn registry_delayed_heartbeat_does_not_shorten_retention() {
        let home = tempfile::tempdir().unwrap();
        let reg = open_at(home.path());
        let agent = reg.register(&labels("sess-a"), day(0)).unwrap();
        reg.heartbeat(&agent, day(2)).unwrap();
        reg.heartbeat(&agent, day(0)).unwrap(); // delayed / clock-skewed
        assert_eq!(
            reg.roster_rows().unwrap()[0].last_heartbeat_at,
            day(2),
            "heartbeat must be monotonic"
        );
        // The event log keeps the supplied timestamps verbatim.
        let ats: Vec<_> = reg
            .presence_events(&agent)
            .unwrap()
            .iter()
            .map(|e| e.at)
            .collect();
        assert_eq!(ats, [day(0), day(2), day(0)]);
        // State activity is old, so only the Jan-3 heartbeat can save
        // the row against a Jan-2 tombstone cutoff.
        reg.upsert_state(&cursor_state("sess-a", day(0))).unwrap();
        let report = reg
            .prune(
                day(1) + chrono::Duration::days(90),
                Duration::from_secs(3600),
            )
            .unwrap();
        assert_eq!(report.agents_deleted, 0);
        assert_eq!(report.session_states_deleted, 0);
        let got = reg.restore("sess-a").unwrap().expect("retained session");
        assert_eq!(got.agent.unwrap().agent_id, agent);
        assert_eq!(got.state.unwrap().cursor_blob, Some(vec![7, 7, 7]));
    }

    // (2) A backdated end must not override a later heartbeat for prune.
    #[test]
    fn registry_backdated_end_does_not_shorten_retention() {
        let home = tempfile::tempdir().unwrap();
        let reg = open_at(home.path());
        let agent = reg.register(&labels("sess-a"), day(0)).unwrap();
        reg.heartbeat(&agent, day(2)).unwrap();
        reg.end(&agent, day(0)).unwrap(); // end timestamped before heartbeat
        reg.upsert_state(&cursor_state("sess-a", day(0))).unwrap();
        let report = reg
            .prune(
                day(1) + chrono::Duration::days(90),
                Duration::from_secs(3600),
            )
            .unwrap();
        assert_eq!(report.agents_deleted, 0, "prune must use latest activity");
        assert_eq!(report.session_states_deleted, 0);
        let got = reg.restore("sess-a").unwrap().expect("retained session");
        assert_eq!(got.agent.unwrap().agent_id, agent);
        assert_eq!(got.state.unwrap().cursor_blob, Some(vec![7, 7, 7]));
    }

    // (2) Re-register and state upserts keep activity timestamps monotonic.
    #[test]
    fn registry_reregister_and_state_upsert_activity_is_monotonic() {
        let home = tempfile::tempdir().unwrap();
        let reg = open_at(home.path());
        let agent = reg.register(&labels("sess-a"), day(2)).unwrap();
        let again = reg.register(&labels("sess-a"), day(0)).unwrap();
        assert_eq!(agent, again);
        assert_eq!(reg.roster_rows().unwrap()[0].last_heartbeat_at, day(2));
        reg.upsert_state(&cursor_state("sess-a", day(2))).unwrap();
        reg.upsert_state(&cursor_state("sess-a", day(0))).unwrap();
        assert_eq!(
            reg.restore("sess-a")
                .unwrap()
                .unwrap()
                .state
                .unwrap()
                .updated_at,
            day(2),
            "state updated_at must be monotonic"
        );
    }

    // (3) restore_all is one snapshot: a prune committed from a second
    // handle mid-read yields either every session (both halves) or none,
    // never a partial set or an agent without its state.
    #[test]
    fn registry_restore_all_single_snapshot_under_concurrent_prune() {
        const N: usize = 1000;
        for _trial in 0..3 {
            let home = tempfile::tempdir().unwrap();
            let path = home.path().join("registry.sqlite");
            {
                let reg = Registry::open(&path).unwrap();
                let conn = reg.conn.lock().unwrap();
                let ts = fmt_ts(day(0));
                conn.execute_batch("BEGIN").unwrap();
                for i in 0..N {
                    conn.execute(
                        "INSERT INTO agents (agent_id, session_id, registered_at, last_heartbeat_at) \
                         VALUES (?1, ?2, ?3, ?3)",
                        params![format!("agent-{i:04}"), format!("sess-{i:04}"), ts],
                    )
                    .unwrap();
                    conn.execute(
                        "INSERT INTO session_state (session_id, cursor_blob, updated_at) \
                         VALUES (?1, x'0707', ?2)",
                        params![format!("sess-{i:04}"), ts],
                    )
                    .unwrap();
                }
                conn.execute_batch("COMMIT").unwrap();
            }
            let reader = Arc::new(Registry::open(&path).unwrap());
            let pruner = Arc::new(Registry::open(&path).unwrap());
            let barrier = Arc::new(Barrier::new(2));
            let (r, b) = (reader.clone(), barrier.clone());
            let restore_thread = std::thread::spawn(move || {
                b.wait();
                r.restore_all().unwrap()
            });
            barrier.wait();
            std::thread::sleep(std::time::Duration::from_millis(2));
            pruner.prune(day(91), Duration::from_secs(3600)).unwrap();
            let got = restore_thread.join().unwrap();
            assert!(
                got.is_empty() || got.len() == N,
                "restore_all must be all-or-none under a concurrent prune, got {} of {N}",
                got.len()
            );
            for s in &got {
                assert!(s.agent.is_some() && s.state.is_some(), "never a split pair");
            }
            drop(reader);
        }
    }

    // (4) Concurrent first opens of a fresh registry all succeed and
    // see the same store.
    #[test]
    fn registry_concurrent_first_open_all_succeed() {
        for _trial in 0..10 {
            let home = tempfile::tempdir().unwrap();
            let path = Arc::new(home.path().join("registry.sqlite"));
            let barrier = Arc::new(Barrier::new(4));
            let handles: Vec<_> = (0..4)
                .map(|_| {
                    let (p, b) = (path.clone(), barrier.clone());
                    std::thread::spawn(move || {
                        b.wait();
                        Registry::open(&p).map_err(|e| e.to_string())
                    })
                })
                .collect();
            let mut regs = Vec::new();
            for h in handles {
                regs.push(
                    h.join()
                        .unwrap()
                        .expect("every concurrent first open succeeds"),
                );
            }
            let agent = regs[0].register(&labels("sess-a"), t(0)).unwrap();
            let got = regs[1].restore("sess-a").unwrap().expect("same registry");
            assert_eq!(got.agent.unwrap().agent_id, agent);
        }
    }

    // (5) Duration::MAX TTL: the cutoff is below the representable
    // range, so nothing is old enough to delete — and nothing panics.
    #[test]
    fn registry_prune_duration_max_skips_deletion() {
        let home = tempfile::tempdir().unwrap();
        let reg = open_at(home.path());
        let agent = reg.register(&labels("sess-a"), t(0)).unwrap();
        reg.upsert_state(&cursor_state("sess-a", t(0))).unwrap();
        let report = reg.prune(t(5), Duration::MAX).unwrap();
        assert_eq!(report, PruneReport::default());
        let got = reg.restore("sess-a").unwrap().expect("row survives");
        assert_eq!(got.agent.unwrap().agent_id, agent);
        assert_eq!(got.state.unwrap().cursor_blob, Some(vec![7, 7, 7]));
        assert_eq!(reg.presence_events(&agent).unwrap().len(), 1);
    }

    // (4b) The initial ownership markers must come from ONE snapshot:
    // a creator forced to commit between this opener's version read
    // and its app/schema reads must not produce a mixed
    // (version 0, app BNDR, nonempty) tuple misread as foreign.
    #[test]
    fn registry_first_open_markers_single_snapshot() {
        use std::sync::mpsc::channel;
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("registry.sqlite");
        let (go_tx, go_rx) = channel::<()>();
        let (committing_tx, committing_rx) = channel::<()>();
        let (committed_tx, committed_rx) = channel::<()>();
        let creator_path = path.clone();
        let creator = std::thread::spawn(move || {
            go_rx.recv().unwrap();
            let conn = Connection::open(&creator_path).unwrap();
            conn.pragma_update(None, "busy_timeout", 10_000).unwrap();
            conn.execute_batch(&format!(
                "BEGIN IMMEDIATE;\n{REGISTRY_DDL}\nPRAGMA application_id = {REGISTRY_APP_ID};\nPRAGMA user_version = {REGISTRY_SCHEMA_VERSION};"
            ))
            .unwrap();
            committing_tx.send(()).unwrap();
            conn.execute_batch("COMMIT").unwrap();
            // The receiver lives in the one-shot hook, which may
            // already have returned (and dropped it) post-fix.
            let _ = committed_tx.send(());
        });
        BETWEEN_MARKERS_HOOK.with(|h| {
            *h.borrow_mut() = Some(Box::new(move || {
                go_tx.send(()).unwrap();
                committing_rx
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .expect("creator reaches its commit");
                // Without a snapshot the creator's commit lands now,
                // mid-check; with one it cannot (our SHARED lock blocks
                // its EXCLUSIVE). Either way a bounded wait: pre-fix the
                // commit arrives within milliseconds, post-fix this
                // times out and the commit lands after we release.
                let _ = committed_rx.recv_timeout(std::time::Duration::from_millis(500));
            }));
        });
        let reg = Registry::open(&path).expect(
            "a creator committing between the version and schema reads \
             must not misclassify this opener's file as foreign",
        );
        creator.join().unwrap();
        let agent = reg.register(&labels("sess-a"), t(0)).unwrap();
        let got = reg.restore("sess-a").unwrap().expect("same registry");
        assert_eq!(got.agent.unwrap().agent_id, agent);
    }

    // (4c) The WAL switch races another opener's BEGIN IMMEDIATE
    // recheck: the RESERVED lock makes the journal-mode upgrade fail
    // with SQLITE_BUSY (busy_timeout is not consulted on upgrade), so
    // the first open must retry, not propagate the error.
    #[test]
    fn registry_open_retries_wal_transition_busy() {
        use std::sync::mpsc::channel;
        let home = tempfile::tempdir().unwrap();
        let path = Arc::new(home.path().join("registry.sqlite"));
        // A committed registry still in delete mode: the creator's
        // post-commit position, just before its WAL switch.
        {
            let conn = Connection::open(path.as_path()).unwrap();
            conn.execute_batch(&format!(
                "{REGISTRY_DDL}\nPRAGMA application_id = {REGISTRY_APP_ID};\nPRAGMA user_version = {REGISTRY_SCHEMA_VERSION};"
            ))
            .unwrap();
            let mode: String = conn
                .query_row("PRAGMA journal_mode", [], |r| r.get(0))
                .unwrap();
            assert_eq!(mode, "delete", "precondition: not yet WAL");
        }
        // The second opener, frozen inside its initialization recheck.
        let holder = Connection::open(path.as_path()).unwrap();
        holder.execute_batch("BEGIN IMMEDIATE").unwrap();
        let (attempting_tx, attempting_rx) = channel::<()>();
        let opener_path = path.clone();
        let opener = std::thread::spawn(move || {
            BEFORE_WAL_HOOK.with(|h| {
                *h.borrow_mut() = Some(Box::new(move || {
                    attempting_tx.send(()).unwrap();
                }));
            });
            Registry::open(opener_path.as_path()).map_err(|e| e.to_string())
        });
        attempting_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("opener reaches the WAL switch");
        // Let the first WAL attempt hit the RESERVED lock, then let
        // the "second opener" finish its recheck and release.
        std::thread::sleep(std::time::Duration::from_millis(200));
        holder.execute_batch("ROLLBACK").unwrap();
        drop(holder);
        let reg = opener
            .join()
            .unwrap()
            .expect("WAL transition must wait out a racing BEGIN IMMEDIATE");
        let mode: String = reg
            .conn
            .lock()
            .unwrap()
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .unwrap();
        assert_eq!(mode, "wal");
        let agent = reg.register(&labels("sess-a"), t(0)).unwrap();
        let got = reg.restore("sess-a").unwrap().expect("same registry");
        assert_eq!(got.agent.unwrap().agent_id, agent);
    }

    // ── N2 role tests ─────────────────────────────────────────────
    #[test]
    fn n2_role_claim_conflict_names_holder_and_persona_coexists() {
        let home = tempfile::tempdir().unwrap();
        let reg = open_at(home.path());
        // Two sessions same ordinary persona, no role: coexist (shareable provenance).
        let a = reg.register(&labels("s1"), t(0)).unwrap();
        let b = reg.register(&labels("s2"), t(0)).unwrap();
        assert_ne!(a, b);
        // First live claim succeeds gen1.
        let bind = reg
            .claim_role(
                "dev/reviewer",
                &a,
                "s1",
                Some("muse"),
                t(0),
                Duration::from_secs(3600),
                false,
            )
            .unwrap();
        assert_eq!(bind.claim_generation, 1);
        // Conflicting LIVE claim refuses loudly naming holder.
        let err = reg
            .claim_role(
                "dev/reviewer",
                &b,
                "s2",
                Some("muse"),
                t(0),
                Duration::from_secs(3600),
                false,
            )
            .unwrap_err();
        assert!(
            matches!(err, StoreError::RoleHeld { ref holder_agent_id, .. } if holder_agent_id == &a),
            "{err:?}"
        );
        assert!(err.to_string().contains(&a));
        // Register-path role claim also refuses atomically.
        let err2 = reg
            .register(&labels_with_role("s2", "dev/reviewer"), t(0))
            .unwrap_err();
        assert!(matches!(err2, StoreError::RoleHeld { .. }), "{err2:?}");
    }
    #[test]
    fn n2_role_expired_reclaim_and_fenced_old_holder() {
        let home = tempfile::tempdir().unwrap();
        let reg = open_at(home.path());
        let a = reg.register(&labels("s1"), t(0)).unwrap();
        let b = reg.register(&labels("s2"), t(0)).unwrap();
        reg.claim_role(
            "dev/reviewer",
            &a,
            "s1",
            None,
            t(0),
            Duration::from_secs(60),
            false,
        )
        .unwrap();
        // After lease expiry (t(2) > 60s), reclaim succeeds gen2.
        let bind2 = reg
            .claim_role(
                "dev/reviewer",
                &b,
                "s2",
                None,
                t(2),
                Duration::from_secs(3600),
                false,
            )
            .unwrap();
        assert_eq!(bind2.claim_generation, 2);
        // Late heartbeat/settlement check from fenced old holder refuses.
        assert!(matches!(
            reg.renew_role("dev/reviewer", &a, 1, t(2), Duration::from_secs(3600)),
            Err(StoreError::RoleFenced { .. })
        ));
        assert!(matches!(
            reg.check_role_generation("dev/reviewer", &a, 1, t(2)),
            Err(StoreError::RoleFenced { .. })
        ));
        assert!(reg
            .check_role_generation("dev/reviewer", &b, 2, t(2))
            .is_ok());
        // Current holder renews.
        assert!(reg
            .renew_role("dev/reviewer", &b, 2, t(2), Duration::from_secs(3600))
            .is_ok());
    }
    #[test]
    fn n2_role_force_reassign_and_release() {
        let home = tempfile::tempdir().unwrap();
        let reg = open_at(home.path());
        let a = reg.register(&labels("s1"), t(0)).unwrap();
        let b = reg.register(&labels("s2"), t(0)).unwrap();
        reg.claim_role(
            "owner",
            &a,
            "s1",
            None,
            t(0),
            Duration::from_secs(3600),
            false,
        )
        .unwrap();
        let forced = reg
            .claim_role(
                "owner",
                &b,
                "s2",
                None,
                t(0),
                Duration::from_secs(3600),
                true,
            )
            .unwrap();
        assert_eq!(forced.claim_generation, 2);
        // Old holder release is fenced.
        assert!(matches!(
            reg.release_role("owner", &a, 1, t(0)),
            Err(StoreError::RoleFenced { .. })
        ));
        assert!(reg.release_role("owner", &b, 2, t(0)).unwrap());
        // After release, next claim increments.
        let c = reg
            .claim_role(
                "owner",
                &a,
                "s1",
                None,
                t(0),
                Duration::from_secs(3600),
                false,
            )
            .unwrap();
        assert_eq!(c.claim_generation, 3);
    }
    #[test]
    fn n2_role_state_survives_death_and_cross_parent_recovery() {
        let home = tempfile::tempdir().unwrap();
        {
            let reg = open_at(home.path());
            let a = reg
                .register(&labels_with_role("s1", "dev/reviewer"), t(0))
                .unwrap();
            let b = reg.role_binding("dev/reviewer").unwrap().unwrap();
            assert_eq!(b.agent_id, a);
            reg.upsert_role_state(
                &RoleState {
                    role: "dev/reviewer".into(),
                    subscriptions: vec!["plan/".into()],
                    cursor_blob: Some(vec![9, 9]),
                    updated_at: t(0),
                },
                &a,
                b.claim_generation,
                t(0),
            )
            .unwrap();
            // Fenced stale write refuses.
            assert!(reg
                .upsert_role_state(
                    &RoleState {
                        role: "dev/reviewer".into(),
                        subscriptions: vec![],
                        cursor_blob: None,
                        updated_at: t(0),
                    },
                    &a,
                    99,
                    t(0),
                )
                .is_err());
        } // process death: registry dropped
          // New-parent harness: new session/agent, role lease still live so force/expired path needed;
          // simulate expiry by claiming after lease (default 24h) - use direct claim with past expiry check:
        let reg = open_at(home.path());
        let st = reg
            .role_state("dev/reviewer")
            .unwrap()
            .expect("role backlog survives death");
        assert_eq!(st.subscriptions, ["plan/"]);
        assert_eq!(st.cursor_blob.as_deref(), Some(&[9u8, 9][..]));
        // Cross-parent recovery via role state only: new agent claims with force (owner) and resumes backlog.
        let new_agent = reg.register(&labels("s-newparent"), t(1)).unwrap();
        let bind = reg
            .claim_role(
                "dev/reviewer",
                &new_agent,
                "s-newparent",
                Some("codex"),
                t(1),
                Duration::from_secs(3600),
                true,
            )
            .unwrap();
        assert_eq!(bind.claim_generation, 2);
        assert_eq!(
            reg.role_state("dev/reviewer")
                .unwrap()
                .unwrap()
                .subscriptions,
            ["plan/"]
        );
        // Kill+relaunch same slot: same session_id resumes same agent and rebinds same role (no gen bump for same holder after force? here new holder re-register)
        let resumed = reg
            .register(&labels_with_role("s-newparent", "dev/reviewer"), t(1))
            .unwrap();
        assert_eq!(resumed, new_agent);
        assert_eq!(
            reg.role_binding("dev/reviewer")
                .unwrap()
                .unwrap()
                .claim_generation,
            2
        );
    }
    #[test]
    fn n2_v2_to_v3_migration_adds_role_tables() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("registry.sqlite");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(&format!("{V1_DDL}{RECEIPTS_DDL}"))
                .unwrap();
            conn.pragma_update(None, "application_id", REGISTRY_APP_ID)
                .unwrap();
            conn.pragma_update(None, "user_version", 2).unwrap();
            conn.execute(
                "INSERT INTO agents (agent_id, session_id, registered_at, last_heartbeat_at) VALUES ('agent-v2','sess-v2',?1,?1)",
                params![fmt_ts(t(0))],
            )
            .unwrap();
        }
        let reg = Registry::open(&path).unwrap();
        assert_eq!(reg.roster_rows().unwrap()[0].agent_id, "agent-v2");
        let a = reg.register(&labels("sess-v3"), t(1)).unwrap();
        reg.claim_role(
            "r1",
            &a,
            "sess-v3",
            None,
            t(1),
            Duration::from_secs(3600),
            false,
        )
        .unwrap();
        drop(reg);
        let conn = Connection::open(&path).unwrap();
        let v: i32 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v, REGISTRY_SCHEMA_VERSION);
    }

    #[test]
    fn n2_same_holder_expired_reclaim_bumps_generation() {
        let home = tempfile::tempdir().unwrap();
        let reg = open_at(home.path());
        let a = reg.register(&labels("s1"), t(0)).unwrap();
        reg.claim_role("r", &a, "s1", None, t(0), Duration::from_secs(60), false)
            .unwrap();
        let b = reg
            .claim_role("r", &a, "s1", None, t(2), Duration::from_secs(3600), false)
            .unwrap();
        assert_eq!(b.claim_generation, 2);
    }

    #[test]
    fn n2_commit_session_fenced_refuses_superseded_and_writes_nothing() {
        let home = tempfile::tempdir().unwrap();
        let reg = open_at(home.path());
        let a = reg.register(&labels("s1"), t(0)).unwrap();
        let b = reg.register(&labels("s2"), t(0)).unwrap();
        reg.claim_role("r", &a, "s1", None, t(0), Duration::from_secs(3600), false)
            .unwrap();
        reg.claim_role("r", &b, "s2", None, t(0), Duration::from_secs(7200), true)
            .unwrap();
        let st = blank_state("s1", t(0));
        assert!(matches!(
            reg.commit_session_fenced(&st, Some(&a), Some(("r", 1)), Duration::from_secs(3600)),
            Err(StoreError::RoleFenced { .. })
        ));
        assert!(reg.restore("s1").unwrap().and_then(|r| r.state).is_none());
        // Released binding is not resurrected by a later commit.
        assert!(reg.release_role("r", &b, 2, t(1)).unwrap());
        reg.commit_session(&blank_state("s2", t(2)), Some(&b))
            .unwrap();
        assert!(!reg.role_binding("r").unwrap().unwrap().is_live(t(2)));
    }

    #[test]
    fn n2_end_frees_role_and_switch_releases_prior() {
        let home = tempfile::tempdir().unwrap();
        let reg = open_at(home.path());
        let a = reg.register(&labels("s1"), t(0)).unwrap();
        reg.claim_role("r1", &a, "s1", None, t(0), Duration::from_secs(3600), false)
            .unwrap();
        reg.claim_role("r2", &a, "s1", None, t(0), Duration::from_secs(3600), false)
            .unwrap();
        assert!(!reg.role_binding("r1").unwrap().unwrap().is_live(t(0)));
        assert!(reg.end(&a, t(0)).unwrap());
        assert!(!reg.role_binding("r2").unwrap().unwrap().is_live(t(0)));
        assert!(reg.role_for_agent_live(&a, t(0)).unwrap().is_none());
    }

    #[test]
    fn n2_role_for_agent_live_skips_expired_shadow() {
        let home = tempfile::tempdir().unwrap();
        let reg = open_at(home.path());
        let a = reg.register(&labels("s1"), t(0)).unwrap();
        reg.claim_role(
            "alpha",
            &a,
            "s1",
            None,
            t(0),
            Duration::from_secs(60),
            false,
        )
        .unwrap();
        // Claim a second role after switching (alpha released in-tx).
        reg.claim_role(
            "dev/reviewer",
            &a,
            "s1",
            None,
            t(0),
            Duration::from_secs(3600),
            false,
        )
        .unwrap();
        let live = reg.role_for_agent_live(&a, t(0)).unwrap().unwrap();
        assert_eq!(live.role, "dev/reviewer");
    }

    #[test]
    fn n2_foreign_v2_file_refused() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("registry.sqlite");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(&format!("{REGISTRY_DDL}{RECEIPTS_DDL}"))
                .unwrap();
            conn.pragma_update(None, "application_id", 0x1234).unwrap();
            conn.pragma_update(None, "user_version", 2).unwrap();
        }
        assert!(Registry::open(&path).is_err());
    }

    #[test]
    fn n2_register_tx_role_state_cursor_wins_and_subs_replace() {
        let home = tempfile::tempdir().unwrap();
        let reg = open_at(home.path());
        let input = labels_with_role("s1", "r");
        let mut seed = blank_state("s1", t(0));
        seed.subscriptions = vec!["plan/".into()];
        let (registration, (), fin) = reg
            .register_and_commit_session_with_role_state(&input, Duration::from_secs(3600), |_| {
                Ok((seed, ()))
            })
            .unwrap();
        reg.upsert_role_state(
            &RoleState {
                role: "r".into(),
                subscriptions: vec!["plan/".into()],
                cursor_blob: Some(vec![7]),
                updated_at: t(0),
            },
            &registration.agent_id,
            1,
            t(0),
        )
        .unwrap();
        // Re-register with a stale cursor + explicit subs: cursor
        // must not roll back, explicit subs replace (no union).
        let mut stale = blank_state("s1", t(0));
        stale.cursor_blob = Some(vec![1]);
        stale.subscriptions = vec!["skills/".into()];
        let (_, (), fin2) = reg
            .register_and_commit_session_with_role_state(
                &naming(input, &["skills/"]),
                Duration::from_secs(3600),
                |_| Ok((stale, ())),
            )
            .unwrap();
        assert_eq!(fin2.cursor_blob.as_deref(), Some(&[7u8][..]));
        assert_eq!(fin2.subscriptions, ["skills/"]);
        // Witness persisted for post-eviction fencing.
        let restored = reg.restore("s1").unwrap().unwrap();
        assert_eq!(restored.role.as_deref(), Some("r"));
        assert_eq!(restored.role_generation, Some(1));
        let _ = fin;
    }

    #[test]
    fn n2_witness_columns_migrate_on_open_and_carried_subs_inherit() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("registry.sqlite");
        {
            let reg = Registry::open(&path).unwrap();
            let input = labels_with_role("s1", "r");
            let (registration, (), _) = reg
                .register_and_commit_session_with_role_state(
                    &input,
                    Duration::from_secs(3600),
                    |_| Ok((blank_state("s1", t(0)), ())),
                )
                .unwrap();
            reg.upsert_role_state(
                &RoleState {
                    role: "r".into(),
                    subscriptions: vec!["plan/".into()],
                    cursor_blob: Some(vec![7]),
                    updated_at: t(0),
                },
                &registration.agent_id,
                1,
                t(0),
            )
            .unwrap();
            drop(reg);
            // Simulate a pre-witness v4 file.
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "ALTER TABLE session_state DROP COLUMN role; ALTER TABLE session_state DROP COLUMN role_generation;",
            )
            .unwrap();
        }
        let reg = Registry::open(&path).unwrap();
        // Carried set (== durable prior) inherits role_state subs.
        let input = labels_with_role("s1", "r");
        let (_, (), fin) = reg
            .register_and_commit_session_with_role_state(&input, Duration::from_secs(3600), |_| {
                Ok((blank_state("s1", t(0)), ()))
            })
            .unwrap();
        assert_eq!(fin.subscriptions, ["plan/"]);
        assert_eq!(fin.cursor_blob.as_deref(), Some(&[7u8][..]));
    }

    #[test]
    fn n2_switch_to_new_role_leaks_no_prior_subs_or_cursor() {
        let home = tempfile::tempdir().unwrap();
        let reg = open_at(home.path());
        let mut st = blank_state("s1", t(0));
        st.subscriptions = vec!["plan/".into()];
        st.cursor_blob = Some(vec![3]);
        let (_, (), _) = reg
            .register_and_commit_session_with_role_state(
                &labels_with_role("s1", "r1"),
                Duration::from_secs(3600),
                |_| Ok((st.clone(), ())),
            )
            .unwrap();
        // Same session switches to a brand-new role carrying its old set.
        let (_, (), fin) = reg
            .register_and_commit_session_with_role_state(
                &labels_with_role("s1", "r2"),
                Duration::from_secs(3600),
                |_| Ok((st, ())),
            )
            .unwrap();
        assert!(fin.subscriptions.is_empty());
        assert!(fin.cursor_blob.is_none());
        assert!(!reg.role_binding("r1").unwrap().unwrap().is_live(t(0)));
    }

    #[test]
    fn n2_first_role_claim_keeps_and_stores_the_session_subscriptions() {
        let home = tempfile::tempdir().unwrap();
        let reg = open_at(home.path());
        let mut st = blank_state("s1", t(0));
        st.subscriptions = vec!["plan/".into()];
        reg.register_and_commit_session_with_role_state(
            &labels("s1"),
            Duration::from_secs(3600),
            |_| Ok((st.clone(), ())),
        )
        .unwrap();
        // The role-less session claims a role with no state yet,
        // carrying its set.
        let (_, (), fin) = reg
            .register_and_commit_session_with_role_state(
                &labels_with_role("s1", "r"),
                Duration::from_secs(3600),
                |_| Ok((st.clone(), ())),
            )
            .unwrap();
        assert_eq!(fin.subscriptions, ["plan/"]);
        assert_eq!(
            reg.role_state("r").unwrap().unwrap().subscriptions,
            ["plan/"]
        );
        assert_eq!(
            reg.restore("s1")
                .unwrap()
                .unwrap()
                .state
                .unwrap()
                .subscriptions,
            ["plan/"]
        );
    }

    #[test]
    fn n2_switch_to_new_role_takes_only_the_named_subscriptions() {
        let home = tempfile::tempdir().unwrap();
        let reg = open_at(home.path());
        let mut st = blank_state("s1", t(0));
        st.subscriptions = vec!["plan/".into()];
        reg.register_and_commit_session_with_role_state(
            &labels_with_role("s1", "r1"),
            Duration::from_secs(3600),
            |_| Ok((st.clone(), ())),
        )
        .unwrap();
        // A merging caller proposes the old set plus the one it names.
        st.subscriptions.push("skills/".into());
        let (_, (), fin) = reg
            .register_and_commit_session_with_role_state(
                &naming(labels_with_role("s1", "r2"), &["skills/"]),
                Duration::from_secs(3600),
                |_| Ok((st, ())),
            )
            .unwrap();
        assert_eq!(fin.subscriptions, ["skills/"]);
        assert_eq!(
            reg.role_state("r2").unwrap().unwrap().subscriptions,
            ["skills/"]
        );
    }

    #[test]
    fn n2_named_set_equal_to_the_session_set_still_replaces_the_role_set() {
        let home = tempfile::tempdir().unwrap();
        let reg = open_at(home.path());
        let mut st = blank_state("s1", t(0));
        st.subscriptions = vec!["plan/".into()];
        reg.register_and_commit_session_with_role_state(
            &labels("s1"),
            Duration::from_secs(3600),
            |_| Ok((st.clone(), ())),
        )
        .unwrap();
        // A role that already has state, subscribed to nothing.
        let (holder, (), _) = reg
            .register_and_commit_session_with_role_state(
                &labels_with_role("holder", "r"),
                Duration::from_secs(3600),
                |_| Ok((blank_state("holder", t(0)), ())),
            )
            .unwrap();
        reg.end(&holder.agent_id, t(0)).unwrap();
        let (_, (), fin) = reg
            .register_and_commit_session_with_role_state(
                &naming(labels_with_role("s1", "r"), &["plan/"]),
                Duration::from_secs(3600),
                |_| Ok((st, ())),
            )
            .unwrap();
        assert_eq!(fin.subscriptions, ["plan/"]);
    }

    #[test]
    fn n2_cross_parent_fresh_session_shim_defaults_inherit_role_state() {
        // F2 backlog: a FRESH cross-parent session (no durable prior
        // state) carrying non-empty launch defaults must inherit the
        // role's subscriptions/cursor, never overwrite them.
        let home = tempfile::tempdir().unwrap();
        let reg = open_at(home.path());
        let (reg_a, (), _) = reg
            .register_and_commit_session_with_role_state(
                &labels_with_role("parent-a", "r"),
                Duration::from_secs(3600),
                |_| {
                    let mut st = blank_state("parent-a", t(0));
                    st.subscriptions = vec!["plan/".into()];
                    Ok((st, ()))
                },
            )
            .unwrap();
        reg.upsert_role_state(
            &RoleState {
                role: "r".into(),
                subscriptions: vec!["plan/".into()],
                cursor_blob: Some(vec![7]),
                updated_at: t(0),
            },
            &reg_a.agent_id,
            1,
            t(0),
        )
        .unwrap();
        reg.release_role("r", &reg_a.agent_id, 1, t(0)).unwrap();
        // New parent, new session id, non-empty shim defaults.
        let (_, (), fin) = reg
            .register_and_commit_session_with_role_state(
                &labels_with_role("parent-b", "r"),
                Duration::from_secs(3600),
                |_| {
                    let mut st = blank_state("parent-b", t(0));
                    st.subscriptions = vec!["default/".into()];
                    st.cursor_blob = Some(vec![1]);
                    Ok((st, ()))
                },
            )
            .unwrap();
        assert_eq!(
            fin.subscriptions,
            ["plan/"],
            "defaults must not overwrite role subs"
        );
        assert_eq!(
            fin.cursor_blob.as_deref(),
            Some(&[7u8][..]),
            "role cursor wins"
        );
        assert_eq!(
            reg.role_state("r").unwrap().unwrap().subscriptions,
            ["plan/"]
        );
    }

    #[test]
    fn n2_empty_prior_explicit_replace_wins_over_role_state() {
        // F2 backlog: a known session whose durable prior set is
        // EMPTY explicitly replacing its subscriptions wins over the
        // stored role_state set (explicit replace, not inherit).
        let home = tempfile::tempdir().unwrap();
        let reg = open_at(home.path());
        let (registration, (), _) = reg
            .register_and_commit_session_with_role_state(
                &labels_with_role("s1", "r"),
                Duration::from_secs(3600),
                |_| Ok((blank_state("s1", t(0)), ())),
            )
            .unwrap();
        reg.upsert_role_state(
            &RoleState {
                role: "r".into(),
                subscriptions: vec!["plan/".into()],
                cursor_blob: Some(vec![7]),
                updated_at: t(0),
            },
            &registration.agent_id,
            1,
            t(0),
        )
        .unwrap();
        // Prior session_state subscriptions are empty (blank_state);
        // the call names a new set.
        let (_, (), fin) = reg
            .register_and_commit_session_with_role_state(
                &naming(labels_with_role("s1", "r"), &["skills/"]),
                Duration::from_secs(3600),
                |_| {
                    let mut st = blank_state("s1", t(10));
                    st.subscriptions = vec!["skills/".into()];
                    Ok((st, ()))
                },
            )
            .unwrap();
        assert_eq!(
            fin.subscriptions,
            ["skills/"],
            "explicit replace from empty prior"
        );
        assert_eq!(
            reg.role_state("r").unwrap().unwrap().subscriptions,
            ["skills/"]
        );
        assert_eq!(
            fin.cursor_blob.as_deref(),
            Some(&[7u8][..]),
            "cursor still role-owned"
        );
    }

    #[test]
    fn n2_role_v2_migration() {
        // Fresh v3 file has role tables; roster surface lists bindings.
        let home = tempfile::tempdir().unwrap();
        let reg = open_at(home.path());
        let a = reg.register(&labels("s1"), t(0)).unwrap();
        reg.claim_role("r1", &a, "s1", None, t(0), Duration::from_secs(3600), false)
            .unwrap();
        assert_eq!(reg.role_bindings().unwrap().len(), 1);
        assert!(reg.role_for_agent(&a).unwrap().is_some());
    }

    #[test]
    fn commit_session_fenced_enforces_role_owner_on_mismatched_agent() {
        let home = tempfile::tempdir().unwrap();
        let reg = open_at(home.path());
        let a1 = reg.register(&labels("s1"), t(0)).unwrap();
        let a2 = reg.register(&labels("s2"), t(0)).unwrap();
        let binding = reg
            .claim_role(
                "r1",
                &a2,
                "s2",
                None,
                t(0),
                Duration::from_secs(3600),
                false,
            )
            .unwrap();

        let mut st = blank_state("s1", t(1));
        st.subscriptions = vec!["plan/".into()];
        // Neither a1 nor a2 passed against s1 may commit role state owned by a2.
        let err1 = reg
            .commit_session_fenced(
                &st,
                Some(&a1),
                Some(("r1", binding.claim_generation)),
                Duration::from_secs(3600),
            )
            .unwrap_err();
        assert!(matches!(err1, StoreError::RoleFenced { .. }), "{err1}");
        let err2 = reg
            .commit_session_fenced(
                &st,
                Some(&a2),
                Some(("r1", binding.claim_generation)),
                Duration::from_secs(3600),
            )
            .unwrap_err();
        assert!(matches!(err2, StoreError::RoleFenced { .. }), "{err2}");
        let err3 = reg
            .commit_session_fenced(
                &st,
                None,
                Some(("r1", binding.claim_generation)),
                Duration::from_secs(3600),
            )
            .unwrap_err();
        assert!(matches!(err3, StoreError::RoleFenced { .. }), "{err3}");
        assert!(reg.role_state("r1").unwrap().is_none());
    }
}
