//! SQLite DDL + versioned migration for both databases (DESIGN-v1 §6, §7).
//!
//! Migration protocol: `PRAGMA user_version` holds the schema version.
//! Version 0 (fresh database) gets the full DDL; a version newer than this
//! build supports is refused loudly (never silently reinterpreted); future
//! versions add stepwise `ALTER` migrations here.

use rusqlite::Connection;

use crate::error::{Result, StoreError};

pub const STATE_SCHEMA_VERSION: i32 = 4;
pub const CATALOG_SCHEMA_VERSION: i32 = 1;

/// SQLite `application_id` magics: ownership markers checked read-only
/// BEFORE any pragma touches an opened database, so a foreign file that
/// happens to share our `user_version` is refused untouched ("BND1" /
/// "BNDC" as big-endian ASCII).
pub const STATE_APP_ID: i32 = 0x424E4431;
pub const CATALOG_APP_ID: i32 = 0x424E4443;

/// Stepwise migrations: `STATE_MIGRATIONS[v - 1]` upgrades an owned
/// partition from version `v` to `v + 1`, transactionally, on open.
// Migrations are IDEMPOTENT (IF NOT EXISTS): pre-release v1 partitions
// exist in two shapes (with and without pending_writes), and a re-run
// after a mid-migration crash must converge, not fail.
const STATE_MIGRATIONS: &[&str] = &[
    // 1 -> 2: pending_writes write-intent markers (DESIGN-v1 §8).
    "CREATE TABLE IF NOT EXISTS pending_writes (
      version_id TEXT PRIMARY KEY,
      entity_id  TEXT NOT NULL,
      at         TEXT NOT NULL
    );",
    // 2 -> 3: topic_index (topic-neighbor leads). Derived data: create
    // empty and clear the freshness stamp — the next heal() rebuilds all
    // derived indexes from the records scan, filling it.
    "CREATE TABLE IF NOT EXISTS topic_index (
      topic     TEXT NOT NULL,
      entity_id TEXT NOT NULL,
      PRIMARY KEY (topic, entity_id)
    );
    CREATE INDEX IF NOT EXISTS idx_topic_entity ON topic_index(entity_id);
    DELETE FROM manifest WHERE key = 'lance_version';",
    // 3 -> 4: durable hard-forget intents, consumed by compaction.
    "CREATE TABLE IF NOT EXISTS pending_hard_forgets (
      entity_id TEXT PRIMARY KEY,
      at        TEXT NOT NULL
    );",
];
const CATALOG_MIGRATIONS: &[&str] = &[];

/// Legacy-v1 signature tables — the read-only ownership proof for
/// partitions that predate the application_id stamp.
const STATE_SIGNATURE: &[&str] = &["manifest", "shadow", "items"];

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

-- Durable hard-forget intents (§8): a `forget {hard: true}` records the
-- request here; compaction consumes it with the physical drop.
CREATE TABLE pending_hard_forgets (
  entity_id TEXT PRIMARY KEY,
  at        TEXT NOT NULL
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

CREATE TABLE topic_index (
  topic     TEXT NOT NULL,
  entity_id TEXT NOT NULL,
  PRIMARY KEY (topic, entity_id)
);
CREATE INDEX idx_topic_entity ON topic_index(entity_id);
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

/// Shared version-and-ownership gate. Both the `user_version` and the
/// `application_id` reads happen BEFORE any pragma, so a foreign database
/// — uninitialized OR colliding on version — is refused untouched
/// (`journal_mode = WAL` would persistently mutate it). `create_if_empty`
/// distinguishes the create path (version 0 gets the full DDL + ownership
/// stamp, transactionally — a crash mid-init rolls back to an empty
/// database instead of stranding half a schema) from the open path
/// (version 0 means "not one of ours"). Owned partitions BEHIND the
/// supported version are migrated forward stepwise and transactionally —
/// the one deliberate mutation open performs, gated on proven ownership.
/// Read-only schema signature: all named tables present in sqlite_master.
fn tables_present(conn: &Connection, tables: &[&str]) -> Result<bool> {
    let placeholders = vec!["?"; tables.len()].join(", ");
    let sql = format!(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name IN ({placeholders})"
    );
    let count: i64 = conn.query_row(&sql, rusqlite::params_from_iter(tables.iter()), |r| {
        r.get(0)
    })?;
    Ok(count as usize == tables.len())
}

/// Everything that defines one of our database kinds.
struct DbSpec {
    ddl: &'static str,
    migrations: &'static [&'static str],
    supported: i32,
    app_id: i32,
    legacy_signature: Option<&'static [&'static str]>,
}

