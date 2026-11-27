//! SQLite DDL + versioned migration for both databases (DESIGN-v1 §6, §7).
//!
//! Migration protocol: `PRAGMA user_version` holds the schema version.
//! Version 0 (fresh database) gets the full DDL; a version newer than this
//! build supports is refused loudly (never silently reinterpreted); future
//! versions add stepwise `ALTER` migrations here.

use rusqlite::Connection;

use crate::error::{Result, StoreError};

/// Bumped whenever the DDL changes. Pre-launch there is no migration:
/// an owned partition behind this version is refused (SchemaBehind) and
/// recreated, never silently reinterpreted.
pub const STATE_SCHEMA_VERSION: i32 = 4;
pub const CATALOG_SCHEMA_VERSION: i32 = 2;

/// SQLite `application_id` magics: ownership markers checked read-only
/// BEFORE any pragma touches an opened database, so a foreign file that
/// happens to share our `user_version` is refused untouched ("BND1" /
/// "BNDC" as big-endian ASCII).
pub const STATE_APP_ID: i32 = 0x424E4431;
pub const CATALOG_APP_ID: i32 = 0x424E4443;

/// Stepwise migrations: `MIGRATIONS[v - 1]` upgrades an owned database
/// from version `v` to `v + 1`, transactionally, on open; `None` is a step
/// no migration covers (the pre-launch history was collapsed into one
/// DDL), so a database that far behind is refused, never reinterpreted.
const STATE_MIGRATIONS: &[Option<&str>] = &[
    None,
    // v2 → v3: link_index carries the cited chunk span (§8.5). The table
    // is DERIVED, so it is recreated empty and the index stamp cleared:
    // the next open's heal rebuilds it from the records.
    Some(
        "DROP TABLE link_index;
         CREATE TABLE link_index (
           from_entity TEXT NOT NULL,
           rel         TEXT NOT NULL,
           to_ref      TEXT NOT NULL,
           span_start  INTEGER NOT NULL DEFAULT -1,
           span_end    INTEGER NOT NULL DEFAULT -1,
           PRIMARY KEY (from_entity, rel, to_ref, span_start, span_end)
         );
         CREATE INDEX idx_link_to ON link_index(to_ref);
         DELETE FROM manifest WHERE key = 'index_format';",
    ),
    // v3 → v4: the space event log (bus tables) joins the exact plane.
    Some(BUS_DDL),
];
const CATALOG_MIGRATIONS: &[Option<&str>] = &[None];

