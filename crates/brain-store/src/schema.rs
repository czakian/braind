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
pub const STATE_SCHEMA_VERSION: i32 = 11;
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
        "DROP TABLE main.link_index;
         CREATE TABLE main.link_index (
           from_entity TEXT NOT NULL,
           rel         TEXT NOT NULL,
           to_ref      TEXT NOT NULL,
           span_start  INTEGER NOT NULL DEFAULT -1,
           span_end    INTEGER NOT NULL DEFAULT -1,
           PRIMARY KEY (from_entity, rel, to_ref, span_start, span_end)
         );
         CREATE INDEX main.idx_link_to ON link_index(to_ref);
         DELETE FROM main.manifest WHERE key = 'index_format';",
    ),
    // v3 → v4: the space event log (bus tables) joins the exact plane.
    Some(BUS_DDL),
    // v4 → v5 (E3 review): the publisher's unpublished scan is an
    // index search, never a walk over all published history.
    Some(OUTBOX_INDEX_DDL),
    // v5 → v6 (D1 docket): items gains the claim/proposal columns and
    // the widened status CHECK ('awaiting_review') by table rebuild,
    // plus the checklist and blocker tables.
    Some(DOCKET_DDL),
    // v6 → v7 (M2 pin-as-decision): the crash-pairing row that binds
    // one bus event to the ONE decision record minted from it. (The
    // M2 spec called this step "v6, sequenced after D1 v5", written
    // before D1's docket took v6; v7 is simply "after v6" — the
    // stepwise stack is what the migration tests assert.)
    Some(PINS_DDL),
    // v7 → v8 (9605 turn-2 F1): the durable record that a live
    // version qualified for a bus emission while current.
    Some(PENDING_EMISSIONS_DDL),
    // v8 → v9 (9605 turn-3 F3): per-event admission accounting —
    // the rate windows charge when an event was ADMITTED to the
    // log, never its (possibly long-delayed) source timestamp.
    Some(ADMISSIONS_DDL),
    // v9 → v10 (9605 turn-5 F2): a write intent records whether
    // its version was ever PROVEN to owe a bus emission, so the
    // backlog can tell a qualified completion from an ordinary
    // in-flight or never-published intent.
    Some(QUALIFIED_INTENTS_DDL),
    // v10 → v11: index admission windows, archive sweep timestamps,
    // and per-agent ack lookups so rate checks, retention sweeps,
    // and checkpoint seeding never full-scan live or archived logs.
    Some(BUS_QUERY_INDEX_DDL),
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
/// NO `IF NOT EXISTS`: this one text serves fresh init (empty database)
/// and the v3→v4 migration, and a genuine v3 database has no bus
/// objects at all — a pre-existing one is foreign to that schema, so
/// creation failing loudly (and the migration transaction rolling
/// back at v3) is the correct answer, never absorb-and-stamp.
/// Every object is `main`-qualified: `check_state` runs on a borrowed
/// connection, and same-named TEMP tables must never shadow the
/// durable reads/writes (the manifest stamp in `ensure` is qualified
/// the same way).
const BUS_DDL: &str = r#"
CREATE TABLE main.bus_events (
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
CREATE INDEX main.idx_bus_class_seq ON bus_events(class, seq);
CREATE INDEX main.idx_bus_recipient_seq ON bus_events(recipient_agent_id, seq);
CREATE INDEX main.idx_bus_item ON bus_events(item_id);

CREATE TABLE main.bus_events_archive (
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

CREATE TABLE main.bus_event_tags (
  event_id TEXT NOT NULL,
  tag      TEXT NOT NULL,
  PRIMARY KEY (event_id, tag)
);

CREATE TABLE main.bus_acks (
  event_id TEXT NOT NULL,
  agent_id TEXT NOT NULL,
  state    TEXT NOT NULL CHECK (state IN ('presented','read')),
  at       TEXT NOT NULL,
  PRIMARY KEY (event_id, agent_id, state)
);

-- Schema only here; outbox semantics belong to E3.
CREATE TABLE main.bus_outbox (
  source_event_id    TEXT PRIMARY KEY NOT NULL,
  target_brain       TEXT NOT NULL,
  class              TEXT NOT NULL
                     CHECK (class IN ('chat','blocker','owner_question','delegation','completion','presence_delta')),
  payload_json       TEXT NOT NULL,
  created_at         TEXT NOT NULL,
  published_event_id TEXT,
  published_at       TEXT
);

-- Pointer ownership is forever: a pre-v4 `events` collection's
-- document keys already spell citations (`space:events:<key>`), so
-- the bus must never take one over — not even after the document is
-- deleted (the citation outlives the row). This table durably
-- records every key a grandfathered `events` document has owned:
-- seeded here from the documents present at migration (a fresh
-- database has none), extended by `Collections::put`. Deleting a
-- document never releases its key; recreating it is always allowed.
-- The key is indexed under the lookup's own collation (NOCASE, so a
-- lowercase legacy key owns its canonical-case spelling): the bus
-- consults this table on every append, and the lookup must be an
-- index SEARCH, never a scan over every key ever retained.
CREATE TABLE main.bus_legacy_keys (
  key TEXT PRIMARY KEY COLLATE NOCASE
);
INSERT OR IGNORE INTO main.bus_legacy_keys (key)
  SELECT key FROM main.documents WHERE collection = 'events';
"#;

/// The outbox publisher's scan index (state schema v5): a partial
/// index over unpublished rows in drain order, so routine dispatch
/// never scans published history. `IF NOT EXISTS` because this one
/// text serves fresh init, the v4→v5 step, and a v3 database walking
/// both steps in one open.
const OUTBOX_INDEX_DDL: &str = "CREATE INDEX IF NOT EXISTS main.idx_bus_outbox_unpublished \
    ON bus_outbox(created_at, source_event_id) WHERE published_event_id IS NULL;";

/// The docket (state schema v6, D1): claim/lease/proposal state on
/// the ledger row itself — the daemon transition table
/// (`Ledger::transition`) is its ONLY writer. Epochs are concurrency
/// integrity (a stale claim's proposal can never bind), never
/// authorization: braind is trusted-local and these columns carry no
/// identity check. `awaiting_review` joins the CLOSED status list;
/// widening a CHECK means rebuilding `items`, preserving ids so
/// deps/events/refs/bus rows keep resolving. The rebuild runs
/// under `ensure`'s foreign-keys-OFF migration
/// window with `foreign_key_check` before commit (SQLite's
/// documented table-rebuild procedure; with FK on, the old table's
/// implicit DELETE records a deferred violation the new table can
/// never cure). `legacy_alter_table` keeps the final rename from
/// rewriting the child tables' literal `REFERENCES items`
/// spellings. One text serves fresh init (STATE_DDL still spells
/// the pre-v6 `items`) and the v5→v6 step, like `BUS_DDL`. All
/// objects are `main`-qualified for the same TEMP-shadow reason.
const DOCKET_DDL: &str = r#"
PRAGMA legacy_alter_table = ON;
CREATE TABLE main.items_v6 (
  id                         INTEGER PRIMARY KEY,
  item_type                  TEXT NOT NULL,
  title                      TEXT NOT NULL,
  description                TEXT NOT NULL DEFAULT '',
  status                     TEXT NOT NULL DEFAULT 'open'
                             CHECK (status IN ('open','in_progress','blocked','awaiting_review','done','dropped')),
  priority                   INTEGER NOT NULL DEFAULT 0,
  data                       TEXT NOT NULL DEFAULT '{}',
  created_at                 TEXT NOT NULL,
  updated_at                 TEXT NOT NULL,
  claim_agent_id             TEXT,
  claim_epoch                INTEGER NOT NULL DEFAULT 0,
  lease_until                TEXT,
  mode                       TEXT CHECK (mode IN ('read','ask','edit')),
  gate_agent_id              TEXT,
  worktree                   TEXT,
  hop_count                  INTEGER NOT NULL DEFAULT 0,
  proposal_epoch             INTEGER,
  proposal_evidence_json     TEXT,
  proposal_checklist_digest  TEXT
);
INSERT INTO main.items_v6
  (id, item_type, title, description, status, priority, data, created_at, updated_at)
  SELECT id, item_type, title, description, status, priority, data, created_at, updated_at
  FROM main.items;
DROP TABLE main.items;
ALTER TABLE main.items_v6 RENAME TO items;
CREATE INDEX main.idx_items_status ON items(status);
PRAGMA legacy_alter_table = OFF;

CREATE TABLE main.item_checklist (
  item_id    INTEGER NOT NULL REFERENCES items(id),
  idx        INTEGER NOT NULL,
  text       TEXT NOT NULL,
  done       INTEGER NOT NULL DEFAULT 0,
  updated_at TEXT NOT NULL,
  PRIMARY KEY (item_id, idx)
);

CREATE TABLE main.item_blockers (
  item_id  INTEGER NOT NULL REFERENCES items(id),
  event_id TEXT NOT NULL,
  resolved INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (item_id, event_id)
);
"#;

/// Pin-as-decision (state schema v7, M2): the durable pairing
/// between a bus event and the ONE decision record a pin mints from
/// it. The row is written BEFORE the knowledge publish, carrying the
/// pre-minted `decision_entity`: a crash in between leaves a
/// discoverable half-pin that a pin retry completes with that same
/// entity — never a second decision. There is deliberately no
/// unpin: a decision later forgotten by the ordinary verbs leaves
/// its pin row dangling, and following it fails LOUDLY (accepted v1
/// limit). One text serves fresh init and the v6→v7 step, like
/// `BUS_DDL`; `main`-qualified for the same TEMP-shadow reason.
const PINS_DDL: &str = r#"
CREATE TABLE main.bus_pins (
  event_id        TEXT PRIMARY KEY,
  decision_brain  TEXT NOT NULL,
  decision_entity TEXT NOT NULL,
  pinned_by       TEXT,
  at              TEXT NOT NULL
);
"#;

/// Pending bus emissions (state schema v8, 9605 turn-2 F1): one
/// row per knowledge version that QUALIFIED for an E3 outbox emit
/// (tagged, non-tombstone, became current) whose outbox insert
/// has not landed yet. Written in `finish_publish`'s transaction
/// BEFORE the emit is attempted and deleted in the transaction
/// that lands it, so a failure that keeps the version's
/// `pending_writes` intent also keeps the proof that it was
/// current when its learn succeeded — a later revision or
/// tombstone can then never erase the completion it is still
/// owed, and heal replays the obligation by version id rather
/// than re-deriving it from whoever is current now. One text
/// serves fresh init and the v7→v8 step, like `BUS_DDL`;
/// `main`-qualified for the same TEMP-shadow reason.
const PENDING_EMISSIONS_DDL: &str = r#"
CREATE TABLE main.pending_emissions (
  version_id TEXT PRIMARY KEY,
  entity_id  TEXT NOT NULL,
  at         TEXT NOT NULL
);
"#;

/// Admission accounting (state schema v9, 9605 turn-3 F3): every
/// append stamps `admitted_at` — the admission clock the caller
/// supplied (delivery time for the outbox publisher) — in the
/// append transaction, next to the event's own `created_at`
/// (its source timestamp, preserved verbatim for identity and
/// dedupe). The E4 rate windows count `admitted_at`, so a target
/// that recovers and drains a long-delayed backlog is charged
/// for the drain as it happens and can never blow through both
/// caps in one minute on stale timestamps; a duplicate retry
/// writes no row and consumes no budget. Pre-v9 rows carry NULL
/// and count by `created_at` (their admission time was never
/// recorded — the only honest reading left). The archive sweep
/// carries the stamp over verbatim, so sweeping never refunds
/// budget. One text serves fresh init and the v8→v9 step, like
/// `BUS_DDL`; `main`-qualified for the same TEMP-shadow reason.
/// It is deliberately NOT folded into `BUS_DDL`: a v3 database
/// walking every step must meet each object exactly once.
const ADMISSIONS_DDL: &str = r#"
ALTER TABLE main.bus_events ADD COLUMN admitted_at TEXT;
ALTER TABLE main.bus_events_archive ADD COLUMN admitted_at TEXT;
"#;

/// Qualified write intents (state schema v10, 9605 turn-5 F2):
/// `pending_writes.bus_qualified` is stamped by `finish_publish`
/// in the transaction that folds a published version into the
/// derived indexes, BEFORE the pending_emissions obligation or
/// the outbox row is attempted — durable proof that THIS version
/// qualified for an E3 emission (tagged, non-tombstone, became
/// current) even when both of those later inserts fault. The
/// stamp is keyed by version, so it survives a later revision
/// superseding the version in `shadow`/`topic_index` (which
/// thereafter describe the successor, not this version). The
/// outbox backlog counts an intent as an owed bus event only
/// with this stamp, or with equivalent proof still visible in
/// `shadow`/`topic_index` for a current version (pre-v10
/// intents migrate unstamped): every learn writes an intent
/// before its appends, so a bare intent — an in-flight untagged
/// learn, a never-published orphan heal will clear — must never
/// read as undelivered bus traffic. One text serves fresh init
/// and the v9→v10 step, like `ADMISSIONS_DDL`; `main`-qualified
/// for the same TEMP-shadow reason.
const QUALIFIED_INTENTS_DDL: &str = r#"
ALTER TABLE main.pending_writes ADD COLUMN bus_qualified INTEGER NOT NULL DEFAULT 0;
"#;

/// Admission-window, retention-sweep, and per-agent ack indexes (state schema v11):
/// keeps `Bus::append*` rate-window counts, `archive_sweep`, and `seed_sent_presented`
/// indexed as live and archived event logs grow.
const BUS_QUERY_INDEX_DDL: &str = r#"
CREATE INDEX IF NOT EXISTS main.idx_bus_events_admitted
  ON bus_events(COALESCE(admitted_at, created_at));
CREATE INDEX IF NOT EXISTS main.idx_bus_archive_admitted
  ON bus_events_archive(COALESCE(admitted_at, created_at));
CREATE INDEX IF NOT EXISTS main.idx_bus_events_created
  ON bus_events(created_at);
CREATE INDEX IF NOT EXISTS main.idx_bus_acks_agent_state
  ON bus_acks(agent_id, state, event_id);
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
    conn.pragma_update(None, "busy_timeout", 5_000)?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        match conn.pragma_update(None, "journal_mode", "WAL") {
            Ok(()) => break,
            Err(rusqlite::Error::SqliteFailure(e, _))
                if e.code == rusqlite::ErrorCode::DatabaseBusy
                    && std::time::Instant::now() < deadline =>
            {
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            Err(e) => return Err(e.into()),
        }
    }
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    Ok(())
}

