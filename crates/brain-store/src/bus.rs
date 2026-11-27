//! The space event log (state schema v4): per-partition, exact-plane,
//! append-only events in the SPACE brain's own state.sqlite — the
//! partition is the source. `seq` is the per-source total-order
//! position. Events are NEVER projected into the semantic plane: no
//! `projection_texts` entry, no declared `events` collection. An event
//! is addressed as `Pointer::Row { collection: "events", key: event_id }`
//! (`space:events:<ulid>`); that spelling needs no pointer-grammar change.
//!
//! Scope (E1): append/read store API only. Cursor encoding and ack
//! semantics are E2, outbox writes/publisher are E3, rate caps,
//! archive movement and resync are E4/E5.

use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::Serialize;

use crate::error::{Result, StoreError};
use crate::partition::Partition;

/// Hard cap on an event body, enforced on append. Exactly this many
/// bytes is accepted; one more refuses.
pub const EVENT_BODY_MAX: usize = 64 * 1024;

pub const EVENT_CLASSES: &[&str] = &[
    "chat",
    "blocker",
    "owner_question",
    "delegation",
    "completion",
    "presence_delta",
];

/// The CLOSED event-class list. The database CHECK and this enum must
/// never disagree; `parse` is the only string→class door.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EventClass {
    Chat,
    Blocker,
    OwnerQuestion,
    Delegation,
    Completion,
    PresenceDelta,
}

impl EventClass {
    pub fn as_str(&self) -> &'static str {
        match self {
            EventClass::Chat => "chat",
            EventClass::Blocker => "blocker",
            EventClass::OwnerQuestion => "owner_question",
            EventClass::Delegation => "delegation",
            EventClass::Completion => "completion",
            EventClass::PresenceDelta => "presence_delta",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        Ok(match s {
            "chat" => EventClass::Chat,
            "blocker" => EventClass::Blocker,
            "owner_question" => EventClass::OwnerQuestion,
            "delegation" => EventClass::Delegation,
            "completion" => EventClass::Completion,
            "presence_delta" => EventClass::PresenceDelta,
            other => {
                return Err(StoreError::UnknownVocab {
                    what: "event class",
                    value: other.to_string(),
                    expected:
                        "chat | blocker | owner_question | delegation | completion | presence_delta",
                })
            }
        })
    }
}

/// The CLOSED ack-state list (`bus_acks.state` CHECK agrees).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AckState {
    Presented,
    Read,
}

impl AckState {
    pub fn as_str(&self) -> &'static str {
        match self {
            AckState::Presented => "presented",
            AckState::Read => "read",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        Ok(match s {
            "presented" => AckState::Presented,
            "read" => AckState::Read,
            other => {
                return Err(StoreError::UnknownVocab {
                    what: "ack state",
                    value: other.to_string(),
                    expected: "presented | read",
                })
            }
        })
    }
}

/// One stored event. `archived_at` is set only when the row was read
/// back from `bus_events_archive` (archive movement itself is E4).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Event {
    pub seq: i64,
    pub event_id: String,
    pub source_event_id: Option<String>,
    pub class: EventClass,
    pub agent_id: Option<String>,
    /// Inbox routing only — never confidentiality.
    pub recipient_agent_id: Option<String>,
    pub item_id: Option<i64>,
    pub reply_to: Option<String>,
    pub body: String,
    pub tags: Vec<String>,
    pub created_at: String,
    pub archived_at: Option<String>,
}

/// Everything a new event is. `event_id` is the caller-supplied stable
/// ULID; `source_event_id` is the outbox idempotency key (E3).
/// `created_at` defaults to now when `None`.
#[derive(Debug, Clone)]
pub struct NewEvent {
    pub event_id: String,
    pub source_event_id: Option<String>,
    pub class: EventClass,
    pub agent_id: Option<String>,
    pub recipient_agent_id: Option<String>,
    pub item_id: Option<i64>,
    pub reply_to: Option<String>,
    pub body: String,
    pub tags: Vec<String>,
    pub created_at: Option<String>,
}

impl NewEvent {
    pub fn new(event_id: impl Into<String>, class: EventClass, body: impl Into<String>) -> Self {
        NewEvent {
            event_id: event_id.into(),
            source_event_id: None,
            class,
            agent_id: None,
            recipient_agent_id: None,
            item_id: None,
            reply_to: None,
            body: body.into(),
            tags: Vec::new(),
            created_at: None,
        }
    }
}