const STATE_SPEC: DbSpec = DbSpec {
    ddl: STATE_DDL,
    migrations: STATE_MIGRATIONS,
    supported: STATE_SCHEMA_VERSION,
    app_id: STATE_APP_ID,
    legacy_signature: Some(STATE_SIGNATURE),
};

const CATALOG_SPEC: DbSpec = DbSpec {
    ddl: CATALOG_DDL,
    migrations: CATALOG_MIGRATIONS,
    supported: CATALOG_SCHEMA_VERSION,
    app_id: CATALOG_APP_ID,
    legacy_signature: None,
};

fn ensure(conn: &Connection, path: &str, spec: &DbSpec, create_if_empty: bool) -> Result<()> {
    let DbSpec {
        ddl,
        migrations,
        supported,
        app_id,
        legacy_signature,
    } = *spec;
    let found = user_version(conn)?;
    if found == 0 {
        if !create_if_empty {
            return Err(StoreError::NotAPartition(path.to_string()));
        }
        apply_pragmas(conn)?;
        conn.execute_batch(&format!(
            "BEGIN;\n{ddl}\nPRAGMA application_id = {app_id};\nPRAGMA user_version = {supported};\nCOMMIT;"
        ))?;
        return Ok(());
    }
    if found > supported {
        return Err(StoreError::SchemaTooNew {
            path: path.to_string(),
            found,
            supported,
        });
    }
    let actual_app: i32 = conn.query_row("PRAGMA application_id", [], |r| r.get(0))?;
    // Pre-release v1 STATE partitions predate the ownership stamp
    // (app_id 0); their migration stamps it. The escape is gated on a
    // read-only schema-signature check so an arbitrary foreign SQLite
    // file with user_version = 1 never qualifies, and it exists only
    // where a legacy shape exists (no catalog escape). Remove at release.
    let legacy_v1 = found == 1
        && actual_app == 0
        && match legacy_signature {
            Some(tables) => tables_present(conn, tables)?,
            None => false,
        };
    if actual_app != app_id && !legacy_v1 {
        return Err(StoreError::NotAPartition(path.to_string()));
    }
    apply_pragmas(conn)?;
    for v in found..supported {
        let step = migrations[(v - 1) as usize];
        conn.execute_batch(&format!(
            "BEGIN;\n{step}\nPRAGMA application_id = {app_id};\nPRAGMA user_version = {};\nCOMMIT;",
            v + 1
        ))?;
    }
    Ok(())
}

/// Create-path initialization: builds the full schema on a fresh database.
pub fn init_state(conn: &Connection, path: &str) -> Result<()> {
    ensure(conn, path, &STATE_SPEC, true)
}

/// Open-path validation: never initializes, and refuses foreign databases
/// untouched (version and ownership checked before any pragma). Owned
/// partitions behind the current version are migrated forward.
pub fn check_state(conn: &Connection, path: &str) -> Result<()> {
    ensure(conn, path, &STATE_SPEC, false)
}

/// The catalog is create-or-open: it lives at a fixed path under the
/// braind home and is derived data (rebuildable by rescan), so
/// initializing an empty file there is always correct.
pub fn init_catalog(conn: &Connection, path: &str) -> Result<()> {
    ensure(conn, path, &CATALOG_SPEC, true)
}
