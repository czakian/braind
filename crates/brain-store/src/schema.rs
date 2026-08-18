//! SQLite DDL + versioned migration for both databases (DESIGN-v1 §6, §7).
//!
//! Migration protocol: `PRAGMA user_version` holds the schema version.
//! Version 0 (fresh database) gets the full DDL; a version newer than this
//! build supports is refused loudly (never silently reinterpreted); future
//! versions add stepwise `ALTER` migrations here.

use rusqlite::Connection;

use crate::error::{Result, StoreError};

pub const STATE_SCHEMA_VERSION: i32 = 1;
pub const CATALOG_SCHEMA_VERSION: i32 = 1;

/// Per-brain state.sqlite: the exact plane plus derived indexes.
const STATE_DDL: &str = r#"
-- Self-description: the partition is the truth the catalog scans.
CREATE TABLE manifest (
  key   TEXT PRIMARY KEY,
  value TEXT NOT NULL
);

-- THE LEDGER: exact operational state. item_type is a short free slug;
-- status is CLOSED. No stored 'ready': readiness is DERIVED (deps done),
-- and storing it would invite drift between flag and fact.
CREATE TABLE items (
  id          INTEGER PRIMARY KEY,
  item_type   TEXT NOT NULL,
  title       TEXT NOT NULL,
  description TEXT NOT NULL DEFAULT '',
  status      TEXT NOT NULL DEFAULT 'open'
              CHECK (status IN ('open','in_progress','blocked','done','dropped')),
  priority    INTEGER NOT NULL DEFAULT 0,
  data        TEXT NOT NULL DEFAULT '{}',
  created_at  TEXT NOT NULL,
  updated_at  TEXT NOT NULL
);
CREATE INDEX idx_items_status ON items(status);

CREATE TABLE item_deps (
  item_id     INTEGER NOT NULL REFERENCES items(id),
  requires_id INTEGER NOT NULL REFERENCES items(id),
  PRIMARY KEY (item_id, requires_id)
);

CREATE TABLE item_events (
  id          INTEGER PRIMARY KEY,
  item_id     INTEGER NOT NULL REFERENCES items(id),
  at          TEXT NOT NULL,
  actor       TEXT NOT NULL,
  from_status TEXT,
  to_status   TEXT,
  note        TEXT
);
CREATE INDEX idx_events_item ON item_events(item_id);

CREATE TABLE item_refs (
  item_id  INTEGER NOT NULL REFERENCES items(id),
  ref_type TEXT NOT NULL CHECK (ref_type IN ('commit','record','file')),
  ref      TEXT NOT NULL,
  at       TEXT NOT NULL,
  PRIMARY KEY (item_id, ref_type, ref)
);
CREATE INDEX idx_refs_ref ON item_refs(ref);

-- Feedback events: folded into the blend's utility term at read time.
CREATE TABLE feedback (
  id        INTEGER PRIMARY KEY,
  entity_id TEXT NOT NULL,
  outcome   TEXT NOT NULL CHECK (outcome IN ('used','misleading','stale')),
  at        TEXT NOT NULL,
  actor     TEXT NOT NULL,
  note      TEXT
);
CREATE INDEX idx_feedback_entity ON feedback(entity_id);

-- Write-intent markers (DESIGN-v1 §8): recorded before a version's chunk
-- rows are appended, cleared in the same transaction that updates the
-- derived indexes. A leftover row identifies a crashed write's orphan
-- chunks exactly, so open/catch-up deletes them by version_id.
CREATE TABLE pending_writes (
  version_id TEXT PRIMARY KEY,
  entity_id  TEXT NOT NULL,
  at         TEXT NOT NULL
);

-- Migration-written, durable (NOT derivable from v1 data): v0 record ids
-- that collapsed into an entity; ref resolution falls back to this.
CREATE TABLE aliases (
  old_id    TEXT PRIMARY KEY,
  entity_id TEXT NOT NULL
);