fn user_version(conn: &Connection) -> Result<i32> {
    Ok(conn.query_row("PRAGMA user_version", [], |r| r.get(0))?)
}

#[cfg(test)]
thread_local! {
    /// One-shot test seam (thread-local, mirroring registry.rs):
    /// fires in `ensure` just after the initial `user_version` read,
    /// so a test can deterministically interleave a second opener
    /// between this opener's version read and its migration lock.
    static AFTER_INITIAL_VERSION_HOOK: std::cell::RefCell<Option<Box<dyn FnMut()>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn run_after_initial_version_hook() {
    // Release the borrow before firing: the hook re-enters `ensure`
    // on this thread, which reaches this runner again.
    let hook = AFTER_INITIAL_VERSION_HOOK.with(|h| h.borrow_mut().take());
    if let Some(mut f) = hook {
        f();
    }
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
    /// State databases self-describe in a `manifest` table whose
    /// `schema_version` row must move WITH `user_version` in the
    /// migration transaction — fresh and upgraded partitions answer
    /// the same. The catalog has no manifest table.
    stamp_manifest: bool,
}

const STATE_SPEC: DbSpec = DbSpec {
    ddl: &[
        STATE_DDL,
        BUS_DDL,
        OUTBOX_INDEX_DDL,
        DOCKET_DDL,
        PINS_DDL,
        PENDING_EMISSIONS_DDL,
        ADMISSIONS_DDL,
        QUALIFIED_INTENTS_DDL,
        BUS_QUERY_INDEX_DDL,
    ],
    migrations: STATE_MIGRATIONS,
    supported: STATE_SCHEMA_VERSION,
    app_id: STATE_APP_ID,
    stamp_manifest: true,
};

const CATALOG_SPEC: DbSpec = DbSpec {
    ddl: &[CATALOG_DDL],
    migrations: CATALOG_MIGRATIONS,
    supported: CATALOG_SCHEMA_VERSION,
    app_id: CATALOG_APP_ID,
    stamp_manifest: false,
};

/// Run `f` inside a `BEGIN IMMEDIATE` transaction this call OWNS on
/// the caller's borrowed connection: commit on success, ROLLBACK on
/// any error, so a failure never strands an open transaction (and
/// its partial schema / write lock) on the caller. The write lock
/// also serializes concurrent openers: the loser blocks here, then
/// rereads the version inside `f` and accepts the winner's commit.
fn in_immediate_tx<T>(conn: &Connection, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
    conn.execute_batch("BEGIN IMMEDIATE")?;
    match f(conn) {
        Ok(value) => match conn.execute_batch("COMMIT") {
            Ok(()) => Ok(value),
            Err(e) => {
                let _ = conn.execute_batch("ROLLBACK");
                Err(e.into())
            }
        },
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(e)
        }
    }
}