const EVENT_COLS: &str = "seq, event_id, source_event_id, class, agent_id, \
    recipient_agent_id, item_id, reply_to, body, created_at";

fn row_to_event(r: &rusqlite::Row<'_>, archived_at: Option<String>) -> rusqlite::Result<Event> {
    let class: String = r.get(3)?;
    Ok(Event {
        seq: r.get(0)?,
        event_id: r.get(1)?,
        source_event_id: r.get(2)?,
        // The CHECK makes an unknown class unreachable in a stored row;
        // a hand-corrupted row degrades loudly at the caller instead.
        class: EventClass::parse(&class).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(3, rusqlite::types::Type::Text, Box::new(e))
        })?,
        agent_id: r.get(4)?,
        recipient_agent_id: r.get(5)?,
        item_id: r.get(6)?,
        reply_to: r.get(7)?,
        body: r.get(8)?,
        tags: Vec::new(),
        created_at: r.get(9)?,
        archived_at,
    })
}

fn tags_for(conn: &Connection, event_id: &str) -> Result<Vec<String>> {
    let mut stmt =
        conn.prepare("SELECT tag FROM bus_event_tags WHERE event_id = ?1 ORDER BY tag")?;
    let rows = stmt.query_map(params![event_id], |r| r.get::<_, String>(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn with_tags(conn: &Connection, mut ev: Event) -> Result<Event> {
    ev.tags = tags_for(conn, &ev.event_id)?;
    Ok(ev)
}

fn get_from(conn: &Connection, table: &str, event_id: &str) -> Result<Option<Event>> {
    let archived_col = if table == "bus_events_archive" {
        ", archived_at"
    } else {
        ""
    };
    let ev = conn
        .query_row(
            &format!("SELECT {EVENT_COLS}{archived_col} FROM {table} WHERE event_id = ?1"),
            params![event_id],
            |r| {
                let archived_at = if archived_col.is_empty() {
                    None
                } else {
                    Some(r.get::<_, String>(10)?)
                };
                row_to_event(r, archived_at)
            },
        )
        .optional()?;
    match ev {
        Some(ev) => Ok(Some(with_tags(conn, ev)?)),
        None => Ok(None),
    }
}

/// The exact-plane event log of one partition, borrowing the
/// partition's connection like [`crate::Ledger`]/[`crate::Collections`].
pub struct Bus<'a> {
    p: &'a Partition,
}

impl Partition {
    pub fn bus(&self) -> Bus<'_> {
        Bus { p: self }
    }
}

impl Bus<'_> {
    /// Append one event, idempotent on `event_id` AND on
    /// `source_event_id` when present: a duplicate append returns the
    /// ORIGINAL stored row and writes nothing (one logical event).
    pub fn append(&self, new: &NewEvent) -> Result<Event> {
        if new.body.len() > EVENT_BODY_MAX {
            return Err(StoreError::EventBodyTooLarge {
                bytes: new.body.len(),
                max: EVENT_BODY_MAX,
            });
        }
        if !brain_core::pointer::valid_entity_id(&new.event_id) {
            return Err(StoreError::InvalidId(new.event_id.clone()));
        }
        self.p.check_writable()?;
        let created_at = new
            .created_at
            .clone()
            .unwrap_or_else(|| Utc::now().to_rfc3339());
        let mut conn = self.p.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(existing) = get_from(&tx, "bus_events", &new.event_id)? {
            return Ok(existing);
        }
        if let Some(src) = &new.source_event_id {
            let by_src: Option<Event> = tx
                .query_row(
                    &format!("SELECT {EVENT_COLS} FROM bus_events WHERE source_event_id = ?1"),
                    params![src],
                    |r| row_to_event(r, None),
                )
                .optional()?;
            if let Some(existing) = by_src {
                return with_tags(&tx, existing);
            }
        }
        tx.execute(
            "INSERT INTO bus_events (event_id, source_event_id, class, agent_id, \
             recipient_agent_id, item_id, reply_to, body, created_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                new.event_id,
                new.source_event_id,
                new.class.as_str(),
                new.agent_id,
                new.recipient_agent_id,
                new.item_id,
                new.reply_to,
                new.body,
                created_at,
            ],
        )?;
        {
            let mut put =
                tx.prepare("INSERT OR IGNORE INTO bus_event_tags (event_id, tag) VALUES (?1, ?2)")?;
            for tag in &new.tags {
                put.execute(params![new.event_id, tag])?;
            }
        }
        let ev = get_from(&tx, "bus_events", &new.event_id)?
            .expect("the row just inserted is readable in its own transaction");
        tx.commit()?;
        Ok(ev)
    }

    /// Fetch one event by id: the live log first, then the archive.
    pub fn get(&self, event_id: &str) -> Result<Option<Event>> {
        let conn = self.p.conn();
        match get_from(&conn, "bus_events", event_id)? {
            Some(ev) => Ok(Some(ev)),
            None => get_from(&conn, "bus_events_archive", event_id),
        }
    }

    /// Events with `seq > after_seq`, in per-source total order,
    /// at most `limit` of them — the paging primitive E2 cursors wrap.
    pub fn after(&self, after_seq: i64, limit: usize) -> Result<Vec<Event>> {
        let conn = self.p.conn();
        let mut stmt = conn.prepare(&format!(
            "SELECT {EVENT_COLS} FROM bus_events WHERE seq > ?1 ORDER BY seq ASC LIMIT ?2"
        ))?;
        let rows = stmt.query_map(params![after_seq, limit as i64], |r| row_to_event(r, None))?;
        let events: Vec<Event> = rows.collect::<rusqlite::Result<_>>()?;
        events.into_iter().map(|ev| with_tags(&conn, ev)).collect()
    }

    /// The highest `seq` ever assigned in this source (live or
    /// archived), 0 when the log is empty. Monotonic across archival.
    pub fn head_seq(&self) -> Result<i64> {
        let conn = self.p.conn();
        Ok(conn.query_row(
            "SELECT COALESCE(MAX(seq), 0) FROM \
             (SELECT seq FROM bus_events UNION ALL SELECT seq FROM bus_events_archive)",
            [],
            |r| r.get(0),
        )?)
    }

    pub fn count(&self) -> Result<usize> {
        let conn = self.p.conn();
        Ok(conn.query_row("SELECT COUNT(*) FROM bus_events", [], |r| {
            r.get::<_, i64>(0)
        })? as usize)
    }

    /// Minimal ack write for E2: record that `agent_id` reached
    /// `state` for `event_id`. Idempotent per (event, agent, state).
    pub fn record_ack(&self, event_id: &str, agent_id: &str, state: AckState) -> Result<()> {
        self.p.check_writable()?;
        let conn = self.p.conn();
        conn.execute(
            "INSERT OR IGNORE INTO bus_acks (event_id, agent_id, state, at) \
             VALUES (?1, ?2, ?3, ?4)",
            params![event_id, agent_id, state.as_str(), Utc::now().to_rfc3339()],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ledger::NewItem;
    use crate::partition::Manifest;
    use crate::{schema, Pointer};
    use brain_core::{BrainName, HostOrigin};

    fn manifest() -> Manifest {
        Manifest {
            brain: BrainName::parse("space").unwrap(),
            description: String::new(),
            origin: HostOrigin::new("tester", "testhost").unwrap(),
            model: "m".into(),
            model_revision: "r".into(),
            model_dim: 8,
            pinned: false,
            default_window_days: None,
            created_at: Utc::now(),
        }
    }

    fn partition() -> (tempfile::TempDir, Partition) {
        let dir = tempfile::tempdir().unwrap();
        let p = Partition::create(&dir.path().join("b"), &manifest()).unwrap();
        (dir, p)
    }

    const E1: &str = "01M8D0000000000000000000E1";
    const E2: &str = "01M8D0000000000000000000E2";
    const E3: &str = "01M8D0000000000000000000E3";

    // (a) round-trip across drop+reopen; seq strictly increasing.
    #[test]
    fn append_read_round_trip_survives_reopen() {
        let (dir, p) = partition();
        let path = dir.path().join("b");
        let item = p
            .ledger()
            .add(
                &NewItem {
                    item_type: "task".into(),
                    title: "t".into(),
                    ..Default::default()
                },
                "test",
            )
            .unwrap();
        let mut first = NewEvent::new(E1, EventClass::Blocker, "blocked on x");
        first.agent_id = Some("agent-a".into());
        first.recipient_agent_id = Some("agent-b".into());
        first.item_id = Some(item.id);
        first.tags = vec!["topic/build".into(), "urgent".into()];
        first.source_event_id = Some("src-1".into());
        let a = p.bus().append(&first).unwrap();
        let mut second = NewEvent::new(E2, EventClass::Chat, "on it");
        second.reply_to = Some(E1.into());
        let b = p.bus().append(&second).unwrap();
        assert!(
            b.seq > a.seq,
            "seq strictly increases: {} !< {}",
            a.seq,
            b.seq
        );
        drop(p);

        let p = Partition::open(&path).unwrap();
        let got = p.bus().get(E1).unwrap().unwrap();
        assert_eq!(got, a);
        assert_eq!(got.class, EventClass::Blocker);
        assert_eq!(got.tags, ["topic/build", "urgent"]);
        assert_eq!(got.recipient_agent_id.as_deref(), Some("agent-b"));
        assert_eq!(got.item_id, Some(item.id));
        let got2 = p.bus().get(E2).unwrap().unwrap();
        assert_eq!(got2.reply_to.as_deref(), Some(E1));
        assert_eq!(p.bus().head_seq().unwrap(), b.seq);
        assert!(p.bus().get(E3).unwrap().is_none());
    }

    // Pointer spelling frozen: `space:events:<ulid>` parses as a Row
    // pointer with NO pointer-grammar change.
    #[test]
    fn event_pointer_spelling_is_a_row_pointer() {
        let ptr = Pointer::parse(&format!("space:events:{E1}")).unwrap();
        assert_eq!(
            ptr,
            Pointer::row(BrainName::parse("space").unwrap(), "events", E1)
        );
        assert_eq!(ptr.to_string(), format!("space:events:{E1}"));
    }

    // (b) idempotency on event_id and on source_event_id.
    #[test]
    fn duplicate_appends_return_the_original_row() {
        let (_d, p) = partition();
        let mut orig = NewEvent::new(E1, EventClass::Chat, "original");
        orig.source_event_id = Some("src-1".into());
        let a = p.bus().append(&orig).unwrap();

        let mut dup_id = NewEvent::new(E1, EventClass::Blocker, "rewritten");
        dup_id.source_event_id = Some("src-other".into());
        let again = p.bus().append(&dup_id).unwrap();
        assert_eq!(again, a, "duplicate event_id returns the ORIGINAL row");

        let mut dup_src = NewEvent::new(E2, EventClass::Blocker, "rewritten");
        dup_src.source_event_id = Some("src-1".into());
        let again = p.bus().append(&dup_src).unwrap();
        assert_eq!(again, a, "duplicate source_event_id is one logical event");
        assert_eq!(p.bus().count().unwrap(), 1);
        assert_eq!(p.bus().head_seq().unwrap(), a.seq);
    }

    // (c) closed classes; 64KiB cap boundary both sides.
    #[test]
    fn unknown_class_and_oversized_body_refuse() {
        let (_d, p) = partition();
        let err = EventClass::parse("smoke_signal").unwrap_err();
        assert!(
            matches!(
                err,
                StoreError::UnknownVocab {
                    what: "event class",
                    ..
                }
            ),
            "{err}"
        );
        for s in EVENT_CLASSES {
            assert_eq!(EventClass::parse(s).unwrap().as_str(), *s);
        }

        let big = NewEvent::new(E1, EventClass::Chat, "x".repeat(EVENT_BODY_MAX + 1));
        let err = p.bus().append(&big).unwrap_err();
        assert!(
            matches!(
                err,
                StoreError::EventBodyTooLarge { bytes, max }
                    if bytes == EVENT_BODY_MAX + 1 && max == EVENT_BODY_MAX
            ),
            "{err}"
        );
        assert_eq!(p.bus().count().unwrap(), 0);

        let exact = NewEvent::new(E1, EventClass::Chat, "x".repeat(EVENT_BODY_MAX));
        let ev = p.bus().append(&exact).unwrap();
        assert_eq!(ev.body.len(), EVENT_BODY_MAX);

        // The CHECK agrees with the enum at the SQL layer too.
        let conn = p.conn();
        assert!(conn
            .execute(
                "INSERT INTO bus_events (event_id, class, body, created_at) \
                 VALUES ('bad', 'smoke_signal', 'x', 'now')",
                [],
            )
            .is_err());
    }

    // (d) after() pages in per-source order, no skip/dup at boundaries.
    #[test]
    fn after_pages_without_skip_or_dup() {
        let (_d, p) = partition();
        let mut seqs = Vec::new();
        for i in 0..7u32 {
            let id = format!("01M8D000000000000000000{i:04}");
            let ev = p
                .bus()
                .append(&NewEvent::new(id, EventClass::Chat, format!("m{i}")))
                .unwrap();
            seqs.push(ev.seq);
        }
        let mut seen: Vec<i64> = Vec::new();
        let mut cursor = 0;
        loop {
            let page = p.bus().after(cursor, 3).unwrap();
            if page.is_empty() {
                break;
            }
            cursor = page.last().unwrap().seq;
            seen.extend(page.iter().map(|e| e.seq));
        }
        assert_eq!(seen, seqs);
        assert_eq!(p.bus().after(0, 100).unwrap().len(), 7);
        assert!(p.bus().after(seqs[6], 3).unwrap().is_empty());
    }

    // (e) a v3 partition migrates to v4 on open, item intact, bus empty.
    #[test]
    fn v3_partition_migrates_to_v4_on_open() {
        let (dir, p) = partition();
        let path = dir.path().join("b");
        let item = p
            .ledger()
            .add(
                &NewItem {
                    item_type: "task".into(),
                    title: "survives".into(),
                    ..Default::default()
                },
                "test",
            )
            .unwrap();
        drop(p);
        // Rewind to the v3 shape: bus tables absent, user_version 3
        // (same technique as partition.rs's v2 migration test).
        let raw = Connection::open(path.join("state.sqlite")).unwrap();
        raw.execute_batch(
            "DROP TABLE bus_outbox; DROP TABLE bus_acks; DROP TABLE bus_event_tags; \
             DROP TABLE bus_events_archive; DROP TABLE bus_events; \
             PRAGMA user_version = 3;",
        )
        .unwrap();
        drop(raw);

        let p = Partition::open(&path).unwrap();
        let version: i32 = p
            .conn()
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, schema::STATE_SCHEMA_VERSION);
        assert_eq!(version, 4);
        assert_eq!(p.ledger().get(item.id).unwrap().item.title, "survives");
        assert_eq!(p.bus().count().unwrap(), 0);
        assert_eq!(p.bus().head_seq().unwrap(), 0);
        // The migrated log is immediately usable.
        p.bus()
            .append(&NewEvent::new(E1, EventClass::Chat, "post-migration"))
            .unwrap();
        assert_eq!(p.bus().count().unwrap(), 1);
    }

    // (f) zero projection side effects: events never enter the
    // semantic plane's want-lists and 'events' is not a collection.
    #[test]
    fn appends_have_no_projection_side_effects() {
        let (_d, p) = partition();
        p.ledger()
            .add(
                &NewItem {
                    item_type: "task".into(),
                    title: "projected".into(),
                    ..Default::default()
                },
                "test",
            )
            .unwrap();
        let ledger_before = p.ledger().projection_texts().unwrap();
        let coll_before = p.collections().projection_texts().unwrap();
        p.bus()
            .append(&NewEvent::new(E1, EventClass::Chat, "not knowledge"))
            .unwrap();
        p.bus()
            .append(&NewEvent::new(E2, EventClass::Blocker, "also not"))
            .unwrap();
        assert_eq!(p.ledger().projection_texts().unwrap(), ledger_before);
        assert_eq!(p.collections().projection_texts().unwrap(), coll_before);
        let names: Vec<String> = p
            .collections()
            .list_collections()
            .unwrap()
            .into_iter()
            .map(|c| c.name)
            .collect();
        assert!(!names.iter().any(|n| n == "events"), "{names:?}");
    }

    #[test]
    fn get_falls_back_to_the_archive_and_acks_record() {
        let (_d, p) = partition();
        {
            let conn = p.conn();
            conn.execute(
                "INSERT INTO bus_events_archive (seq, event_id, class, body, created_at, archived_at) \
                 VALUES (9, ?1, 'completion', 'done', '2026-01-01T00:00:00Z', '2026-02-01T00:00:00Z')",
                params![E1],
            )
            .unwrap();
        }
        let got = p.bus().get(E1).unwrap().unwrap();
        assert_eq!(got.seq, 9);
        assert_eq!(got.class, EventClass::Completion);
        assert_eq!(got.archived_at.as_deref(), Some("2026-02-01T00:00:00Z"));
        assert_eq!(p.bus().head_seq().unwrap(), 9, "head never regresses");

        p.bus()
            .record_ack(E1, "agent-a", AckState::Presented)
            .unwrap();
        p.bus()
            .record_ack(E1, "agent-a", AckState::Presented)
            .unwrap();
        p.bus().record_ack(E1, "agent-a", AckState::Read).unwrap();
        let conn = p.conn();
        let n: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM bus_acks WHERE event_id = ?1",
                params![E1],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 2, "one row per (event, agent, state)");
    }
}
