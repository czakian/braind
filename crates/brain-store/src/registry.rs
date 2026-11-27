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
use std::time::Duration;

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

pub const REGISTRY_SCHEMA_VERSION: i32 = 1;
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

/// Create-or-open gate mirroring schema.rs: version and ownership are
/// read BEFORE any pragma, so a foreign file at the registry path is
/// refused untouched. Unlike the derived catalog, this store is
/// authoritative — a foreign or outdated file is never replaced.
fn ensure_registry(conn: &Connection, path: &str) -> Result<()> {
    let found: i32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if found == 0 {
        apply_pragmas(conn)?;
        conn.execute_batch(&format!(
            "BEGIN;\n{REGISTRY_DDL}\nPRAGMA application_id = {REGISTRY_APP_ID};\nPRAGMA user_version = {REGISTRY_SCHEMA_VERSION};\nCOMMIT;"
        ))?;
        return Ok(());
    }
    if found > REGISTRY_SCHEMA_VERSION {
        return Err(StoreError::SchemaTooNew {
            path: path.to_string(),
            found,
            supported: REGISTRY_SCHEMA_VERSION,
        });
    }
    let actual_app: i32 = conn.query_row("PRAGMA application_id", [], |r| r.get(0))?;
    if actual_app != REGISTRY_APP_ID {
        return Err(StoreError::NotAPartition(path.to_string()));
    }
    if found < REGISTRY_SCHEMA_VERSION {
        return Err(StoreError::SchemaBehind {
            path: path.to_string(),
            found,
            supported: REGISTRY_SCHEMA_VERSION,
        });
    }
    apply_pragmas(conn)
}

fn apply_pragmas(conn: &Connection) -> Result<()> {
    conn.pragma_update(None, "journal_mode", "WAL")?;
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

fn restored(conn: &Connection, session_id: &str) -> Result<Option<RestoredSession>> {
    let agent = agent_by_session(conn, session_id)?;
    let state = state_by_session(conn, session_id)?;
    if agent.is_none() && state.is_none() {
        return Ok(None);
    }
    Ok(Some(RestoredSession {
        session_id: session_id.to_string(),
        agent,
        state,
    }))
}

impl Registry {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        ensure_registry(&conn, &path.display().to_string())?;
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
        let candidate = ulid::Ulid::new().to_string();
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let agent_id: String = tx.query_row(
            "INSERT INTO agents (agent_id, session_id, harness, model, harness_session, cwd, \
                                 persona, parent_agent_id, registered_at, last_heartbeat_at, ended_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9, NULL) \
             ON CONFLICT(session_id) DO UPDATE SET \
               harness = excluded.harness, model = excluded.model, \
               harness_session = excluded.harness_session, cwd = excluded.cwd, \
               persona = excluded.persona, parent_agent_id = excluded.parent_agent_id, \
               last_heartbeat_at = excluded.last_heartbeat_at, ended_at = NULL \
             RETURNING agent_id",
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
            |r| r.get(0),
        )?;
        tx.execute(
            "INSERT INTO presence_events (agent_id, at, kind) VALUES (?1, ?2, 'register')",
            params![agent_id, at],
        )?;
        tx.commit()?;
        Ok(agent_id)
    }

    /// Refresh `last_heartbeat_at` and append a `heartbeat` event.
    /// `Ok(false)` for an unknown or already-ended agent — never a
    /// fabricated row; re-register is the resume path.
    pub fn heartbeat(&self, agent_id: &str, at: DateTime<Utc>) -> Result<bool> {
        let at = fmt_ts(at);
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        // An ended agent does not heartbeat back to life; re-register
        // is the resume path. Unknown or ended -> Ok(false), no event.
        let changed = tx.execute(
            "UPDATE agents SET last_heartbeat_at = ?1 WHERE agent_id = ?2 AND ended_at IS NULL",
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
        tx.commit()?;
        Ok(true)
    }

    /// Write-through upsert of one session's durable state (full-row
    /// replace). The SQL row commits before this returns.
    pub fn upsert_state(&self, state: &SessionState) -> Result<()> {
        check_session_id(&state.session_id)?;
        let attachments_json = encode_attachments(&state.attachments)?;
        let subscriptions_json = serde_json::to_string(&state.subscriptions).map_err(|e| {
            StoreError::InvalidDocument(format!("registry subscriptions_json: {e}"))
        })?;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO session_state (session_id, attachments_json, write_target, \
                                         subscriptions_json, cursor_blob, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
             ON CONFLICT(session_id) DO UPDATE SET \
               attachments_json = excluded.attachments_json, \
               write_target = excluded.write_target, \
               subscriptions_json = excluded.subscriptions_json, \
               cursor_blob = excluded.cursor_blob, \
               updated_at = excluded.updated_at",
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

    /// The durable truth for one session, or `None` when neither an
    /// agents row nor a session_state row exists — a never-seen
    /// session, never a fabricated default. TTL is NOT applied here:
    /// an expired-but-retained session returns `Some` with its stale
    /// heartbeat, which is exactly how callers tell expired from
    /// never-seen and rebuild loudly.
    pub fn restore(&self, session_id: &str) -> Result<Option<RestoredSession>> {
        let conn = self.conn.lock().unwrap();
        restored(&conn, session_id)
    }

    /// Every restorable session (the daemon's rehydration seam, R2),
    /// ordered by session_id. Same no-TTL rule as `restore`.
    pub fn restore_all(&self) -> Result<Vec<RestoredSession>> {
        let conn = self.conn.lock().unwrap();
        let ids: Vec<String> = {
            let mut stmt = conn.prepare(
                "SELECT session_id FROM (\
                   SELECT session_id FROM agents \
                   UNION SELECT session_id FROM session_state) ORDER BY session_id",
            )?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            rows.collect::<std::result::Result<Vec<_>, _>>()?
        };
        ids.iter()
            .filter_map(|id| restored(&conn, id).transpose())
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

    /// Presence events older than `now - presence_ttl` are deleted;
    /// agents and session_state rows only once their last activity is
    /// older than `now - max(presence_ttl, TOMBSTONE_RETENTION)`, so
    /// an expired session's mapping and cursor survive presence pruning.
    pub fn prune(&self, now: DateTime<Utc>, presence_ttl: Duration) -> Result<PruneReport> {
        let presence_cutoff = fmt_ts(now - to_chrono(presence_ttl));
        let retention = presence_ttl.max(TOMBSTONE_RETENTION);
        let tombstone_cutoff = fmt_ts(now - to_chrono(retention));
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let presence_events_deleted = tx.execute(
            "DELETE FROM presence_events WHERE at < ?1",
            params![presence_cutoff],
        )?;
        // A session counts as active at the later of its heartbeat and
        // its last state write: neither half is deleted out from under
        // a still-retained other half.
        let agents_deleted = tx.execute(
            "DELETE FROM agents \
             WHERE COALESCE(ended_at, last_heartbeat_at) < ?1 \
               AND session_id NOT IN (SELECT session_id FROM session_state WHERE updated_at >= ?1)",
            params![tombstone_cutoff],
        )?;
        let session_states_deleted = tx.execute(
            "DELETE FROM session_state \
             WHERE updated_at < ?1 \
               AND session_id NOT IN (SELECT session_id FROM agents)",
            params![tombstone_cutoff],
        )?;
        tx.commit()?;
        Ok(PruneReport {
            presence_events_deleted,
            agents_deleted,
            session_states_deleted,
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
        }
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
}