fn application_id(conn: &Connection) -> Result<i32> {
    Ok(conn.query_row("PRAGMA application_id", [], |r| r.get(0))?)
}

/// The stepwise migration texts upgrading `found` to `supported`, or
/// `None` when some step has no migration (refused, never reinterpreted).
fn migration_steps<'a>(
    migrations: &'a [Option<&'a str>],
    found: i32,
    supported: i32,
) -> Option<Vec<&'a str>> {
    (found..supported)
        .map(|v| migrations.get((v - 1) as usize).copied().flatten())
        .collect()
}

fn ensure(conn: &Connection, path: &str, spec: &DbSpec, create_if_empty: bool) -> Result<()> {
    let DbSpec {
        ddl: ddl_parts,
        migrations,
        supported,
        app_id,
        stamp_manifest,
    } = *spec;
    let ddl = ddl_parts.join("\n");
    let found = user_version(conn)?;
    #[cfg(test)]
    run_after_initial_version_hook();
    // Pre-pragma gate on the initial read: refusals here leave a
    // foreign or uncovered database completely untouched.
    if found > supported {
        return Err(StoreError::SchemaTooNew {
            path: path.to_string(),
            found,
            supported,
        });
    }
    if found == 0 && !create_if_empty {
        return Err(StoreError::NotAPartition(path.to_string()));
    }
    if found != 0 && application_id(conn)? != app_id {
        return Err(StoreError::NotAPartition(path.to_string()));
    }
    if found == supported {
        apply_pragmas(conn)?;
        return Ok(());
    }
    // An owned database behind the build with no migration covering
    // the gap is refused loudly rather than reinterpreted; derived
    // databases (the catalog) rebuild on this error, authoritative
    // ones never do.
    if found != 0 && migration_steps(migrations, found, supported).is_none() {
        return Err(StoreError::SchemaBehind {
            path: path.to_string(),
            found,
            supported,
        });
    }
    apply_pragmas(conn)?;
    // Table-rebuild migrations (the v6 `items` widening) follow
    // SQLite's documented procedure: foreign keys OFF for the
    // duration — the pragma is a no-op inside a transaction, so it
    // is set here, BEFORE the BEGIN — and `foreign_key_check`
    // inside the transaction before commit proves the rebuild left
    // every reference resolving. Restored ON afterward either way.
    conn.pragma_update(None, "foreign_keys", "OFF")?;
    let result = in_immediate_tx(conn, |conn| {
        // Under the write lock, reread ownership and version: another
        // opener may have completed the upgrade between our initial
        // read and this lock. Accept its committed result; only a
        // database genuinely still behind runs the steps (so
        // conflicting objects at that version still refuse, and the
        // owned transaction above rolls the refusal back whole).
        let now = user_version(conn)?;
        if now != 0 && application_id(conn)? != app_id {
            return Err(StoreError::NotAPartition(path.to_string()));
        }
        if now == supported {
            return Ok(());
        }
        if now > supported {
            return Err(StoreError::SchemaTooNew {
                path: path.to_string(),
                found: now,
                supported,
            });
        }
        if now == 0 {
            if !create_if_empty {
                return Err(StoreError::NotAPartition(path.to_string()));
            }
            conn.execute_batch(&format!(
                "{ddl}\nPRAGMA application_id = {app_id};\nPRAGMA user_version = {supported};"
            ))?;
            return foreign_key_check(conn);
        }
        let Some(steps) = migration_steps(migrations, now, supported) else {
            return Err(StoreError::SchemaBehind {
                path: path.to_string(),
                found: now,
                supported,
            });
        };
        for (v, step) in (now..supported).zip(steps) {
            let manifest_stamp = if stamp_manifest {
                format!(
                    "INSERT INTO main.manifest (key, value) VALUES ('schema_version', '{}') \
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value;\n",
                    v + 1
                )
            } else {
                String::new()
            };
            conn.execute_batch(&format!(
                "{step}\n{manifest_stamp}PRAGMA application_id = {app_id};\nPRAGMA user_version = {};",
                v + 1
            ))?;
        }
        foreign_key_check(conn)
    });
    conn.pragma_update(None, "foreign_keys", "ON")?;
    result
}