/// The space event log (state schema v4): events live in the SPACE
/// brain's own state.sqlite — the partition is the source. `seq` is the
/// per-source position; `event_id` is the caller-supplied stable ULID;
/// `source_event_id` is the outbox idempotency key (owned by E3). The
/// class list is CLOSED. `recipient_agent_id` is inbox routing only,
/// never confidentiality. Topics are tags in the ONE namespace; the
/// space brain name itself is implicit, never a tag row. These tables
/// are exact-plane state: they are NEVER projected into the semantic
/// plane (no `projection_texts` entry, no `events` collection).
/// `IF NOT EXISTS` throughout: this one text serves both fresh init
/// and the v3→v4 migration step, and re-running it must be harmless.
const BUS_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS bus_events (
  seq                INTEGER PRIMARY KEY AUTOINCREMENT,
  event_id           TEXT UNIQUE NOT NULL,
  source_event_id    TEXT UNIQUE,
  class              TEXT NOT NULL
                     CHECK (class IN ('chat','blocker','owner_question','delegation','completion','presence_delta')),
  agent_id           TEXT,
  recipient_agent_id TEXT,
  item_id            INTEGER REFERENCES items(id),
  reply_to           TEXT,
  body               TEXT NOT NULL,
  created_at         TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_bus_class_seq ON bus_events(class, seq);
CREATE INDEX IF NOT EXISTS idx_bus_recipient_seq ON bus_events(recipient_agent_id, seq);
CREATE INDEX IF NOT EXISTS idx_bus_item ON bus_events(item_id);

CREATE TABLE IF NOT EXISTS bus_events_archive (
  seq                INTEGER PRIMARY KEY,
  event_id           TEXT UNIQUE NOT NULL,
  source_event_id    TEXT UNIQUE,
  class              TEXT NOT NULL
                     CHECK (class IN ('chat','blocker','owner_question','delegation','completion','presence_delta')),
  agent_id           TEXT,
  recipient_agent_id TEXT,
  item_id            INTEGER REFERENCES items(id),
  reply_to           TEXT,
  body               TEXT NOT NULL,
  created_at         TEXT NOT NULL,
  archived_at        TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS bus_event_tags (
  event_id TEXT NOT NULL,
  tag      TEXT NOT NULL,
  PRIMARY KEY (event_id, tag)
);

CREATE TABLE IF NOT EXISTS bus_acks (
  event_id TEXT NOT NULL,
  agent_id TEXT NOT NULL,
  state    TEXT NOT NULL CHECK (state IN ('presented','read')),
  at       TEXT NOT NULL,
  PRIMARY KEY (event_id, agent_id, state)
);

-- Schema only here; outbox semantics belong to E3.
CREATE TABLE IF NOT EXISTS bus_outbox (
  source_event_id    TEXT PRIMARY KEY,
  target_brain       TEXT NOT NULL,
  class              TEXT NOT NULL
                     CHECK (class IN ('chat','blocker','owner_question','delegation','completion','presence_delta')),
  payload_json       TEXT NOT NULL,
  created_at         TEXT NOT NULL,
  published_event_id TEXT,
  published_at       TEXT
);
"#;

/// Per-brain state.sqlite: the exact plane plus derived indexes.
/// (`BUS_DDL` is appended at init — see `STATE_SPEC` — so the fresh
/// schema and the v3→v4 migration execute the very same text.)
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

-- COLLECTIONS (§6): declared-schema JSON documents — exact state that is
-- not a task. Declared `indexed` fields get expression indexes at
-- declare time; `project` fields feed the row projection.
CREATE TABLE collections (
  name        TEXT PRIMARY KEY,
  schema      TEXT NOT NULL,
  description TEXT NOT NULL DEFAULT '',
  created_at  TEXT NOT NULL
);
CREATE TABLE documents (
  collection  TEXT NOT NULL REFERENCES collections(name),
  key         TEXT NOT NULL,
  body        TEXT NOT NULL,
  created_at  TEXT NOT NULL,
  updated_at  TEXT NOT NULL,
  PRIMARY KEY (collection, key)
);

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

-- span_start/span_end: the cited chunk span of a chunk-range citation
-- (§8.5), -1/-1 for every other edge.
CREATE TABLE link_index (
  from_entity TEXT NOT NULL,
  rel         TEXT NOT NULL,
  to_ref      TEXT NOT NULL,
  span_start  INTEGER NOT NULL DEFAULT -1,
  span_end    INTEGER NOT NULL DEFAULT -1,
  PRIMARY KEY (from_entity, rel, to_ref, span_start, span_end)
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
  name         TEXT PRIMARY KEY,           -- local hierarchical path (plan/foo)
  path         TEXT NOT NULL,
  description  TEXT NOT NULL DEFAULT '',
  origin_user  TEXT NOT NULL,              -- canonical name = origin_user/origin_host/name
  origin_host  TEXT NOT NULL,
  parent       TEXT,                       -- the name one level up, if any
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
/// Everything that defines one of our database kinds.
struct DbSpec {
    ddl: &'static [&'static str],
    migrations: &'static [Option<&'static str>],
    supported: i32,
    app_id: i32,
}

const STATE_SPEC: DbSpec = DbSpec {
    ddl: &[STATE_DDL, BUS_DDL],
    migrations: STATE_MIGRATIONS,
    supported: STATE_SCHEMA_VERSION,
    app_id: STATE_APP_ID,
};

const CATALOG_SPEC: DbSpec = DbSpec {
    ddl: &[CATALOG_DDL],
    migrations: CATALOG_MIGRATIONS,
    supported: CATALOG_SCHEMA_VERSION,
    app_id: CATALOG_APP_ID,
};

fn ensure(conn: &Connection, path: &str, spec: &DbSpec, create_if_empty: bool) -> Result<()> {
    let DbSpec {
        ddl: ddl_parts,
        migrations,
        supported,
        app_id,
    } = *spec;
    let ddl = ddl_parts.join("\n");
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
    if actual_app != app_id {
        return Err(StoreError::NotAPartition(path.to_string()));
    }
    // An owned database behind the build with no migration covering the
    // gap is refused loudly rather than reinterpreted; derived databases
    // (the catalog) rebuild on this error, authoritative ones never do.
    let steps: Option<Vec<&str>> = (found..supported)
        .map(|v| migrations.get((v - 1) as usize).copied().flatten())
        .collect();
    let Some(steps) = steps else {
        return Err(StoreError::SchemaBehind {
            path: path.to_string(),
            found,
            supported,
        });
    };
    apply_pragmas(conn)?;
    for (v, step) in (found..supported).zip(steps) {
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