-- DERIVED (rebuildable by scanning knowledge.lance — never authoritative):
CREATE TABLE shadow (
  entity_id          TEXT PRIMARY KEY,
  current_version_id TEXT NOT NULL,
  current_rev        INTEGER NOT NULL,
  tombstoned         INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE link_index (
  from_entity TEXT NOT NULL,
  rel         TEXT NOT NULL,
  to_ref      TEXT NOT NULL,
  PRIMARY KEY (from_entity, rel, to_ref)
);
CREATE INDEX idx_link_to ON link_index(to_ref);
"#;

/// Global catalog.sqlite: strictly an index over partition manifests.
const CATALOG_DDL: &str = r#"
CREATE TABLE brains (
  name         TEXT PRIMARY KEY,
  path         TEXT NOT NULL,
  description  TEXT NOT NULL DEFAULT '',
  scope        TEXT NOT NULL,
  parent       TEXT,
  pinned       INTEGER NOT NULL DEFAULT 0,
  model        TEXT NOT NULL,
  model_dim    INTEGER NOT NULL,
  record_count INTEGER NOT NULL DEFAULT 0,
  item_count   INTEGER NOT NULL DEFAULT 0,
  last_scan_at TEXT NOT NULL
);

CREATE TABLE meta (
  key   TEXT PRIMARY KEY,
  value TEXT NOT NULL
);
"#;

/// Connection-level pragmas, applied on every open (they are not persistent
/// except journal_mode). WAL keeps readers lock-free against the single
/// writer; NORMAL synchronous is durable-enough under WAL (a crash loses at
/// most the tail the app hasn't synced, never consistency).
fn apply_pragmas(conn: &Connection) -> Result<()> {
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    conn.pragma_update(None, "busy_timeout", 5_000)?;
    Ok(())
}

fn user_version(conn: &Connection) -> Result<i32> {
    Ok(conn.query_row("PRAGMA user_version", [], |r| r.get(0))?)
}

/// Shared version-gate. The user_version read happens BEFORE any pragma so
/// the check itself never mutates a foreign database (`journal_mode = WAL`
/// would). `create_if_empty` distinguishes the create path (version 0 gets
/// the full DDL, transactionally — a crash mid-init rolls back to an empty
/// database instead of stranding half a schema under user_version 0) from
/// the open path (version 0 means "not one of ours": refused untouched).
fn ensure(
    conn: &Connection,
    path: &str,
    ddl: &str,
    supported: i32,
    create_if_empty: bool,
) -> Result<()> {
    let found = user_version(conn)?;
    match found {
        0 if create_if_empty => {
            apply_pragmas(conn)?;
            conn.execute_batch(&format!(
                "BEGIN;\n{ddl}\nPRAGMA user_version = {supported};\nCOMMIT;"
            ))?;
            Ok(())
        }
        0 => Err(StoreError::NotAPartition(path.to_string())),
        v if v == supported => apply_pragmas(conn),
        v if v > supported => Err(StoreError::SchemaTooNew {
            path: path.to_string(),
            found: v,
            supported,
        }),
        // Future stepwise migrations (1 -> 2, ...) land here, on an
        // explicit migration path — never as a side effect of open.
        v => unreachable!("no migration path from schema v{v}"),
    }
}

/// Create-path initialization: builds the full schema on a fresh database.
pub fn init_state(conn: &Connection, path: &str) -> Result<()> {
    ensure(conn, path, STATE_DDL, STATE_SCHEMA_VERSION, true)
}

/// Open-path validation: never mutates. An uninitialized or foreign
/// database (user_version 0) is refused as not-a-partition, untouched.
pub fn check_state(conn: &Connection, path: &str) -> Result<()> {
    ensure(conn, path, STATE_DDL, STATE_SCHEMA_VERSION, false)
}

/// The catalog is create-or-open: it lives at a fixed path under the
/// braind home and is derived data (rebuildable by rescan), so
/// initializing an empty file there is always correct.
pub fn init_catalog(conn: &Connection, path: &str) -> Result<()> {
    ensure(conn, path, CATALOG_DDL, CATALOG_SCHEMA_VERSION, true)
}