/// Inside the migration transaction: every foreign key in the
/// rebuilt schema must still resolve, or the whole upgrade rolls
/// back and the database stays at its old version.
fn foreign_key_check(conn: &Connection) -> Result<()> {
    let violations: i64 =
        conn.query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |r| {
            r.get(0)
        })?;
    if violations == 0 {
        Ok(())
    } else {
        Err(StoreError::ForeignKeyCheckFailed(violations))
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A genuine v3 database: the historical state DDL only (no bus
    /// objects — they did not exist), stamped owned at user_version 3,
    /// with one manifest row and one ledger row to preserve.
    fn genuine_v3(dir: &std::path::Path) -> (Connection, String) {
        let path = dir.join("state.sqlite");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(STATE_DDL).unwrap();
        conn.pragma_update(None, "application_id", STATE_APP_ID)
            .unwrap();
        conn.pragma_update(None, "user_version", 3).unwrap();
        conn.execute(
            "INSERT INTO manifest (key, value) VALUES ('schema_version', '3')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO items (id, item_type, title, created_at, updated_at) \
             VALUES (1, 'task', 'survives', '2026-01-01', '2026-01-01')",
            [],
        )
        .unwrap();
        (conn, path.to_string_lossy().into_owned())
    }

    #[test]
    fn genuine_v3_migrates_to_current_and_stamps_the_manifest() {
        let dir = tempfile::tempdir().unwrap();
        let (conn, path) = genuine_v3(dir.path());
        check_state(&conn, &path).unwrap();
        assert_eq!(user_version(&conn).unwrap(), STATE_SCHEMA_VERSION);
        let manifest: String = conn
            .query_row(
                "SELECT value FROM manifest WHERE key = 'schema_version'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            manifest,
            STATE_SCHEMA_VERSION.to_string(),
            "manifest migrates with user_version"
        );
        let title: String = conn
            .query_row("SELECT title FROM items WHERE id = 1", [], |r| r.get(0))
            .unwrap();
        assert_eq!(title, "survives");
        let bus: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE name LIKE 'bus_%'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        // bus_events, _archive, _event_tags, _acks, _outbox,
        // _legacy_keys (v4) + bus_pins (v7, M2).
        assert_eq!(bus, 7);
    }

    // Fresh-review (1): a borrowed connection carrying TEMP tables
    // that shadow durable names must not redirect the migration:
    // the legacy-key seed reads main.documents into
    // main.bus_legacy_keys, the manifest stamp lands in
    // main.manifest, and every TEMP table stays untouched.
    #[test]
    fn temp_shadow_tables_do_not_redirect_the_v4_migration() {
        let dir = tempfile::tempdir().unwrap();
        let (conn, path) = genuine_v3(dir.path());
        const KEY: &str = "01M8D0000000000000000000E1";
        conn.execute_batch(
            "INSERT INTO collections (name, schema, created_at) \
             VALUES ('events', '{}', '2026-01-01');",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO documents (collection, key, body, created_at, updated_at) \
             VALUES ('events', ?1, '{}', '2026-01-01', '2026-01-01')",
            [KEY],
        )
        .unwrap();
        conn.execute_batch(
            "CREATE TEMP TABLE documents (collection TEXT, key TEXT); \
             INSERT INTO temp.documents VALUES ('events', 'DECOYKEY000000000000000000'); \
             CREATE TEMP TABLE manifest (key TEXT PRIMARY KEY, value TEXT); \
             INSERT INTO temp.manifest VALUES ('schema_version', 'temp-3'); \
             CREATE TEMP TABLE bus_legacy_keys (key TEXT PRIMARY KEY); \
             INSERT INTO temp.bus_legacy_keys VALUES ('temp-key');",
        )
        .unwrap();

        check_state(&conn, &path).unwrap();

        assert_eq!(user_version(&conn).unwrap(), STATE_SCHEMA_VERSION);
        let main_manifest: String = conn
            .query_row(
                "SELECT value FROM main.manifest WHERE key = 'schema_version'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            main_manifest,
            STATE_SCHEMA_VERSION.to_string(),
            "the stamp lands in main.manifest"
        );
        let temp_manifest: String = conn
            .query_row(
                "SELECT value FROM temp.manifest WHERE key = 'schema_version'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(temp_manifest, "temp-3", "TEMP manifest untouched");
        let main_keys: Vec<String> = {
            let mut stmt = conn
                .prepare("SELECT key FROM main.bus_legacy_keys ORDER BY key")
                .unwrap();
            let rows = stmt.query_map([], |r| r.get(0)).unwrap();
            rows.collect::<rusqlite::Result<_>>().unwrap()
        };
        assert_eq!(
            main_keys,
            [KEY],
            "the seed reads main.documents into main.bus_legacy_keys"
        );
        let temp_keys: Vec<String> = {
            let mut stmt = conn
                .prepare("SELECT key FROM temp.bus_legacy_keys ORDER BY key")
                .unwrap();
            let rows = stmt.query_map([], |r| r.get(0)).unwrap();
            rows.collect::<rusqlite::Result<_>>().unwrap()
        };
        assert_eq!(temp_keys, ["temp-key"], "TEMP legacy keys untouched");
        let temp_docs: i64 = conn
            .query_row("SELECT COUNT(*) FROM temp.documents", [], |r| r.get(0))
            .unwrap();
        assert_eq!(temp_docs, 1, "TEMP documents untouched");
    }

    fn schema_snapshot(conn: &Connection) -> Vec<(String, String, String)> {
        let mut stmt = conn
            .prepare(
                "SELECT type, name, COALESCE(sql, '') FROM sqlite_master \
                 ORDER BY type, name",
            )
            .unwrap();
        let rows = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap();
        rows.collect::<rusqlite::Result<_>>().unwrap()
    }

    // Review fix (5): a pre-existing bus object in a v3 database is
    // foreign to that schema — refuse, stay at v3, keep the ledger.
    // Turn-2 (1): the refusal owns its transaction on the BORROWED
    // connection — autocommit restored, the complete schema identical
    // to its pre-call state, and a second connection writes at once.
    #[test]
    fn incompatible_preexisting_bus_object_refuses_at_v3() {
        let dir = tempfile::tempdir().unwrap();
        let (conn, path) = genuine_v3(dir.path());
        conn.execute_batch("CREATE TABLE bus_acks (junk TEXT);")
            .unwrap();
        let before = schema_snapshot(&conn);
        assert!(conn.is_autocommit());
        assert!(
            check_state(&conn, &path).is_err(),
            "must not stamp an incompatible partial schema v4"
        );
        assert!(
            conn.is_autocommit(),
            "a failed migration must not strand its transaction on the caller"
        );
        assert_eq!(
            schema_snapshot(&conn),
            before,
            "rollback leaves the complete pre-call schema, no partial bus tables"
        );
        let second = Connection::open(&path).unwrap();
        second
            .execute(
                "INSERT INTO items (id, item_type, title, created_at, updated_at) \
                 VALUES (2, 'task', 'second writer', '2026-01-01', '2026-01-01')",
                [],
            )
            .expect("a second connection writes immediately after the refusal");
        assert_eq!(user_version(&conn).unwrap(), 3, "refusal leaves v3");
        let manifest: String = conn
            .query_row(
                "SELECT value FROM manifest WHERE key = 'schema_version'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(manifest, "3");
        let title: String = conn
            .query_row("SELECT title FROM items WHERE id = 1", [], |r| r.get(0))
            .unwrap();
        assert_eq!(title, "survives", "refusal preserves the ledger");
        let junk_cols: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('bus_acks')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            junk_cols, 1,
            "the foreign object is untouched, not absorbed"
        );
    }

    // Turn-2 (1): fresh init has the same rollback-on-error ownership
    // as migration — a conflicting pre-existing object in a version-0
    // file refuses with no partial schema left on the borrowed
    // connection and no lock held against a second writer.
    #[test]
    fn failed_fresh_init_rolls_back_on_the_borrowed_connection() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.sqlite");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch("CREATE TABLE bus_outbox (junk TEXT);")
            .unwrap();
        let before = schema_snapshot(&conn);
        let path_s = path.to_string_lossy().into_owned();
        assert!(init_state(&conn, &path_s).is_err());
        assert!(conn.is_autocommit(), "init failure restores autocommit");
        assert_eq!(user_version(&conn).unwrap(), 0);
        assert_eq!(
            schema_snapshot(&conn),
            before,
            "no partial fresh schema survives a refused init"
        );
        let second = Connection::open(&path).unwrap();
        second
            .execute("INSERT INTO bus_outbox (junk) VALUES ('writable')", [])
            .expect("a second connection writes immediately after the refusal");
    }

    // Turn-2 (2): two openers both read v3; the first commits v4 while
    // the second is between its version read and its migration lock.
    // The second must accept the completed upgrade instead of running
    // the strict DDL against a healthy v4 database.
    #[test]
    fn second_opener_accepts_a_migration_completed_under_it() {
        let dir = tempfile::tempdir().unwrap();
        let (first, path) = genuine_v3(dir.path());
        let second = Connection::open(&path).unwrap();
        let first_path = path.clone();
        AFTER_INITIAL_VERSION_HOOK.with(|h| {
            *h.borrow_mut() = Some(Box::new(move || {
                check_state(&first, &first_path).expect("first opener migrates v3 to current");
            }));
        });
        check_state(&second, &path)
            .expect("second opener accepts the version the first one committed");
        assert_eq!(user_version(&second).unwrap(), STATE_SCHEMA_VERSION);
        assert!(second.is_autocommit());
        let title: String = second
            .query_row("SELECT title FROM items WHERE id = 1", [], |r| r.get(0))
            .unwrap();
        assert_eq!(title, "survives");
    }

    // Review fix (8): the outbox idempotency key is a real key.
    #[test]
    fn outbox_source_event_id_is_not_null_and_unique() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.sqlite");
        let conn = Connection::open(&path).unwrap();
        init_state(&conn, &path.to_string_lossy()).unwrap();
        assert!(
            conn.execute(
                "INSERT INTO bus_outbox (target_brain, class, payload_json, created_at) \
                 VALUES ('b', 'chat', '{}', '2026-01-01')",
                [],
            )
            .is_err(),
            "an unkeyed outbox row must refuse"
        );
        conn.execute(
            "INSERT INTO bus_outbox (source_event_id, target_brain, class, payload_json, created_at) \
             VALUES ('src-1', 'b', 'chat', '{}', '2026-01-01')",
            [],
        )
        .unwrap();
        assert!(
            conn.execute(
                "INSERT INTO bus_outbox (source_event_id, target_brain, class, payload_json, created_at) \
                 VALUES ('src-1', 'b', 'chat', '{}', '2026-01-01')",
                [],
            )
            .is_err(),
            "a duplicate outbox key must refuse"
        );
    }

    // D1 (item 27): a genuine v5 database (pre-docket items shape)
    // migrates to current: items/deps/events/refs survive the items
    // table rebuild, claim columns default, status CHECK widens.
    #[test]
    fn genuine_v5_migrates_to_docket_schema() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.sqlite");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(STATE_DDL).unwrap();
        conn.execute_batch(BUS_DDL).unwrap();
        conn.execute_batch(OUTBOX_INDEX_DDL).unwrap();
        conn.pragma_update(None, "application_id", STATE_APP_ID)
            .unwrap();
        conn.pragma_update(None, "user_version", 5).unwrap();
        conn.execute_batch(
            "INSERT INTO manifest (key, value) VALUES ('schema_version', '5');
             INSERT INTO items (id, item_type, title, status, priority, data, created_at, updated_at)
               VALUES (1, 'task', 'parent', 'done', 3, '{\"k\":1}', '2026-01-01', '2026-01-01');
             INSERT INTO items (id, item_type, title, status, created_at, updated_at)
               VALUES (2, 'task', 'child', 'open', '2026-01-01', '2026-01-01');
             INSERT INTO item_deps (item_id, requires_id) VALUES (2, 1);
             INSERT INTO item_events (item_id, at, actor, from_status, to_status, note)
               VALUES (1, '2026-01-01', 't', NULL, 'open', 'created');
             INSERT INTO item_refs (item_id, ref_type, ref, at)
               VALUES (1, 'commit', 'abc', '2026-01-01');
             INSERT INTO bus_events (event_id, class, item_id, body, created_at)
               VALUES ('01M8DEVENT00000000000001', 'chat', 1, 'hi', '2026-01-01');",
        )
        .unwrap();
        // Pre-migration, the widened status does not exist yet.
        assert!(conn
            .execute(
                "UPDATE items SET status = 'awaiting_review' WHERE id = 2",
                []
            )
            .is_err());
        let path_s = path.to_string_lossy().into_owned();
        check_state(&conn, &path_s).unwrap();
        assert_eq!(user_version(&conn).unwrap(), STATE_SCHEMA_VERSION);
        // (STATE_SCHEMA_VERSION is 6 since the docket step landed;
        // bus::tests pins the literal on the open path.)
        let row: (String, String, i64, i64, Option<String>, i64) = conn
            .query_row(
                "SELECT title, status, priority, claim_epoch, claim_agent_id, hop_count \
                 FROM items WHERE id = 1",
                [],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(row, ("parent".into(), "done".into(), 3, 0, None, 0));
        let count = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
        assert_eq!(count("SELECT COUNT(*) FROM items"), 2);
        assert_eq!(count("SELECT COUNT(*) FROM item_deps"), 1);
        assert_eq!(count("SELECT COUNT(*) FROM item_events"), 1);
        assert_eq!(count("SELECT COUNT(*) FROM item_refs"), 1);
        assert_eq!(
            count("SELECT COUNT(*) FROM bus_events WHERE item_id = 1"),
            1,
            "bus FK to the rebuilt items table still resolves"
        );
        assert_eq!(count("SELECT COUNT(*) FROM item_checklist"), 0);
        assert_eq!(count("SELECT COUNT(*) FROM item_blockers"), 0);
        // The widened CHECK + mode CHECK now hold.
        conn.execute(
            "UPDATE items SET status = 'awaiting_review', mode = 'edit' WHERE id = 2",
            [],
        )
        .unwrap();
        assert!(conn
            .execute("UPDATE items SET mode = 'write' WHERE id = 2", [])
            .is_err());
        // Foreign keys still enforced after the rebuild.
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        assert!(conn
            .execute(
                "INSERT INTO item_deps (item_id, requires_id) VALUES (2, 999)",
                []
            )
            .is_err());
        // The same open also walks v6 → v7: pins arrive empty.
        assert_eq!(count("SELECT COUNT(*) FROM bus_pins"), 0);
    }

    // M2 (item 41): a genuine v6 database (docket shape, no pins)
    // migrates to current with pins empty and rows intact. (The M2
    // spec's "(e) v5->v6 fixture" was written before D1 took v6;
    // this is that fixture at the actual step.)
    #[test]
    fn genuine_v6_migrates_to_pins_schema() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.sqlite");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(STATE_DDL).unwrap();
        conn.execute_batch(BUS_DDL).unwrap();
        conn.execute_batch(OUTBOX_INDEX_DDL).unwrap();
        conn.execute_batch(DOCKET_DDL).unwrap();
        conn.pragma_update(None, "application_id", STATE_APP_ID)
            .unwrap();
        conn.pragma_update(None, "user_version", 6).unwrap();
        conn.execute_batch(
            "INSERT INTO manifest (key, value) VALUES ('schema_version', '6');
             INSERT INTO items (id, item_type, title, status, created_at, updated_at)
               VALUES (1, 'task', 'survives', 'open', '2026-01-01', '2026-01-01');
             INSERT INTO bus_events (event_id, class, item_id, body, created_at)
               VALUES ('01M8DEVENT00000000000001', 'blocker', 1, 'stuck', '2026-01-01');
             INSERT INTO item_blockers (item_id, event_id, resolved)
               VALUES (1, '01M8DEVENT00000000000001', 0);",
        )
        .unwrap();
        let path_s = path.to_string_lossy().into_owned();
        check_state(&conn, &path_s).unwrap();
        assert_eq!(user_version(&conn).unwrap(), STATE_SCHEMA_VERSION);
        let count = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
        assert_eq!(
            count("SELECT COUNT(*) FROM bus_pins"),
            0,
            "pins arrive empty"
        );
        // The same open also walks v7 → v8 (9605 turn-2 F1).
        assert_eq!(
            count("SELECT COUNT(*) FROM pending_emissions"),
            0,
            "emission obligations arrive empty"
        );
        assert_eq!(count("SELECT COUNT(*) FROM items"), 1);
        assert_eq!(count("SELECT COUNT(*) FROM bus_events"), 1);
        assert_eq!(count("SELECT COUNT(*) FROM item_blockers"), 1);
        let manifest: String = conn
            .query_row(
                "SELECT value FROM manifest WHERE key = 'schema_version'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            manifest,
            STATE_SCHEMA_VERSION.to_string(),
            "manifest migrates with user_version"
        );
    }
}
