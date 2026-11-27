//! The space event log (state schema v4): per-partition, exact-plane,
//! append-only events in the SPACE brain's own state.sqlite — the
//! partition is the source. `seq` is the per-source total-order
//! position. Events are NEVER projected into the semantic plane: no
//! `projection_texts` entry, no declared `events` collection. An event
//! is addressed as `Pointer::Row { collection: "events", key: event_id }`
//! (`space:events:<ulid>`); that spelling needs no pointer-grammar change.
//!
//! Scope: append/read store API (E1) plus the transactional source
//! outbox (E3, item 26) — `bus_outbox` rows written in the SAME
//! transaction as the source mutation that emits them, drained by the
//! daemon publisher into the target space via [`Bus::append`], whose
//! `source_event_id` dedupe makes every crash window recover to
//! exactly one logical event. Cursor encoding and ack semantics are
//! E2, rate caps/archive movement/resync are E4/E5.

use brain_core::BrainName;
use chrono::{DateTime, Datelike, Utc};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::Serialize;

use crate::error::{Result, StoreError};
use crate::partition::Partition;

/// Hard cap on an event body, enforced on append. Exactly this many
/// bytes is accepted; one more refuses.
pub const EVENT_BODY_MAX: usize = 64 * 1024;

/// The single grandfathered-`events` ownership check an append runs:
/// is this pointer spelling owned by the legacy document side?
/// `bus_legacy_keys.key` is indexed under this very collation
/// (NOCASE), so the plan is an index SEARCH — the regression test
/// explains this constant and refuses a SCAN.
const LEGACY_OWNED_SQL: &str =
    "SELECT 1 FROM bus_legacy_keys WHERE key = ?1 COLLATE NOCASE LIMIT 1";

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

/// One outbox emission (E3): everything the daemon publisher needs to
/// append the logical event into `target_brain`'s log, carried in the
/// SOURCE partition's `bus_outbox` until it is marked published.
///
/// `source_event_id` is the stable identity, minted BEFORE the source
/// transaction (a fresh ULID for ledger transitions;
/// [`source_event_id_for_version`] for knowledge publishes). It is the
/// re-drive seam: a retried mutation that REUSES its
/// `source_event_id` cannot duplicate — the outbox insert is
/// insert-or-ignore on it and [`Bus::append`] dedupes on it in the
/// target. (Durable request receipts that make callers reuse the id
/// are item 7; E3 owns only this guarantee.)
///
/// `target_brain` is EXPLICIT — the space whose log receives the
/// event. There is no fanout at write time: subscriptions match at
/// READ time (E2) against the event's source brain and tags; the log
/// is the fanout.
///
/// `item_id` names an item in the SOURCE partition's ledger. The
/// publisher copies it onto the appended event only when target ==
/// source (the `bus_events.item_id` foreign key is partition-local);
/// cross-brain consumers use the `data` refs instead. The ledger
/// overwrites it with the id it assigns inside its transaction, so an
/// `add` caller leaves it `None`.
#[derive(Debug, Clone, PartialEq)]
pub struct OutboxEmit {
    pub source_event_id: String,
    pub target_brain: String,
    pub class: EventClass,
    pub body: String,
    pub tags: Vec<String>,
    pub agent_id: Option<String>,
    pub recipient_agent_id: Option<String>,
    pub item_id: Option<i64>,
    pub reply_to: Option<String>,
    /// Caller context stored verbatim under the payload's `data` key
    /// (actor, title, transition, item/record refs as pointers).
    pub data: serde_json::Value,
}

impl OutboxEmit {
    pub fn new(
        source_event_id: impl Into<String>,
        target_brain: impl Into<String>,
        class: EventClass,
        body: impl Into<String>,
    ) -> Self {
        OutboxEmit {
            source_event_id: source_event_id.into(),
            target_brain: target_brain.into(),
            class,
            body: body.into(),
            tags: Vec::new(),
            agent_id: None,
            recipient_agent_id: None,
            item_id: None,
            reply_to: None,
            data: serde_json::json!({}),
        }
    }
}

/// One stored `bus_outbox` row, as the publisher drains it.
/// `payload_json` is the v1 object the store rendered from the
/// [`OutboxEmit`]: `{v, body, tags, agent_id, recipient_agent_id,
/// item_id, reply_to, data}`.
#[derive(Debug, Clone, PartialEq)]
pub struct OutboxRow {
    pub source_event_id: String,
    pub target_brain: String,
    pub class: EventClass,
    pub payload_json: String,
    pub created_at: String,
    pub published_event_id: Option<String>,
    pub published_at: Option<String>,
}

/// The knowledge side's stable source identity: `ULID(version_id)`,
/// derived deterministically — NEVER a fresh random ULID, so a
/// crashed publish healed at open emits under the very identity its
/// first attempt would have used, and the dedupe keys collapse the
/// two attempts into one logical event. A version id that already
/// IS a ULID (the daemon mints them) is its own identity; any other
/// spelling hashes (FNV-1a, two seeds) to one stable ULID.
pub fn source_event_id_for_version(version_id: &str) -> String {
    if let Ok(u) = version_id.parse::<ulid::Ulid>() {
        if u.to_string().eq_ignore_ascii_case(version_id) {
            return u.to_string();
        }
    }
    fn fnv1a(seed: u64, bytes: &[u8]) -> u64 {
        let mut h = seed;
        for b in bytes {
            h ^= u64::from(*b);
            h = h.wrapping_mul(0x0000_0100_0000_01B3);
        }
        h
    }
    let bytes = version_id.as_bytes();
    let hi = fnv1a(0xcbf2_9ce4_8422_2325, bytes);
    let lo = fnv1a(0x8422_2325_cbf2_9ce4, bytes);
    ulid::Ulid::from(u128::from(hi) << 64 | u128::from(lo)).to_string()
}

/// Refuse a malformed emit before any source state lands: a queued
/// row the publisher could never append (bad id, unnameable target,
/// oversized or empty body, unparseable tag) would otherwise sit
/// unpublished forever while looking like backlog. Returns the
/// canonical `source_event_id` to store.
pub(crate) fn validate_emit(emit: &OutboxEmit) -> Result<String> {
    let source_event_id = canonical_event_id(&emit.source_event_id)?;
    BrainName::parse(&emit.target_brain).map_err(|_| StoreError::UnknownVocab {
        what: "outbox target brain",
        value: emit.target_brain.clone(),
        expected: "a brain name (lowercase segments joined by /)",
    })?;
    if emit.body.is_empty() {
        return Err(StoreError::UnknownVocab {
            what: "outbox body",
            value: String::new(),
            expected: "a non-empty event body",
        });
    }
    // The publisher appends the ENCODED body (data footer included):
    // refuse here, before any source state lands, what could never
    // be appended there.
    let encoded_len = encode_outbox_body(&emit.body, &emit.data).len();
    if encoded_len > EVENT_BODY_MAX {
        return Err(StoreError::EventBodyTooLarge {
            bytes: encoded_len,
            max: EVENT_BODY_MAX,
        });
    }
    for tag in &emit.tags {
        BrainName::parse(tag).map_err(|_| StoreError::UnknownVocab {
            what: "event tag",
            value: tag.clone(),
            expected: "a brain/topic path (lowercase segments joined by /)",
        })?;
    }
    if let Some(reply_to) = &emit.reply_to {
        canonical_event_id(reply_to)?;
    }
    Ok(source_event_id)
}

/// The v1 `payload_json` the outbox stores and the publisher parses.
/// `item_id` is the RESOLVED source-ledger id (the ledger fills the
/// one it assigns; knowledge emits carry none).
fn render_payload(emit: &OutboxEmit, item_id: Option<i64>) -> String {
    serde_json::json!({
        "v": 1,
        "body": emit.body,
        "tags": emit.tags,
        "agent_id": emit.agent_id,
        "recipient_agent_id": emit.recipient_agent_id,
        "item_id": item_id,
        "reply_to": emit.reply_to,
        "data": emit.data,
    })
    .to_string()
}

/// The agreed target-event encoding for an outbox payload's `data`
/// (E3 review): `bus_events` has no data column, so the publisher
/// appends the data as ONE trailing footer line on the event body —
/// `braind-outbox-data: {compact-json}` — and consumers recover it
/// with [`parse_outbox_data`]. This is how the source reference
/// (`data.item_ref` / `data.record_ref`) and the request-time actor
/// (`data.actor`) survive cross-brain publication, where the
/// partition-local `item_id` foreign key cannot. Empty/absent data
/// encodes to the body verbatim (no footer).
pub const OUTBOX_DATA_MARKER: &str = "braind-outbox-data: ";

/// The body the publisher appends for one outbox row: the emit body
/// plus the [`OUTBOX_DATA_MARKER`] footer when `data` is a non-empty
/// JSON value. Deterministic in (body, data), so a re-drain after a
/// crash re-appends the identical event and dedupes.
pub fn encode_outbox_body(body: &str, data: &serde_json::Value) -> String {
    let empty = data.is_null() || data.as_object().is_some_and(|o| o.is_empty());
    if empty {
        body.to_string()
    } else {
        format!("{body}\n\n{OUTBOX_DATA_MARKER}{data}")
    }
}

/// Recover the outbox `data` a published event's body carries (the
/// last [`OUTBOX_DATA_MARKER`] footer), or `None` when the event was
/// not outbox-published with data.
pub fn parse_outbox_data(body: &str) -> Option<serde_json::Value> {
    let (_, json) = body.rsplit_once(OUTBOX_DATA_MARKER)?;
    serde_json::from_str(json.trim()).ok()
}

/// Write one outbox row INSIDE the caller's transaction — the E3
/// atomicity point: the row commits iff the source mutation in the
/// same `tx` commits, so a rollback emits nothing and a commit can
/// never lose its event. Insert-or-ignore on `source_event_id`: a
/// re-driven mutation reusing its stable identity is one row.
pub(crate) fn insert_outbox_tx(
    tx: &Connection,
    emit: &OutboxEmit,
    item_id: Option<i64>,
    now: &str,
) -> Result<()> {
    let source_event_id = validate_emit(emit)?;
    tx.execute(
        "INSERT OR IGNORE INTO bus_outbox \
         (source_event_id, target_brain, class, payload_json, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            source_event_id,
            emit.target_brain,
            emit.class.as_str(),
            render_payload(emit, item_id),
            now,
        ],
    )?;
    Ok(())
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

/// The canonical (uppercase Crockford) spelling of a 128-bit ULID, or
/// `InvalidId`. Deliberately NOT `brain_core::pointer::valid_entity_id`:
/// that is a legacy compatibility check accepting short fixture ids,
/// while an event_id is frozen as a caller-supplied stable ULID. The
/// u128 round-trip rejects 130-bit text spellings (`8…`, `Z…`) that
/// overflow the value, and case variants collapse to ONE stored key —
/// SQLite TEXT comparison is case-sensitive and must never see two.
pub(crate) fn canonical_event_id(raw: &str) -> Result<String> {
    let parsed: ulid::Ulid = raw
        .parse()
        .map_err(|_| StoreError::InvalidId(raw.to_string()))?;
    let canon = parsed.to_string();
    if !canon.eq_ignore_ascii_case(raw) {
        return Err(StoreError::InvalidId(raw.to_string()));
    }
    Ok(canon)
}

/// Lookup-side canonicalization: a valid ULID in any case finds its
/// canonical row; anything else simply cannot match a stored id.
fn lookup_id(raw: &str) -> String {
    canonical_event_id(raw).unwrap_or_else(|_| raw.to_string())
}

fn get_from(conn: &Connection, table: &str, event_id: &str) -> Result<Option<Event>> {
    get_from_by(conn, table, "event_id", event_id)
}

/// `column` is a trusted literal (`event_id` / `source_event_id`).
fn get_from_by(conn: &Connection, table: &str, column: &str, value: &str) -> Result<Option<Event>> {
    let archived_col = if table == "bus_events_archive" {
        ", archived_at"
    } else {
        ""
    };
    let ev = conn
        .query_row(
            &format!("SELECT {EVENT_COLS}{archived_col} FROM {table} WHERE {column} = ?1"),
            params![value],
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

/// One logical event keeps its identity across archival: BOTH identity
/// keys resolve live-then-archive, always.
fn get_any(conn: &Connection, event_id: &str) -> Result<Option<Event>> {
    match get_from(conn, "bus_events", event_id)? {
        Some(ev) => Ok(Some(ev)),
        None => get_from(conn, "bus_events_archive", event_id),
    }
}

fn get_by_source_any(conn: &Connection, source_event_id: &str) -> Result<Option<Event>> {
    match get_from_by(conn, "bus_events", "source_event_id", source_event_id)? {
        Some(ev) => Ok(Some(ev)),
        None => get_from_by(
            conn,
            "bus_events_archive",
            "source_event_id",
            source_event_id,
        ),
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
        let event_id = canonical_event_id(&new.event_id)?;
        // `reply_to` IS an event_id: the same canonicalization and
        // validation, before any write, so exact-plane joins resolve
        // and a malformed reference is never stored. (No
        // parent-existence policy: a reply may precede its parent.)
        let reply_to = new
            .reply_to
            .as_deref()
            .map(canonical_event_id)
            .transpose()?;
        // Every stored timestamp must be interpretable by retention
        // (E4): parse + normalize to UTC, or refuse before any write.
        // The normalized year must stay in 0000..=9999: outside it
        // the RFC 3339 spelling gains a sign/fifth digit that the
        // store's own parser rejects, so the row would be stored
        // already unparseable.
        let created_at = match &new.created_at {
            Some(s) => {
                let utc = DateTime::parse_from_rfc3339(s)
                    .map_err(|_| StoreError::InvalidTimestamp(s.clone()))?
                    .with_timezone(&Utc);
                if !(0..=9999).contains(&utc.year()) {
                    return Err(StoreError::InvalidTimestamp(s.clone()));
                }
                utc.to_rfc3339()
            }
            None => Utc::now().to_rfc3339(),
        };
        // Tags are brain/topic paths in the ONE namespace (the shared
        // `BrainName` grammar item 25 subscriptions match against).
        // The source partition's own name is implicit — never a row —
        // in BOTH its spellings: the authoritative local name (the
        // directory/catalog identity, which wins over a stale
        // manifest name after a rename) and its canonical
        // origin-qualified form. Repeats dedupe. All validation
        // precedes the transaction, so a refusal leaves zero rows.
        //
        // Filtering needs the source name, so a TAGGED append on a
        // handle whose source is ambiguous (plain `open` under
        // several plausible brains roots) or untied (the lexical
        // spelling designates a different directory than the
        // caller's path traverses to) fails closed here —
        // `source_name()` refuses rather than silently dropping a
        // routing tag that merely spells like the wrong root's (or
        // the other directory's) source. An untagged append stores
        // no tag rows and needs no source, so it proceeds.
        for tag in &new.tags {
            BrainName::parse(tag).map_err(|_| StoreError::UnknownVocab {
                what: "event tag",
                value: tag.clone(),
                expected: "a brain/topic path (lowercase segments joined by /)",
            })?;
        }
        let mut tags: Vec<String> = Vec::new();
        if !new.tags.is_empty() {
            let manifest = self.p.manifest()?;
            let own_brain = self.p.source_name()?;
            let own_canonical = own_brain.canonical(&manifest.origin).ok();
            let is_own = |tag: &str| {
                tag == own_brain.as_str()
                    || own_canonical.as_ref().is_some_and(|c| tag == c.as_str())
            };
            for tag in &new.tags {
                if !is_own(tag) && !tags.contains(tag) {
                    tags.push(tag.clone());
                }
            }
        }
        self.p.check_writable()?;
        let mut conn = self.p.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        // Resolve BOTH identity keys across live+archive in this one
        // immediate transaction: the original is returned only when
        // the keys identify ONE row; crossed keys (each naming a
        // different event) refuse rather than alias the wrong event.
        let by_id = get_any(&tx, &event_id)?;
        let by_src = match &new.source_event_id {
            Some(src) => get_by_source_any(&tx, src)?,
            None => None,
        };
        match (by_id, by_src) {
            (Some(a), Some(b)) if a.event_id != b.event_id => {
                return Err(StoreError::EventKeyConflict {
                    event_id,
                    source_event_id: new
                        .source_event_id
                        .clone()
                        .expect("by_src matched, so a source key was supplied"),
                });
            }
            (Some(existing), _) => return Ok(existing),
            (None, Some(existing)) => return Ok(existing),
            (None, None) => {}
        }
        // Pointer compatibility: a pre-v4 partition may hold a declared
        // `events` collection whose documents already own
        // `space:events:<key>` pointers. A bus event must never take
        // one over (collections refuse the mirror direction) —
        // ownership is durable in `bus_legacy_keys`, so it survives
        // the document's deletion: an existing citation keeps its
        // owner even while no document row exists.
        // `bus_legacy_keys` is THE ownership record, consulted
        // alone: sound as the single check because it is complete —
        // the v3→v4 migration seeds it from every then-present
        // legacy document, and `Collections::put` (the only writer
        // of `documents`) claims each legacy key in the same
        // transaction before the document row lands, so no live
        // document can lack a claim.
        let legacy_doc: Option<i64> = tx
            .query_row(LEGACY_OWNED_SQL, params![event_id], |r| r.get(0))
            .optional()?;
        if legacy_doc.is_some() {
            return Err(StoreError::AlreadyExists(format!(
                "events document {event_id} (a legacy `events` collection holds this pointer)"
            )));
        }
        tx.execute(
            "INSERT INTO bus_events (event_id, source_event_id, class, agent_id, \
             recipient_agent_id, item_id, reply_to, body, created_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                event_id,
                new.source_event_id,
                new.class.as_str(),
                new.agent_id,
                new.recipient_agent_id,
                new.item_id,
                reply_to,
                new.body,
                created_at,
            ],
        )?;
        {
            let mut put =
                tx.prepare("INSERT OR IGNORE INTO bus_event_tags (event_id, tag) VALUES (?1, ?2)")?;
            for tag in &tags {
                put.execute(params![event_id, tag])?;
            }
        }
        let ev = get_from(&tx, "bus_events", &event_id)?
            .expect("the row just inserted is readable in its own transaction");
        tx.commit()?;
        Ok(ev)
    }

    /// Fetch one event by id: the live log first, then the archive.
    pub fn get(&self, event_id: &str) -> Result<Option<Event>> {
        let conn = self.p.conn();
        get_any(&conn, &lookup_id(event_id))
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
        // Indexed per-table maxima (each `MAX(seq)` walks its INTEGER
        // PRIMARY KEY index one step), combined as scalars — a
        // UNION ALL scan would grow with the permanent archive.
        Ok(conn.query_row(
            "SELECT MAX(COALESCE((SELECT MAX(seq) FROM bus_events), 0), \
                        COALESCE((SELECT MAX(seq) FROM bus_events_archive), 0))",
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
        // Write path: canonicalize strictly — a malformed id must
        // refuse, never persist an ack that can join to no event.
        let event_id = canonical_event_id(event_id)?;
        self.p.check_writable()?;
        let conn = self.p.conn();
        conn.execute(
            "INSERT OR IGNORE INTO bus_acks (event_id, agent_id, state, at) \
             VALUES (?1, ?2, ?3, ?4)",
            params![event_id, agent_id, state.as_str(), Utc::now().to_rfc3339()],
        )?;
        Ok(())
    }

    /// The publisher's read (E3): up to `limit` unpublished outbox
    /// rows, oldest first — the drain order is the source's emit
    /// order, so a target's log sees one source's transitions in the
    /// order they committed.
    pub fn drain_outbox(&self, limit: usize) -> Result<Vec<OutboxRow>> {
        self.drain_outbox_after(limit, None)
    }

    /// One bounded page of the unpublished scan, continuing strictly
    /// AFTER `after` — a `(created_at, source_event_id)` keyset
    /// cursor in drain order. Bounded sweeps page with this so a
    /// full page of unpublishable rows can never starve the healthy
    /// rows behind it: every sweep attempts each unpublished row
    /// once and the next sweep revisits the failures from the head.
    pub fn drain_outbox_after(
        &self,
        limit: usize,
        after: Option<(&str, &str)>,
    ) -> Result<Vec<OutboxRow>> {
        let conn = self.p.conn();
        let mut stmt = conn.prepare(
            "SELECT source_event_id, target_brain, class, payload_json, created_at, \
             published_event_id, published_at FROM bus_outbox \
             WHERE published_event_id IS NULL \
             AND (CAST(?1 AS TEXT) IS NULL OR (created_at, source_event_id) > (?1, ?2)) \
             ORDER BY created_at ASC, source_event_id ASC LIMIT ?3",
        )?;
        let rows = stmt.query_map(
            params![after.map(|a| a.0), after.map(|a| a.1), limit as i64],
            |r| {
                let class: String = r.get(2)?;
                Ok(OutboxRow {
                    source_event_id: r.get(0)?,
                    target_brain: r.get(1)?,
                    class: EventClass::parse(&class).map_err(|e| {
                        rusqlite::Error::FromSqlConversionFailure(
                            2,
                            rusqlite::types::Type::Text,
                            Box::new(e),
                        )
                    })?,
                    payload_json: r.get(3)?,
                    created_at: r.get(4)?,
                    published_event_id: r.get(5)?,
                    published_at: r.get(6)?,
                })
            },
        )?;
        rows.map(|r| Ok(r?)).collect()
    }

    /// Stamp one outbox row published — a compare-and-swap on
    /// `published_event_id IS NULL`, so the stamp lands exactly once
    /// and a racing or re-driven publisher is a no-op (`false`),
    /// never a re-mark under a second event id. A crash between the
    /// target [`Bus::append`] and this stamp is the benign window:
    /// the row stays unpublished, the next drain re-appends, and the
    /// append's `source_event_id` dedupe returns the original event.
    pub fn mark_published(&self, source_event_id: &str, published_event_id: &str) -> Result<bool> {
        let published_event_id = canonical_event_id(published_event_id)?;
        self.p.check_writable()?;
        let conn = self.p.conn();
        let n = conn.execute(
            "UPDATE bus_outbox SET published_event_id = ?2, published_at = ?3 \
             WHERE source_event_id = ?1 AND published_event_id IS NULL",
            params![source_event_id, published_event_id, Utc::now().to_rfc3339()],
        )?;
        Ok(n == 1)
    }

    /// The unpublished backlog, for the publisher's loud report:
    /// `(count, oldest created_at)`. Rows are never dropped for
    /// being unpublishable — this is how they stay counted.
    pub fn outbox_backlog(&self) -> Result<(usize, Option<String>)> {
        let conn = self.p.conn();
        let (count, oldest): (i64, Option<String>) = conn.query_row(
            "SELECT COUNT(*), MIN(created_at) FROM bus_outbox \
             WHERE published_event_id IS NULL",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        Ok((count as usize, oldest))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ledger::{ItemUpdate, NewItem};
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
        // Realistic layout: the partition lives at brains/<name>, so
        // the directory leaf IS the (single-segment) manifest name.
        let p = Partition::create(&dir.path().join("space"), &manifest()).unwrap();
        (dir, p)
    }

    const E1: &str = "01M8D0000000000000000000E1";
    const E2: &str = "01M8D0000000000000000000E2";
    const E3: &str = "01M8D0000000000000000000E3";

    // Changing cwd is process-global: every cwd test serializes on
    // this one lock and restores through the guard, even on panic.
    static CWD_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    struct CwdGuard(std::path::PathBuf);
    impl Drop for CwdGuard {
        fn drop(&mut self) {
            let _ = std::env::set_current_dir(&self.0);
        }
    }

    // A genuine braind home: its catalog carries the catalog
    // ownership marker (turn-3 (3) — a bare file proves nothing).
    fn init_catalog(home: &std::path::Path) {
        drop(crate::Catalog::open(&home.join("catalog.sqlite")).unwrap());
    }

    // A foreign SQLite file at the catalog path: a real database,
    // but carrying another application's ownership marker.
    fn write_foreign_catalog(home: &std::path::Path) {
        std::fs::create_dir_all(home).unwrap();
        let conn = Connection::open(home.join("catalog.sqlite")).unwrap();
        conn.pragma_update(None, "application_id", 0x4652_4E47)
            .unwrap();
        conn.execute_batch("CREATE TABLE IF NOT EXISTS foreign_t (x)")
            .unwrap();
    }

    // (a) round-trip across drop+reopen; seq strictly increasing.
    #[test]
    fn append_read_round_trip_survives_reopen() {
        let (dir, p) = partition();
        let path = dir.path().join("space");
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
            let id = format!("01M8D00000000000000000{i:04}");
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
    fn v3_partition_migrates_to_current_on_open() {
        let (dir, p) = partition();
        let path = dir.path().join("space");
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
            "DROP TABLE bus_legacy_keys; DROP TABLE bus_outbox; DROP TABLE bus_acks; \
             DROP TABLE bus_event_tags; DROP TABLE bus_events_archive; DROP TABLE bus_events; \
             UPDATE manifest SET value = '3' WHERE key = 'schema_version'; \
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
        assert_eq!(version, 5);
        // The manifest self-description migrates in the same transaction:
        // fresh and upgraded partitions answer schema version alike.
        let manifest_version: String = p
            .conn()
            .query_row(
                "SELECT value FROM manifest WHERE key = 'schema_version'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(manifest_version, "5");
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

    /// Move one live row to the archive preserving its seq (what E4
    /// will do; raw SQL here because movement is out of E1 scope).
    fn archive(p: &Partition, event_id: &str) {
        let conn = p.conn();
        conn.execute(
            "INSERT INTO bus_events_archive (seq, event_id, source_event_id, class, agent_id, \
             recipient_agent_id, item_id, reply_to, body, created_at, archived_at) \
             SELECT seq, event_id, source_event_id, class, agent_id, recipient_agent_id, \
             item_id, reply_to, body, created_at, '2026-02-01T00:00:00Z' \
             FROM bus_events WHERE event_id = ?1",
            params![event_id],
        )
        .unwrap();
        conn.execute(
            "DELETE FROM bus_events WHERE event_id = ?1",
            params![event_id],
        )
        .unwrap();
    }

    // Review fix (1): a retry resolves BOTH keys across live+archive;
    // an archived original is returned unchanged, never shadowed by a
    // fresh live row under the same pointer.
    #[test]
    fn retry_after_archive_returns_the_original() {
        let (_d, p) = partition();
        let mut orig = NewEvent::new(E1, EventClass::Chat, "original");
        orig.source_event_id = Some("src-1".into());
        orig.tags = vec!["topic/build".into()];
        let a = p.bus().append(&orig).unwrap();
        archive(&p, E1);

        let mut retry_id = NewEvent::new(E1, EventClass::Blocker, "rewritten");
        retry_id.tags = vec!["topic/other".into()];
        let again = p.bus().append(&retry_id).unwrap();
        assert_eq!(again.seq, a.seq);
        assert_eq!(again.body, "original");
        assert_eq!(again.tags, ["topic/build"]);
        assert!(again.archived_at.is_some());
        assert_eq!(p.bus().count().unwrap(), 0, "no shadowing live row");
        assert_eq!(p.bus().head_seq().unwrap(), a.seq);

        let mut retry_src = NewEvent::new(E2, EventClass::Blocker, "rewritten");
        retry_src.source_event_id = Some("src-1".into());
        let again = p.bus().append(&retry_src).unwrap();
        assert_eq!(again.event_id, E1, "source retry is one logical event");
        assert_eq!(again.body, "original");
        assert_eq!(p.bus().count().unwrap(), 0);
        assert_eq!(p.bus().head_seq().unwrap(), a.seq);
    }

    // Review fix (1): keys identifying DIFFERENT rows refuse, writing
    // nothing — no caller can mark the wrong event as its own.
    #[test]
    fn crossed_identity_keys_refuse() {
        let (_d, p) = partition();
        let mut a = NewEvent::new(E1, EventClass::Chat, "a");
        a.source_event_id = Some("src-1".into());
        p.bus().append(&a).unwrap();
        let mut b = NewEvent::new(E2, EventClass::Chat, "b");
        b.source_event_id = Some("src-2".into());
        p.bus().append(&b).unwrap();

        let mut crossed = NewEvent::new(E1, EventClass::Chat, "crossed");
        crossed.source_event_id = Some("src-2".into());
        let err = p.bus().append(&crossed).unwrap_err();
        assert!(
            matches!(err, StoreError::EventKeyConflict { .. }),
            "crossed keys refuse: {err}"
        );
        assert_eq!(p.bus().count().unwrap(), 2);
        assert_eq!(p.bus().get(E1).unwrap().unwrap().body, "a");
        // A crossed pair spanning live/archive refuses the same way.
        archive(&p, E2);
        let err = p.bus().append(&crossed).unwrap_err();
        assert!(matches!(err, StoreError::EventKeyConflict { .. }), "{err}");
    }

    // Review fix (3): event_id is a canonical 128-bit ULID for storage
    // and lookup; the legacy pointer validator is untouched.
    #[test]
    fn event_id_must_be_a_canonical_ulid() {
        let (_d, p) = partition();
        for bad in [
            "x",                           // too short
            "not_a_ulid",                  // legacy-shaped, not a ULID
            "01M8D00000000000000000E1",    // 24 chars
            "01M8D00000000000000000000E1", // 27 chars
            "01M8D0000000000000000000I1",  // I not in Crockford alphabet
            "01M8D0000000000000000000L1",  // L likewise
            "01M8D0000000000000000000O1",  // O likewise
            "01M8D0000000000000000000U1",  // U likewise
            "80000000000000000000000000",  // overflows 128 bits
            "ZZZZZZZZZZZZZZZZZZZZZZZZZZ",  // overflows 128 bits
        ] {
            let err = p
                .bus()
                .append(&NewEvent::new(bad, EventClass::Chat, "x"))
                .unwrap_err();
            assert!(
                matches!(err, StoreError::InvalidId(_)),
                "{bad:?} must refuse as InvalidId, got {err}"
            );
        }
        assert_eq!(p.bus().count().unwrap(), 0);

        // Lowercase input is the same ULID: stored + returned canonical.
        let lower = E1.to_lowercase();
        let ev = p
            .bus()
            .append(&NewEvent::new(lower.clone(), EventClass::Chat, "canon"))
            .unwrap();
        assert_eq!(ev.event_id, E1);
        let again = p
            .bus()
            .append(&NewEvent::new(E1, EventClass::Chat, "rewritten"))
            .unwrap();
        assert_eq!(again, ev, "case variants cannot occupy separate rows");
        assert_eq!(p.bus().get(&lower).unwrap().unwrap(), ev);
        assert_eq!(p.bus().count().unwrap(), 1);
    }

    // Review fix (4): tags are brain/topic paths in the ONE namespace;
    // the source partition's own name is implicit, never a row.
    #[test]
    fn tags_are_validated_and_the_own_brain_name_is_omitted() {
        let (_d, p) = partition();
        for bad in [
            "",
            "Has Space",
            "Upper/Case",
            "/lead",
            "trail/",
            "a//b",
            "dot.dot",
        ] {
            let mut ev = NewEvent::new(E1, EventClass::Chat, "x");
            ev.tags = vec!["topic/build".into(), bad.into()];
            assert!(p.bus().append(&ev).is_err(), "tag {bad:?} must refuse");
        }
        // Rejection is atomic: no event row, no tag rows, head unmoved.
        assert_eq!(p.bus().count().unwrap(), 0);
        assert_eq!(p.bus().head_seq().unwrap(), 0);
        let tag_rows: i64 = p
            .conn()
            .query_row("SELECT COUNT(*) FROM bus_event_tags", [], |r| r.get(0))
            .unwrap();
        assert_eq!(tag_rows, 0);

        let mut ev = NewEvent::new(E1, EventClass::Chat, "x");
        ev.tags = vec![
            "space".into(), // the source partition itself: implicit
            "topic/build".into(),
            "topic/build".into(), // a repeated valid topic dedupes
            "other-brain".into(),
        ];
        let stored = p.bus().append(&ev).unwrap();
        assert_eq!(stored.tags, ["other-brain", "topic/build"]);
    }

    // Review fix (6): a supplied created_at is parsed + normalized to
    // UTC; a malformed one refuses and leaves the log unchanged.
    #[test]
    fn created_at_is_parsed_and_normalized_to_utc() {
        let (_d, p) = partition();
        let mut bad = NewEvent::new(E1, EventClass::Chat, "x");
        bad.created_at = Some("yesterday-ish".into());
        assert!(p.bus().append(&bad).is_err());
        assert_eq!(p.bus().count().unwrap(), 0);
        assert_eq!(p.bus().head_seq().unwrap(), 0);

        let mut offset = NewEvent::new(E1, EventClass::Chat, "x");
        offset.created_at = Some("2026-01-01T03:00:00+03:00".into());
        let ev = p.bus().append(&offset).unwrap();
        assert_eq!(ev.created_at, "2026-01-01T00:00:00+00:00");
        // The default stays now() (RFC 3339, parseable).
        let now = p
            .bus()
            .append(&NewEvent::new(E2, EventClass::Chat, "y"))
            .unwrap();
        assert!(chrono::DateTime::parse_from_rfc3339(&now.created_at).is_ok());
    }

    // Review fix (7): after the highest live row is archived, the head
    // still reports it and the next append orders after it.
    #[test]
    fn head_and_next_append_after_archiving_the_highest_row() {
        let (_d, p) = partition();
        p.bus()
            .append(&NewEvent::new(E1, EventClass::Chat, "one"))
            .unwrap();
        let top = p
            .bus()
            .append(&NewEvent::new(E2, EventClass::Chat, "two"))
            .unwrap();
        archive(&p, E2);
        assert_eq!(p.bus().head_seq().unwrap(), top.seq);
        let next = p
            .bus()
            .append(&NewEvent::new(E3, EventClass::Chat, "three"))
            .unwrap();
        assert_eq!(next.seq, top.seq + 1, "append-after-archive orders last");
        assert_eq!(p.bus().head_seq().unwrap(), next.seq);
    }

    // Review fix (2): `events` is reserved for NEW collections, while a
    // v3 partition's already-declared `events` collection keeps its
    // documents and pointers; neither side can create a same-key
    // collision with the other.
    #[test]
    fn events_collection_is_reserved_but_legacy_documents_survive() {
        use crate::collections::{CollectionSchema, FieldKind, FieldSpec};
        let schema = CollectionSchema {
            fields: vec![FieldSpec {
                name: "note".into(),
                kind: FieldKind::Text,
                required: false,
                indexed: false,
                project: true,
            }],
        };

        // Fresh partition: declaring `events` refuses.
        let (_d, fresh) = partition();
        assert!(
            fresh.collections().declare("events", &schema, "").is_err(),
            "`events` is the bus pointer namespace now"
        );

        // Legacy v3 shape: an `events` collection + a document whose key
        // is a valid ULID, rewound to user_version/manifest 3.
        let (dir, p) = partition();
        let path = dir.path().join("space");
        {
            let conn = p.conn();
            conn.execute(
                "INSERT INTO collections (name, schema, description, created_at) \
                 VALUES ('events', ?1, 'legacy', '2026-01-01T00:00:00Z')",
                params![serde_json::to_string(&schema).unwrap()],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO documents (collection, key, body, created_at, updated_at) \
                 VALUES ('events', ?1, '{\"note\":\"legacy doc\"}', \
                         '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
                params![E1],
            )
            .unwrap();
        }
        drop(p);
        let raw = Connection::open(path.join("state.sqlite")).unwrap();
        raw.execute_batch(
            "DROP TABLE bus_legacy_keys; DROP TABLE bus_outbox; DROP TABLE bus_acks; \
             DROP TABLE bus_event_tags; DROP TABLE bus_events_archive; DROP TABLE bus_events; \
             UPDATE manifest SET value = '3' WHERE key = 'schema_version'; \
             PRAGMA user_version = 3;",
        )
        .unwrap();
        drop(raw);

        let p = Partition::open(&path).unwrap();
        // The legacy document survives migration with its data intact…
        let doc = p.collections().get("events", E1).unwrap().unwrap();
        assert_eq!(doc.body["note"], "legacy doc");
        // …its declaration is grandfathered (re-declare is AlreadyExists,
        // not a redirect), and ordinary legacy writes keep working.
        let err = p.collections().declare("events", &schema, "").unwrap_err();
        assert!(matches!(err, StoreError::AlreadyExists(_)), "{err}");
        p.collections()
            .put("events", "plain-key", serde_json::json!({"note": "ok"}))
            .unwrap();

        // Bus side: an event may not take the document's pointer.
        assert!(p
            .bus()
            .append(&NewEvent::new(E1, EventClass::Chat, "bus"))
            .is_err());
        assert_eq!(p.bus().count().unwrap(), 0);
        // Document side: a document may not take a live event's pointer.
        p.bus()
            .append(&NewEvent::new(E2, EventClass::Chat, "bus"))
            .unwrap();
        assert!(p
            .collections()
            .put("events", E2, serde_json::json!({"note": "steal"}))
            .is_err());
        assert!(p.collections().get("events", E2).unwrap().is_none());
        // …nor an archived event's pointer (case-insensitively).
        archive(&p, E2);
        assert!(p
            .collections()
            .put(
                "events",
                &E2.to_lowercase(),
                serde_json::json!({"note": "steal"})
            )
            .is_err());
    }

    // Turn-2 (3): deleting a grandfathered document must NOT release
    // its pointer spelling to the bus — an existing citation keeps
    // its owner. The legacy document itself can always come back.
    #[test]
    fn deleted_legacy_document_key_stays_reserved_for_the_document() {
        use crate::collections::{CollectionSchema, FieldKind, FieldSpec};
        let schema = CollectionSchema {
            fields: vec![FieldSpec {
                name: "note".into(),
                kind: FieldKind::Text,
                required: false,
                indexed: false,
                project: true,
            }],
        };
        let (dir, p) = partition();
        let path = dir.path().join("space");
        {
            let conn = p.conn();
            conn.execute(
                "INSERT INTO collections (name, schema, description, created_at) \
                 VALUES ('events', ?1, 'legacy', '2026-01-01T00:00:00Z')",
                params![serde_json::to_string(&schema).unwrap()],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO documents (collection, key, body, created_at, updated_at) \
                 VALUES ('events', ?1, '{\"note\":\"legacy doc\"}', \
                         '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
                params![E1],
            )
            .unwrap();
        }
        drop(p);
        let raw = Connection::open(path.join("state.sqlite")).unwrap();
        raw.execute_batch(
            "DROP TABLE bus_legacy_keys; DROP TABLE bus_outbox; DROP TABLE bus_acks; \
             DROP TABLE bus_event_tags; DROP TABLE bus_events_archive; DROP TABLE bus_events; \
             UPDATE manifest SET value = '3' WHERE key = 'schema_version'; \
             PRAGMA user_version = 3;",
        )
        .unwrap();
        drop(raw);

        let p = Partition::open(&path).unwrap();
        assert!(p.collections().delete("events", E1).unwrap());
        assert!(
            p.bus()
                .append(&NewEvent::new(E1, EventClass::Chat, "bus"))
                .is_err(),
            "deletion must not release the citation spelling to the bus"
        );
        assert_eq!(p.bus().count().unwrap(), 0);
        // The legacy document can be recreated under its own key.
        p.collections()
            .put("events", E1, serde_json::json!({"note": "recreated"}))
            .unwrap();
        assert_eq!(
            p.collections().get("events", E1).unwrap().unwrap().body["note"],
            "recreated"
        );
        // A ULID-keyed legacy document first written AFTER migration
        // claims its spelling the same durable way.
        p.collections()
            .put("events", E3, serde_json::json!({"note": "post-v4 legacy"}))
            .unwrap();
        assert!(p.collections().delete("events", E3).unwrap());
        assert!(p
            .bus()
            .append(&NewEvent::new(E3, EventClass::Chat, "bus"))
            .is_err());
        p.collections()
            .put("events", E3, serde_json::json!({"note": "back again"}))
            .unwrap();
    }

    // Turn-2 (4): the implicit source is the AUTHORITATIVE name —
    // local and canonical spellings both omitted; after a rename-by-mv
    // the directory (catalog) name wins over the stale manifest name,
    // which becomes an ordinary explicit tag like any other brain.
    #[test]
    fn source_tags_omitted_in_local_canonical_and_renamed_spellings() {
        let (dir, p) = partition();
        let mut ev = NewEvent::new(E1, EventClass::Chat, "x");
        ev.tags = vec![
            "space".into(),                 // local source: implicit
            "tester/testhost/space".into(), // canonical source: implicit
            "other-brain".into(),           // a different brain: survives
        ];
        let stored = p.bus().append(&ev).unwrap();
        assert_eq!(stored.tags, ["other-brain"]);
        drop(p);

        // Rename-by-mv: the directory wins over manifest `brain`.
        let renamed = dir.path().join("renamed");
        std::fs::rename(dir.path().join("space"), &renamed).unwrap();
        let p = Partition::open(&renamed).unwrap();
        assert_eq!(p.manifest().unwrap().brain.as_str(), "space");
        let mut ev = NewEvent::new(E2, EventClass::Chat, "y");
        ev.tags = vec![
            "renamed".into(),                 // current source, local
            "tester/testhost/renamed".into(), // current source, canonical
            "space".into(),                   // the OLD name: now explicit
            "other-brain".into(),
        ];
        let stored = p.bus().append(&ev).unwrap();
        assert_eq!(stored.tags, ["other-brain", "space"]);
    }

    // Turn-2 (5): reply_to is an event_id — canonicalized and
    // validated on append, with no parent-existence policy.
    #[test]
    fn reply_to_is_canonicalized_and_validated() {
        let (_d, p) = partition();
        p.bus()
            .append(&NewEvent::new(E1, EventClass::Chat, "parent"))
            .unwrap();
        let mut reply = NewEvent::new(E2, EventClass::Chat, "reply");
        reply.reply_to = Some(E1.to_lowercase());
        let stored = p.bus().append(&reply).unwrap();
        assert_eq!(stored.reply_to.as_deref(), Some(E1));
        // The exact-plane join from reply to parent resolves.
        let parent: String = p
            .conn()
            .query_row(
                "SELECT parent.event_id FROM bus_events reply \
                 JOIN bus_events parent ON parent.event_id = reply.reply_to \
                 WHERE reply.event_id = ?1",
                params![E2],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(parent, E1);

        let head = p.bus().head_seq().unwrap();
        let mut bad = NewEvent::new(E3, EventClass::Chat, "bad reply");
        bad.reply_to = Some("not-an-event-id".into());
        let err = p.bus().append(&bad).unwrap_err();
        assert!(matches!(err, StoreError::InvalidId(_)), "{err}");
        assert_eq!(p.bus().count().unwrap(), 2, "log unchanged");
        assert_eq!(p.bus().head_seq().unwrap(), head);
        assert!(p.bus().get(E3).unwrap().is_none());
    }

    // Turn-3 (1): a DEPTH-CHANGING move under the brains root
    // (`brains/space` → `brains/team/space`) must give the bus the
    // catalog's `team/space` identity on plain reopen — never a name
    // inferred from the stale manifest's depth. The old name `space`
    // is then an ordinary routing tag and must survive; both spellings
    // of the new source stay implicit.
    #[test]
    fn depth_changing_move_under_brains_root_keeps_authoritative_source() {
        let dir = tempfile::tempdir().unwrap();
        let brains = dir.path().join("brains");
        let p = Partition::create(&brains.join("space"), &manifest()).unwrap();
        drop(p);

        std::fs::create_dir_all(brains.join("team")).unwrap();
        let moved = brains.join("team").join("space");
        std::fs::rename(brains.join("space"), &moved).unwrap();

        let p = Partition::open(&moved).unwrap();
        assert_eq!(
            p.manifest().unwrap().brain.as_str(),
            "space",
            "manifest is stale"
        );
        assert_eq!(p.source_name().unwrap().as_str(), "team/space");
        let mut ev = NewEvent::new(E1, EventClass::Chat, "after move");
        ev.tags = vec![
            "team/space".into(),                 // current source, local
            "tester/testhost/team/space".into(), // current source, canonical
            "space".into(),                      // OLD name: explicit routing tag
            "other-brain".into(),
        ];
        let stored = p.bus().append(&ev).unwrap();
        assert_eq!(stored.tags, ["other-brain", "space"]);
        drop(p);

        // The explicit brains-root open agrees, and refuses a
        // directory outside that root.
        let p = Partition::open_in(&brains, &moved).unwrap();
        assert_eq!(p.source_name().unwrap().as_str(), "team/space");
        drop(p);
        assert!(Partition::open_in(&dir.path().join("elsewhere"), &moved).is_err());

        // Creation under a known root lands at the catalog address
        // with the full-depth source name from the start.
        let mut m = manifest();
        m.brain = BrainName::parse("team/fresh").unwrap();
        let p = Partition::create_in(&brains, &m).unwrap();
        assert_eq!(p.dir(), brains.join("team").join("fresh").as_path());
        assert_eq!(p.source_name().unwrap().as_str(), "team/fresh");
    }

    // Turn-3 (2): the legacy-key ownership lookup must be served by a
    // NOCASE index (no SCAN over every retained key on each append),
    // and the ownership table alone must answer for live, deleted,
    // migration-seeded, and post-migration keys of either case.
    #[test]
    fn legacy_key_ownership_lookup_is_indexed_and_case_insensitive_at_scale() {
        use crate::collections::{CollectionSchema, FieldKind, FieldSpec};
        let schema = CollectionSchema {
            fields: vec![FieldSpec {
                name: "note".into(),
                kind: FieldKind::Text,
                required: false,
                indexed: false,
                project: true,
            }],
        };
        let e1_lower = E1.to_lowercase();
        let e3_lower = E3.to_lowercase();
        const E4: &str = "01M8D0000000000000000000E4";

        // A mixed-case legacy document present at v3→v4 migration.
        let (dir, p) = partition();
        let path = dir.path().join("space");
        {
            let conn = p.conn();
            conn.execute(
                "INSERT INTO collections (name, schema, description, created_at) \
                 VALUES ('events', ?1, 'legacy', '2026-01-01T00:00:00Z')",
                params![serde_json::to_string(&schema).unwrap()],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO documents (collection, key, body, created_at, updated_at) \
                 VALUES ('events', ?1, '{\"note\":\"legacy doc\"}', \
                         '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
                params![e1_lower],
            )
            .unwrap();
        }
        drop(p);
        let raw = Connection::open(path.join("state.sqlite")).unwrap();
        raw.execute_batch(
            "DROP TABLE bus_legacy_keys; DROP TABLE bus_outbox; DROP TABLE bus_acks; \
             DROP TABLE bus_event_tags; DROP TABLE bus_events_archive; DROP TABLE bus_events; \
             UPDATE manifest SET value = '3' WHERE key = 'schema_version'; \
             PRAGMA user_version = 3;",
        )
        .unwrap();
        drop(raw);

        let p = Partition::open(&path).unwrap();
        // Migration-seeded, still live: the canonical-case event refuses.
        assert!(p
            .bus()
            .append(&NewEvent::new(E1, EventClass::Chat, "bus"))
            .is_err());
        // Deleted: ownership survives, recreation under its own key works.
        assert!(p.collections().delete("events", &e1_lower).unwrap());
        assert!(p
            .bus()
            .append(&NewEvent::new(E1, EventClass::Chat, "bus"))
            .is_err());
        p.collections()
            .put("events", &e1_lower, serde_json::json!({"note": "back"}))
            .unwrap();
        assert!(p.collections().delete("events", &e1_lower).unwrap());
        // First claimed post-migration, in lowercase: same ownership.
        p.collections()
            .put("events", &e3_lower, serde_json::json!({"note": "post-v4"}))
            .unwrap();
        assert!(p.collections().delete("events", &e3_lower).unwrap());
        assert!(p
            .bus()
            .append(&NewEvent::new(E3, EventClass::Chat, "bus"))
            .is_err());

        // Thousands of retained keys: an unrelated append must not pay
        // for them. The ownership table is NOCASE-indexed and the
        // lookup the append runs is a SEARCH, never a SCAN.
        {
            let mut conn = p.conn();
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .unwrap();
            for i in 0..5_000 {
                tx.execute(
                    "INSERT OR IGNORE INTO bus_legacy_keys (key) VALUES (?1)",
                    params![format!("retained-{i:05}")],
                )
                .unwrap();
            }
            tx.commit().unwrap();
        }
        let (table_sql, plan) = {
            let conn = p.conn();
            let table_sql: String = conn
                .query_row(
                    "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'bus_legacy_keys'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            // Explain the very SQL the append runs (the constant),
            // not a copy that could drift from it.
            let mut stmt = conn
                .prepare(&format!("EXPLAIN QUERY PLAN {LEGACY_OWNED_SQL}"))
                .unwrap();
            let rows = stmt
                .query_map(params![E1], |r| r.get::<_, String>(3))
                .unwrap();
            let plan: Vec<String> = rows.map(|r| r.unwrap()).collect();
            (table_sql, plan)
        };
        assert!(
            table_sql.to_uppercase().contains("COLLATE NOCASE"),
            "ownership key must carry the lookup collation: {table_sql}"
        );
        assert!(
            plan.iter().any(|d| d.contains("SEARCH bus_legacy_keys")),
            "ownership lookup must search the index: {plan:?}"
        );
        assert!(
            !plan.iter().any(|d| d.contains("SCAN bus_legacy_keys")),
            "ownership lookup must not scan retained keys: {plan:?}"
        );
        p.bus()
            .append(&NewEvent::new(E4, EventClass::Chat, "unrelated"))
            .unwrap();
        assert_eq!(p.bus().count().unwrap(), 1);
    }

    // Turn-4: a brain name with a literal `brains` segment
    // (`team/brains/space` at `brains/team/brains/space`) has TWO
    // plausible brains roots from the path alone. The known-root
    // forms (create_in/open_in) identify it exactly; a plain
    // `open` of the same unchanged directory must NOT silently bind
    // the nearest-root source `space` — a tagged append refuses
    // until an explicit source is supplied, so the routing tag
    // `space` is never dropped and no source spelling is stored.
    #[test]
    fn literal_brains_segment_plain_reopen_refuses_tagged_append_until_named() {
        let dir = tempfile::tempdir().unwrap();
        let brains = dir.path().join("brains");
        let mut m = manifest();
        m.brain = BrainName::parse("team/brains/space").unwrap();
        let text_tags = || {
            vec![
                "space".into(),
                "team/brains/space".into(),
                "tester/testhost/team/brains/space".into(),
                "other-brain".into(),
            ]
        };

        let p = Partition::create_in(&brains, &m).unwrap();
        let path = brains.join("team").join("brains").join("space");
        assert_eq!(p.dir(), path.as_path());
        assert_eq!(p.source_name().unwrap().as_str(), "team/brains/space");
        let mut ev = NewEvent::new(E1, EventClass::Chat, "created");
        ev.tags = text_tags();
        let stored = p.bus().append(&ev).unwrap();
        assert_eq!(stored.tags, ["other-brain", "space"]);
        drop(p);

        // Known-root reopen agrees exactly.
        let p = Partition::open_in(&brains, &path).unwrap();
        assert_eq!(p.source_name().unwrap().as_str(), "team/brains/space");
        let mut ev = NewEvent::new(E2, EventClass::Chat, "known root");
        ev.tags = text_tags();
        let stored = p.bus().append(&ev).unwrap();
        assert_eq!(stored.tags, ["other-brain", "space"]);
        drop(p);

        // Plain reopen of the SAME unchanged partition: no silent
        // `space` binding. Source resolution refuses, a tagged
        // append refuses and writes nothing, an untagged append
        // needs no source and still works.
        let p = Partition::open(&path).unwrap();
        let err = p.source_name().unwrap_err();
        assert!(
            matches!(
                &err,
                StoreError::AmbiguousSourceName { candidates, .. }
                    if candidates == &["team/brains/space".to_string(), "space".to_string()]
            ),
            "ambiguous source must refuse naming both candidates: {err}"
        );
        let count_before = p.bus().count().unwrap();
        let head_before = p.bus().head_seq().unwrap();
        let mut ev = NewEvent::new(E3, EventClass::Chat, "plain reopen");
        ev.tags = text_tags();
        let err = p.bus().append(&ev).unwrap_err();
        assert!(
            matches!(err, StoreError::AmbiguousSourceName { .. }),
            "tagged append must fail closed on an ambiguous source: {err}"
        );
        assert_eq!(p.bus().count().unwrap(), count_before);
        assert_eq!(p.bus().head_seq().unwrap(), head_before);
        assert!(p.bus().get(E3).unwrap().is_none());
        let untagged = p
            .bus()
            .append(&NewEvent::new(E3, EventClass::Chat, "untagged"))
            .unwrap();
        assert!(untagged.tags.is_empty());

        // An explicit source on the same handle restores tagged
        // appends with the correct implicit-source filtering.
        p.set_source_name(BrainName::parse("team/brains/space").unwrap());
        const E4: &str = "01M8D0000000000000000000E4";
        let mut ev = NewEvent::new(E4, EventClass::Chat, "named");
        ev.tags = text_tags();
        let stored = p.bus().append(&ev).unwrap();
        assert_eq!(stored.tags, ["other-brain", "space"]);
    }

    // Turn-5/6: the SAME `brains/team/brains/space` partition must
    // get the SAME source identity however its path is spelled.
    // A relative spelling from the brains root and a `..` spelling
    // must not silently bind `Known(space)` (or any other wrong
    // single candidate): each yields exactly the absolute spelling's
    // Ambiguous identity, a tagged append refuses with zero rows,
    // and an untagged append still works on the ambiguous handle.
    #[test]
    fn relative_and_dotdot_spellings_of_literal_brains_partition_stay_ambiguous() {
        let dir = tempfile::tempdir().unwrap();
        let brains = dir.path().join("brains");
        let mut m = manifest();
        m.brain = BrainName::parse("team/brains/space").unwrap();
        let p = Partition::create_in(&brains, &m).unwrap();
        let path = brains.join("team").join("brains").join("space");
        assert_eq!(p.dir(), path.as_path());
        drop(p);

        let text_tags = || {
            vec![
                "space".into(),
                "team/brains/space".into(),
                "tester/testhost/team/brains/space".into(),
                "other-brain".into(),
            ]
        };
        let assert_ambiguous = |p: &Partition, spelling: &str| {
            let err = p.source_name().unwrap_err();
            assert!(
                matches!(
                    &err,
                    StoreError::AmbiguousSourceName { candidates, .. }
                        if candidates == &["team/brains/space".to_string(), "space".to_string()]
                ),
                "{spelling} spelling must stay ambiguous with the absolute candidates: {err}"
            );
            let mut ev = NewEvent::new(E1, EventClass::Chat, "tagged");
            ev.tags = text_tags();
            let err = p.bus().append(&ev).unwrap_err();
            assert!(
                matches!(err, StoreError::AmbiguousSourceName { .. }),
                "{spelling} spelling tagged append must fail closed: {err}"
            );
            assert_eq!(p.bus().count().unwrap(), 0, "{spelling}: zero rows");
            assert_eq!(p.bus().head_seq().unwrap(), 0, "{spelling}: zero rows");
            assert!(p.bus().get(E1).unwrap().is_none(), "{spelling}: zero rows");
        };

        // Absolute baseline.
        let p = Partition::open(&path).unwrap();
        assert_ambiguous(&p, "absolute");
        drop(p);

        // `..` spelling of the same directory: the parent component
        // resolves away, never into an extra `team/` segment.
        let dotdot = brains
            .join("team")
            .join("..")
            .join("team")
            .join("brains")
            .join("space");
        let p = Partition::open(&dotdot).unwrap();
        assert_ambiguous(&p, "dotdot");
        drop(p);

        // Known-root open of that same `..` spelling is still exact.
        let p = Partition::open_in(&brains, &dotdot).unwrap();
        assert_eq!(p.source_name().unwrap().as_str(), "team/brains/space");
        drop(p);

        // Relative spelling from the brains root itself: anchored to
        // the cwd at open, so the outer `brains/` root is visible
        // and the identity is the same Ambiguous one — never
        // `Known(space)` from the inner root alone.
        let _lock = CWD_LOCK.lock().unwrap();
        let _cwd = CwdGuard(std::env::current_dir().unwrap());
        std::env::set_current_dir(&brains).unwrap();
        let p = Partition::open(std::path::Path::new("team/brains/space")).unwrap();
        assert_ambiguous(&p, "relative");
        // An untagged append needs no source and still works.
        let untagged = p
            .bus()
            .append(&NewEvent::new(E2, EventClass::Chat, "untagged"))
            .unwrap();
        assert!(untagged.tags.is_empty());
        assert_eq!(p.bus().count().unwrap(), 1);
        drop(p);
    }

    // A brains root reached through a symlink keeps its lexical
    // catalog identity: resolution anchors and resolves `..` but
    // does not canonicalize the symlink away (its target is not
    // named `brains`, so the catalog name would vanish and a
    // depth-changing move would fall back to the stale manifest).
    #[cfg(unix)]
    #[test]
    fn symlinked_brains_root_keeps_lexical_catalog_identity() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("store");
        let p = Partition::create(&store.join("space"), &manifest()).unwrap();
        drop(p);
        std::fs::create_dir_all(store.join("team")).unwrap();
        std::fs::rename(store.join("space"), store.join("team").join("space")).unwrap();
        std::os::unix::fs::symlink(&store, dir.path().join("brains")).unwrap();

        let p = Partition::open(&dir.path().join("brains/team/space")).unwrap();
        assert_eq!(p.source_name().unwrap().as_str(), "team/space");
        let mut ev = NewEvent::new(E1, EventClass::Chat, "via symlink root");
        ev.tags = vec![
            "team/space".into(),
            "tester/testhost/team/space".into(),
            "space".into(),
            "other-brain".into(),
        ];
        let stored = p.bus().append(&ev).unwrap();
        assert_eq!(stored.tags, ["other-brain", "space"]);
        assert_eq!(p.bus().count().unwrap(), 1);
        drop(p);

        // Turn-7 (2): the same partition opened RELATIVE from inside
        // the symlinked root. `current_dir()` reports the physical
        // target (`store`), so the anchored path shows no `brains`
        // segment and the stale manifest depth would recover only
        // `space` — dropping the valid `space` routing tag. The
        // relative spelling `team/space` is a competing, fuller
        // candidate that cannot be tied down from the physical cwd,
        // so the tagged append must fail closed until named.
        let _lock = CWD_LOCK.lock().unwrap();
        let _cwd = CwdGuard(std::env::current_dir().unwrap());
        std::env::set_current_dir(dir.path().join("brains")).unwrap();
        let p = Partition::open(std::path::Path::new("team/space")).unwrap();
        assert_eq!(p.bus().count().unwrap(), 1, "same database as the alias");
        let err = p.source_name().unwrap_err();
        assert!(
            matches!(
                &err,
                StoreError::AmbiguousSourceName { candidates, .. }
                    if candidates == &["team/space".to_string(), "space".to_string()]
            ),
            "relative open inside a symlinked root must not bind the stale tail: {err}"
        );
        let mut ev = NewEvent::new(E2, EventClass::Chat, "tagged from inside alias");
        ev.tags = vec![
            "space".into(),
            "team/space".into(),
            "tester/testhost/team/space".into(),
            "other-brain".into(),
        ];
        let err = p.bus().append(&ev).unwrap_err();
        assert!(
            matches!(err, StoreError::AmbiguousSourceName { .. }),
            "tagged append must fail closed, not drop `space`: {err}"
        );
        assert_eq!(p.bus().count().unwrap(), 1, "zero rows on refusal");
        assert!(p.bus().get(E2).unwrap().is_none());
        let untagged = p
            .bus()
            .append(&NewEvent::new(E2, EventClass::Chat, "untagged"))
            .unwrap();
        assert!(untagged.tags.is_empty());
        p.set_source_name(BrainName::parse("team/space").unwrap());
        let mut ev = NewEvent::new(E3, EventClass::Chat, "named");
        ev.tags = vec![
            "space".into(),
            "team/space".into(),
            "tester/testhost/team/space".into(),
            "other-brain".into(),
        ];
        let stored = p.bus().append(&ev).unwrap();
        assert_eq!(stored.tags, ["other-brain", "space"]);
    }

    // Turn-7 (1): a symlink followed by `..` designates, by OS
    // traversal, a DIFFERENT directory than the lexical pop.
    // `brains/link/../space` (link → `vault/sub`) means
    // `vault/space`, never the lexical `brains/space`. Partition
    // I/O must reach only the designated partition; the lexical
    // catalog name `space` belongs to the OTHER partition, so it
    // cannot be tied to the opened directory and tagged appends
    // fail closed until the source is named. A missing
    // intermediate still fails instead of resolving lexically.
    #[cfg(unix)]
    #[test]
    fn symlink_dotdot_opens_designated_partition_not_lexical_one() {
        let dir = tempfile::tempdir().unwrap();
        let brains = dir.path().join("brains");
        let vault = dir.path().join("vault");
        let wrong = Partition::create(&brains.join("space"), &manifest()).unwrap();
        drop(wrong);
        let designated = Partition::create(&vault.join("space"), &manifest()).unwrap();
        drop(designated);
        std::fs::create_dir_all(vault.join("sub")).unwrap();
        std::os::unix::fs::symlink(vault.join("sub"), brains.join("link")).unwrap();

        // A missing intermediate is ENOENT by traversal; the
        // lexical `brains/space` partition must not be opened.
        let missing = brains.join("absent").join("..").join("space");
        let err = Partition::open(&missing).unwrap_err();
        assert!(
            matches!(err, StoreError::NotAPartition(_)),
            "missing intermediate must fail: {err}"
        );

        let p = Partition::open(&brains.join("link").join("..").join("space")).unwrap();
        p.bus()
            .append(&NewEvent::new(E1, EventClass::Chat, "designated"))
            .unwrap();
        assert_eq!(p.bus().count().unwrap(), 1);
        assert!(
            p.source_name().is_err(),
            "the lexical `space` names the other partition and must not bind"
        );
        let mut ev = NewEvent::new(E2, EventClass::Chat, "tagged");
        ev.tags = vec![
            "space".into(),
            "tester/testhost/space".into(),
            "other-brain".into(),
        ];
        assert!(
            p.bus().append(&ev).is_err(),
            "untied source must fail closed on a tagged append"
        );
        assert_eq!(p.bus().count().unwrap(), 1, "zero rows on refusal");
        assert!(p.bus().get(E2).unwrap().is_none());

        p.set_source_name(BrainName::parse("space").unwrap());
        let stored = p.bus().append(&ev).unwrap();
        assert_eq!(stored.tags, ["other-brain"]);
        drop(p);

        // Every append reached only the designated partition.
        let designated = Partition::open(&vault.join("space")).unwrap();
        assert_eq!(designated.bus().count().unwrap(), 2);
        assert_eq!(
            designated.bus().get(E1).unwrap().unwrap().body,
            "designated"
        );
        assert!(designated.bus().get(E2).unwrap().is_some());
        drop(designated);
        let wrong = Partition::open(&brains.join("space")).unwrap();
        assert_eq!(wrong.bus().count().unwrap(), 0);
        assert!(wrong.bus().get(E1).unwrap().is_none());
    }

    // Turn-5/6, the review's ordinary-directory case: with an
    // existing ordinary `team` directory, `brains/team/../space`
    // opens `brains/space` — its source is `space`, never the
    // `team/space` a component filter that discards `..` invents.
    #[test]
    fn dotdot_spelling_of_ordinary_partition_resolves_to_real_source() {
        let dir = tempfile::tempdir().unwrap();
        let brains = dir.path().join("brains");
        let p = Partition::create(&brains.join("space"), &manifest()).unwrap();
        drop(p);
        std::fs::create_dir_all(brains.join("team")).unwrap();

        let p = Partition::open(&brains.join("team").join("..").join("space")).unwrap();
        assert_eq!(p.source_name().unwrap().as_str(), "space");
        let mut ev = NewEvent::new(E1, EventClass::Chat, "via dotdot");
        ev.tags = vec![
            "space".into(),                 // real source: implicit
            "tester/testhost/space".into(), // canonical source: implicit
            "team/space".into(),            // NOT the source: survives
            "other-brain".into(),
        ];
        let stored = p.bus().append(&ev).unwrap();
        assert_eq!(stored.tags, ["other-brain", "team/space"]);
    }

    // Turn-8 (2): `open_in` must address through the caller's root
    // AS TRAVERSED BY THE OS, not its lexical `..` pop.
    // `brains/link/..` (link → `vault/sub`) designates `vault`, so
    // the name `space` under that root is `vault/space` — never
    // `brains/space`. The mismatched pair refuses BEFORE the
    // caller's database is opened or migrated; the correctly
    // addressed spelling under the same root recovers exactly.
    #[cfg(unix)]
    #[test]
    fn open_in_refuses_partition_outside_os_traversed_root_before_migrating() {
        let dir = tempfile::tempdir().unwrap();
        let brains = dir.path().join("brains");
        let vault = dir.path().join("vault");
        let wrong = Partition::create(&brains.join("space"), &manifest()).unwrap();
        drop(wrong);
        let designated = Partition::create(&vault.join("space"), &manifest()).unwrap();
        drop(designated);
        std::fs::create_dir_all(vault.join("sub")).unwrap();
        std::os::unix::fs::symlink(vault.join("sub"), brains.join("link")).unwrap();

        // Downgrade the caller's partition to a genuine v3 shape:
        // any open would migrate it to v4, so a still-v3 database
        // afterwards proves the refusal happened before opening.
        {
            let raw = Connection::open(brains.join("space").join("state.sqlite")).unwrap();
            raw.execute_batch(
                "DROP TABLE bus_legacy_keys; DROP TABLE bus_outbox; DROP TABLE bus_acks; \
                 DROP TABLE bus_event_tags; DROP TABLE bus_events_archive; DROP TABLE bus_events; \
                 UPDATE manifest SET value = '3' WHERE key = 'schema_version'; \
                 PRAGMA user_version = 3;",
            )
            .unwrap();
        }

        let root = brains.join("link").join("..");
        let err = Partition::open_in(&root, &brains.join("space")).unwrap_err();
        assert!(
            matches!(err, StoreError::UntiedSourceName { .. }),
            "a partition outside the OS-traversed root must refuse untied: {err}"
        );
        let version: i32 = Connection::open(brains.join("space").join("state.sqlite"))
            .unwrap()
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(version, 3, "refusal must precede opening/migrating");

        // The same root correctly addressed reaches only the
        // designated partition and names it exactly.
        let p = Partition::open_in(&root, &brains.join("link").join("..").join("space")).unwrap();
        assert_eq!(p.source_name().unwrap().as_str(), "space");
        p.bus()
            .append(&NewEvent::new(E1, EventClass::Chat, "designated"))
            .unwrap();
        drop(p);
        let designated = Partition::open(&vault.join("space")).unwrap();
        assert_eq!(designated.bus().count().unwrap(), 1);
    }

    // Turn-8 (1): equivalent relative spellings from inside a
    // symlinked brains root reach the same databases as
    // `team/space` but lose the catalog alias in different ways —
    // a leading `..` the old relative candidate rejected, and a
    // literal inner `brains` segment the old scan mistook for the
    // root. Neither may silently bind the stale `space`: tagged
    // appends fail closed with zero rows, untagged appends work,
    // and an explicit source recovers the full catalog name.
    #[cfg(unix)]
    #[test]
    fn equivalent_relative_spellings_from_inside_symlinked_root_fail_closed() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("store");
        let p = Partition::create(&store.join("team").join("space"), &manifest()).unwrap();
        drop(p);
        let p = Partition::create(
            &store.join("team").join("brains").join("space"),
            &manifest(),
        )
        .unwrap();
        drop(p);
        std::os::unix::fs::symlink(&store, dir.path().join("brains")).unwrap();

        let _lock = CWD_LOCK.lock().unwrap();
        let _cwd = CwdGuard(std::env::current_dir().unwrap());
        std::env::set_current_dir(dir.path().join("brains")).unwrap();

        // Leading-`..` spelling of the team/space database.
        let p = Partition::open(std::path::Path::new("../store/team/space")).unwrap();
        let err = p.source_name().unwrap_err();
        assert!(
            matches!(
                err,
                StoreError::AmbiguousSourceName { .. } | StoreError::UntiedSourceName { .. }
            ),
            "leading-.. spelling must not bind the stale tail: {err}"
        );
        let mut ev = NewEvent::new(E1, EventClass::Chat, "tagged via dotdot");
        ev.tags = vec!["space".into(), "team/space".into(), "other-brain".into()];
        assert!(p.bus().append(&ev).is_err(), "tagged append fails closed");
        assert_eq!(p.bus().count().unwrap(), 0, "zero rows on refusal");
        p.bus()
            .append(&NewEvent::new(E1, EventClass::Chat, "untagged"))
            .unwrap();
        p.set_source_name(BrainName::parse("team/space").unwrap());
        let mut ev = NewEvent::new(E2, EventClass::Chat, "named");
        ev.tags = vec!["space".into(), "team/space".into(), "other-brain".into()];
        let stored = p.bus().append(&ev).unwrap();
        assert_eq!(stored.tags, ["other-brain", "space"]);
        drop(p);

        // Literal inner `brains` segment: catalog name under the
        // alias root is `team/brains/space`, never `space`.
        let p = Partition::open(std::path::Path::new("team/brains/space")).unwrap();
        let err = p.source_name().unwrap_err();
        assert!(
            matches!(
                err,
                StoreError::AmbiguousSourceName { .. } | StoreError::UntiedSourceName { .. }
            ),
            "literal-brains spelling must not bind `space`: {err}"
        );
        let mut ev = NewEvent::new(E1, EventClass::Chat, "tagged via literal brains");
        ev.tags = vec![
            "space".into(),
            "team/brains/space".into(),
            "other-brain".into(),
        ];
        assert!(p.bus().append(&ev).is_err(), "tagged append fails closed");
        assert_eq!(p.bus().count().unwrap(), 0, "zero rows on refusal");
        p.bus()
            .append(&NewEvent::new(E1, EventClass::Chat, "untagged"))
            .unwrap();
        p.set_source_name(BrainName::parse("team/brains/space").unwrap());
        let mut ev = NewEvent::new(E2, EventClass::Chat, "named");
        ev.tags = vec![
            "space".into(),
            "team/brains/space".into(),
            "other-brain".into(),
        ];
        let stored = p.bus().append(&ev).unwrap();
        assert_eq!(stored.tags, ["other-brain", "space"]);
    }

    // Turn-8 (1), the plain-relative contract pinned as a pair:
    // a multi-segment relative spelling cannot prove a catalog
    // identity (the physical cwd may have lost a brains-root
    // alias), so without known catalog-root evidence it fails
    // closed for tagged appends — while the SAME standalone
    // partition by absolute spelling keeps the outside-tree
    // fallback, a single-segment relative spelling keeps the
    // fallback, and a multi-segment relative spelling from
    // inside a KNOWN catalog root (a braind home carrying
    // catalog.sqlite) is tied to that root and binds exactly.
    #[test]
    fn plain_relative_open_contract_standalone_and_tied_pairs() {
        let dir = tempfile::tempdir().unwrap();
        let standalone = dir.path().join("staging").join("space");
        let p = Partition::create(&standalone, &manifest()).unwrap();
        drop(p);
        let tied_path = dir.path().join("brains").join("team").join("space");
        let p = Partition::create(&tied_path, &manifest()).unwrap();
        drop(p);
        // The tied root is a genuine braind home: its catalog file
        // beside `brains/` is the known catalog-root evidence a
        // cwd-tied relative open binds from.
        init_catalog(dir.path());

        // Absolute standalone spelling: outside-tree fallback.
        let p = Partition::open(&standalone).unwrap();
        assert_eq!(p.source_name().unwrap().as_str(), "space");
        let mut ev = NewEvent::new(E1, EventClass::Chat, "absolute standalone");
        ev.tags = vec!["space".into(), "other-brain".into()];
        let stored = p.bus().append(&ev).unwrap();
        assert_eq!(stored.tags, ["other-brain"]);
        drop(p);

        let _lock = CWD_LOCK.lock().unwrap();
        let _cwd = CwdGuard(std::env::current_dir().unwrap());

        // Multi-segment relative standalone spelling: fail closed.
        std::env::set_current_dir(dir.path()).unwrap();
        let p = Partition::open(std::path::Path::new("staging/space")).unwrap();
        assert_eq!(p.bus().count().unwrap(), 1, "same database");
        let err = p.source_name().unwrap_err();
        assert!(
            matches!(
                err,
                StoreError::AmbiguousSourceName { .. } | StoreError::UntiedSourceName { .. }
            ),
            "multi-segment relative open cannot prove its source: {err}"
        );
        let mut ev = NewEvent::new(E2, EventClass::Chat, "tagged relative");
        ev.tags = vec!["space".into(), "other-brain".into()];
        assert!(p.bus().append(&ev).is_err(), "tagged append fails closed");
        assert_eq!(p.bus().count().unwrap(), 1, "zero rows on refusal");
        p.bus()
            .append(&NewEvent::new(E2, EventClass::Chat, "untagged"))
            .unwrap();
        drop(p);

        // Single-segment relative spelling: the fallback stands.
        std::env::set_current_dir(dir.path().join("staging")).unwrap();
        let p = Partition::open(std::path::Path::new("space")).unwrap();
        assert_eq!(p.source_name().unwrap().as_str(), "space");
        let mut ev = NewEvent::new(E3, EventClass::Chat, "single segment");
        ev.tags = vec!["space".into(), "other-brain".into()];
        let stored = p.bus().append(&ev).unwrap();
        assert_eq!(stored.tags, ["other-brain"]);
        drop(p);

        // Multi-segment relative from a real brains root: tied.
        std::env::set_current_dir(dir.path().join("brains")).unwrap();
        let p = Partition::open(std::path::Path::new("team/space")).unwrap();
        assert_eq!(p.source_name().unwrap().as_str(), "team/space");
        let mut ev = NewEvent::new(E1, EventClass::Chat, "tied relative");
        ev.tags = vec!["space".into(), "team/space".into(), "other-brain".into()];
        let stored = p.bus().append(&ev).unwrap();
        assert_eq!(stored.tags, ["other-brain", "space"]);
    }

    // Fresh-review (5): the ack write path canonicalizes its
    // event_id — malformed input refuses and leaves bus_acks
    // unchanged; lowercase valid input records the canonical id.
    #[test]
    fn record_ack_refuses_malformed_event_ids() {
        let (_d, p) = partition();
        p.bus()
            .append(&NewEvent::new(E1, EventClass::Chat, "x"))
            .unwrap();
        let err = p
            .bus()
            .record_ack("not-a-ulid", "agent-a", AckState::Read)
            .unwrap_err();
        assert!(
            matches!(err, StoreError::InvalidId(_)),
            "malformed ack id refuses as InvalidId: {err}"
        );
        let n: i64 = p
            .conn()
            .query_row("SELECT COUNT(*) FROM bus_acks", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 0, "a refused ack writes nothing");
        p.bus()
            .record_ack(&E1.to_lowercase(), "agent-a", AckState::Read)
            .unwrap();
        let stored: String = p
            .conn()
            .query_row("SELECT event_id FROM bus_acks", [], |r| r.get(0))
            .unwrap();
        assert_eq!(stored, E1, "the stored ack id is canonical");
    }

    // Fresh-review (6): a created_at whose UTC normalization
    // crosses out of the four-digit year range refuses — the
    // stored spelling must stay parseable by the store's own
    // RFC 3339 parser.
    #[test]
    fn created_at_normalized_year_must_stay_four_digits() {
        let (_d, p) = partition();
        for (id, ts) in [
            (E1, "9999-12-31T23:59:59-01:00"), // UTC year 10000
            (E2, "0000-01-01T00:00:00+01:00"), // UTC year -1
        ] {
            let mut ev = NewEvent::new(id, EventClass::Chat, "x");
            ev.created_at = Some(ts.into());
            let err = p.bus().append(&ev).unwrap_err();
            assert!(
                matches!(err, StoreError::InvalidTimestamp(_)),
                "{ts} must refuse as InvalidTimestamp: {err}"
            );
        }
        assert_eq!(p.bus().count().unwrap(), 0, "refusals write nothing");
        // Offsets landing just inside each boundary still accept.
        let mut hi = NewEvent::new(E1, EventClass::Chat, "hi");
        hi.created_at = Some("9999-12-31T23:59:59+01:00".into());
        let ev = p.bus().append(&hi).unwrap();
        assert_eq!(ev.created_at, "9999-12-31T22:59:59+00:00");
        assert!(chrono::DateTime::parse_from_rfc3339(&ev.created_at).is_ok());
        let mut lo = NewEvent::new(E2, EventClass::Chat, "lo");
        lo.created_at = Some("0000-01-01T00:00:00-01:00".into());
        let ev = p.bus().append(&lo).unwrap();
        assert!(chrono::DateTime::parse_from_rfc3339(&ev.created_at).is_ok());
    }

    // Fresh-review (3): plain create derives its source identity
    // from the designated directory under the same rules as plain
    // open — a partition created at brains/team/space with
    // manifest name `space` stamps `team/space` on BOTH the
    // creation handle and a reopened one, so the same tagged
    // append keeps the same routing rows.
    #[test]
    fn plain_create_source_identity_agrees_with_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("brains").join("team").join("space");
        let created = Partition::create(&path, &manifest()).unwrap();
        assert_eq!(created.source_name().unwrap().as_str(), "team/space");
        let mut ev = NewEvent::new(E1, EventClass::Chat, "on creation");
        ev.tags = vec!["space".into(), "team/space".into(), "other-brain".into()];
        let on_create = created.bus().append(&ev).unwrap();
        assert_eq!(on_create.tags, ["other-brain", "space"]);
        drop(created);

        let reopened = Partition::open(&path).unwrap();
        assert_eq!(reopened.source_name().unwrap().as_str(), "team/space");
        let mut ev = NewEvent::new(E2, EventClass::Chat, "on reopen");
        ev.tags = vec!["space".into(), "team/space".into(), "other-brain".into()];
        let on_reopen = reopened.bus().append(&ev).unwrap();
        assert_eq!(on_reopen.tags, on_create.tags);
    }

    // Fresh-review (2): a leading `..` is a real component of the
    // relative spelling: `../space` from a sibling of the
    // partition is NOT the single-Normal-component exception.
    // From a physical cwd outside any brains root it is untied
    // (tagged refusal, untagged success, open_in recovery); from
    // inside a KNOWN catalog root (a braind home carrying
    // catalog.sqlite) whose tree still CONTAINS the destination
    // it stays tied and binds exactly.
    #[cfg(unix)]
    #[test]
    fn leading_parentdir_relative_open_is_not_single_segment() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("store");
        let p = Partition::create(&store.join("team").join("space"), &manifest()).unwrap();
        drop(p);
        std::fs::create_dir_all(store.join("team").join("sibling")).unwrap();
        std::os::unix::fs::symlink(&store, dir.path().join("brains")).unwrap();
        let tied = dir.path().join("real").join("brains");
        let p = Partition::create(&tied.join("team").join("space"), &manifest()).unwrap();
        drop(p);
        std::fs::create_dir_all(tied.join("team").join("sibling")).unwrap();
        // The tied twin's root is a genuine braind home (catalog
        // file beside `brains/`) — the evidence its relative open
        // binds from; the aliased store above has none.
        init_catalog(&dir.path().join("real"));

        let _lock = CWD_LOCK.lock().unwrap();
        let _cwd = CwdGuard(std::env::current_dir().unwrap());

        std::env::set_current_dir(store.join("team").join("sibling")).unwrap();
        let p = Partition::open(std::path::Path::new("../space")).unwrap();
        let err = p.source_name().unwrap_err();
        assert!(
            matches!(
                err,
                StoreError::AmbiguousSourceName { .. } | StoreError::UntiedSourceName { .. }
            ),
            "../space must not bind the fallback `space`: {err}"
        );
        let mut ev = NewEvent::new(E1, EventClass::Chat, "tagged via dotdot");
        ev.tags = vec!["space".into(), "team/space".into(), "other-brain".into()];
        assert!(p.bus().append(&ev).is_err(), "tagged append fails closed");
        assert_eq!(p.bus().count().unwrap(), 0, "zero rows on refusal");
        p.bus()
            .append(&NewEvent::new(E1, EventClass::Chat, "untagged"))
            .unwrap();
        drop(p);

        // open_in through the alias root recovers team/space.
        let p = Partition::open_in(
            &dir.path().join("brains"),
            &dir.path().join("brains").join("team").join("space"),
        )
        .unwrap();
        assert_eq!(p.source_name().unwrap().as_str(), "team/space");
        let mut ev = NewEvent::new(E2, EventClass::Chat, "recovered");
        ev.tags = vec!["space".into(), "team/space".into(), "other-brain".into()];
        let stored = p.bus().append(&ev).unwrap();
        assert_eq!(stored.tags, ["other-brain", "space"]);
        drop(p);

        // The tied twin: cwd inside a real brains root and the
        // destination still inside that root binds team/space.
        std::env::set_current_dir(tied.join("team").join("sibling")).unwrap();
        let p = Partition::open(std::path::Path::new("../space")).unwrap();
        assert_eq!(p.source_name().unwrap().as_str(), "team/space");
        let mut ev = NewEvent::new(E1, EventClass::Chat, "tied dotdot");
        ev.tags = vec!["space".into(), "team/space".into(), "other-brain".into()];
        let stored = p.bus().append(&ev).unwrap();
        assert_eq!(stored.tags, ["other-brain", "space"]);
    }

    // Fresh-review (4): open_in/create_in anchor their relative
    // paths ONCE and retain the anchored directory: a later cwd
    // change cannot redirect lance_dir() away from the partition
    // whose SQLite side is open.
    #[test]
    fn known_root_relative_paths_retain_the_anchored_directory() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("elsewhere")).unwrap();

        let _lock = CWD_LOCK.lock().unwrap();
        let _cwd = CwdGuard(std::env::current_dir().unwrap());
        std::env::set_current_dir(dir.path()).unwrap();

        let created = Partition::create_in(std::path::Path::new("brains"), &manifest()).unwrap();
        assert_eq!(created.source_name().unwrap().as_str(), "space");
        let created_dir = created.dir().to_path_buf();
        let created_lance = created.lance_dir();
        assert!(
            created_dir.is_absolute(),
            "creation retains the anchored directory: {}",
            created_dir.display()
        );
        assert_eq!(
            std::fs::canonicalize(&created_dir).unwrap(),
            std::fs::canonicalize(dir.path().join("brains").join("space")).unwrap()
        );
        std::env::set_current_dir(dir.path().join("elsewhere")).unwrap();
        assert_eq!(
            created.lance_dir(),
            created_lance,
            "cwd cannot redirect lance"
        );
        created
            .bus()
            .append(&NewEvent::new(E1, EventClass::Chat, "anchored"))
            .unwrap();
        drop(created);

        std::env::set_current_dir(dir.path()).unwrap();
        let opened = Partition::open_in(
            std::path::Path::new("brains"),
            std::path::Path::new("brains/space"),
        )
        .unwrap();
        assert_eq!(
            opened.bus().count().unwrap(),
            1,
            "the checked partition opened"
        );
        let opened_lance = opened.lance_dir();
        std::env::set_current_dir(dir.path().join("elsewhere")).unwrap();
        assert_eq!(opened.lance_dir(), opened_lance);
        assert_eq!(
            std::fs::canonicalize(opened.dir()).unwrap(),
            std::fs::canonicalize(dir.path().join("brains").join("space")).unwrap()
        );
    }

    // Turn-2 (1): a spelling that normalizes to ZERO components
    // (`.` from inside the partition, or `child/..`) is not the
    // single-Normal-component exception. From inside an aliased
    // partition (`brains -> store`, catalog name `team/space`,
    // stale manifest `space`) it cannot prove a catalog identity:
    // tagged appends fail closed, untagged appends work, and
    // open_in through the alias root recovers `team/space`.
    #[cfg(unix)]
    #[test]
    fn zero_component_relative_open_inside_aliased_partition_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("store");
        let part = store.join("team").join("space");
        let p = Partition::create(&part, &manifest()).unwrap();
        drop(p);
        std::fs::create_dir_all(part.join("child")).unwrap();
        std::os::unix::fs::symlink(&store, dir.path().join("brains")).unwrap();

        let _lock = CWD_LOCK.lock().unwrap();
        let _cwd = CwdGuard(std::env::current_dir().unwrap());
        std::env::set_current_dir(&part).unwrap();

        for (count, (spelling, tagged_id, untagged_id)) in [
            (".", E1, E2),
            ("child/..", E3, "01M8D0000000000000000000E4"),
        ]
        .into_iter()
        .enumerate()
        {
            let p = Partition::open(std::path::Path::new(spelling)).unwrap();
            let err = p.source_name().unwrap_err();
            assert!(
                matches!(
                    err,
                    StoreError::AmbiguousSourceName { .. } | StoreError::UntiedSourceName { .. }
                ),
                "{spelling:?} must not bind the fallback `space`: {err}"
            );
            let mut ev = NewEvent::new(tagged_id, EventClass::Chat, "tagged zero-component");
            ev.tags = vec!["space".into(), "team/space".into(), "other-brain".into()];
            assert!(
                p.bus().append(&ev).is_err(),
                "{spelling:?} tagged append fails closed"
            );
            assert_eq!(p.bus().count().unwrap(), count, "zero rows on refusal");
            p.bus()
                .append(&NewEvent::new(untagged_id, EventClass::Chat, "untagged"))
                .unwrap();
            drop(p);
        }

        // Explicit-root recovery binds the full catalog name.
        let p = Partition::open_in(
            &dir.path().join("brains"),
            &dir.path().join("brains").join("team").join("space"),
        )
        .unwrap();
        assert_eq!(p.source_name().unwrap().as_str(), "team/space");
        let mut ev = NewEvent::new("01M8D0000000000000000000E5", EventClass::Chat, "recovered");
        ev.tags = vec!["space".into(), "team/space".into(), "other-brain".into()];
        let stored = p.bus().append(&ev).unwrap();
        assert_eq!(stored.tags, ["other-brain", "space"]);
    }

    // Turn-2 (2): a literal `brains` segment in the PHYSICAL cwd
    // cannot by itself establish the catalog root. With
    // `brains -> store` and catalog name `team/brains/sub/space`,
    // entering the inner `store/team/brains` and opening
    // `sub/space` must fail closed for tagged appends until
    // open_in supplies the root. The genuine-root twin — a real
    // braind home (its `catalog.sqlite` beside `brains/` is the
    // known catalog-root evidence) — still binds `sub/space`.
    #[cfg(unix)]
    #[test]
    fn inner_brains_segment_in_physical_cwd_cannot_impersonate_catalog_root() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("store");
        let aliased = store.join("team").join("brains").join("sub").join("space");
        let p = Partition::create(&aliased, &manifest()).unwrap();
        drop(p);
        std::os::unix::fs::symlink(&store, dir.path().join("brains")).unwrap();
        // Turn-3 (3): an EMPTY file at the inner root's catalog
        // path is not catalog-root evidence either.
        std::fs::write(store.join("team").join("catalog.sqlite"), b"").unwrap();

        // Genuine-root twin: a real home carrying catalog.sqlite.
        let home = dir.path().join("realhome");
        std::fs::create_dir_all(&home).unwrap();
        init_catalog(&home);
        let twin = home.join("brains").join("sub").join("space");
        let p = Partition::create(&twin, &manifest()).unwrap();
        drop(p);

        let _lock = CWD_LOCK.lock().unwrap();
        let _cwd = CwdGuard(std::env::current_dir().unwrap());

        std::env::set_current_dir(store.join("team").join("brains")).unwrap();
        let p = Partition::open(std::path::Path::new("sub/space")).unwrap();
        let err = p.source_name().unwrap_err();
        assert!(
            matches!(
                err,
                StoreError::AmbiguousSourceName { .. } | StoreError::UntiedSourceName { .. }
            ),
            "inner brains segment must not bind `sub/space`: {err}"
        );
        let mut ev = NewEvent::new(E1, EventClass::Chat, "tagged via inner brains");
        ev.tags = vec![
            "sub/space".into(),
            "team/brains/sub/space".into(),
            "other-brain".into(),
        ];
        assert!(p.bus().append(&ev).is_err(), "tagged append fails closed");
        assert_eq!(p.bus().count().unwrap(), 0, "zero rows on refusal");
        p.bus()
            .append(&NewEvent::new(E1, EventClass::Chat, "untagged"))
            .unwrap();
        drop(p);

        // Turn-3 (1): the SAME partition by its one-component
        // spelling from inside `sub/` — the `sub/space` candidate
        // is inferred from the cwd ancestors, so the
        // single-component fallback cannot bypass the
        // catalog-root evidence check: neither spelling drops the
        // distinct `sub/space` routing tag.
        std::env::set_current_dir(store.join("team").join("brains").join("sub")).unwrap();
        let p = Partition::open(std::path::Path::new("space")).unwrap();
        assert_eq!(p.bus().count().unwrap(), 1, "same partition as sub/space");
        let err = p.source_name().unwrap_err();
        assert!(
            matches!(
                err,
                StoreError::AmbiguousSourceName { .. } | StoreError::UntiedSourceName { .. }
            ),
            "one-component open must not bind `sub/space` from an unverified root: {err}"
        );
        let mut ev = NewEvent::new(E3, EventClass::Chat, "tagged one-component");
        ev.tags = vec![
            "sub/space".into(),
            "team/brains/sub/space".into(),
            "other-brain".into(),
        ];
        assert!(p.bus().append(&ev).is_err(), "tagged append fails closed");
        assert_eq!(p.bus().count().unwrap(), 1, "zero rows on refusal");
        assert!(p.bus().get(E3).unwrap().is_none());
        p.bus()
            .append(&NewEvent::new(E3, EventClass::Chat, "untagged"))
            .unwrap();
        drop(p);

        // Turn-3 (3): a FOREIGN database beside the inner root is
        // no evidence either — the same one-component open still
        // fails closed for tagged appends.
        write_foreign_catalog(&store.join("team"));
        std::env::set_current_dir(store.join("team").join("brains").join("sub")).unwrap();
        let p = Partition::open(std::path::Path::new("space")).unwrap();
        let mut ev = NewEvent::new(
            "01M8D0000000000000000000E4",
            EventClass::Chat,
            "tagged foreign",
        );
        ev.tags = vec!["sub/space".into(), "other-brain".into()];
        assert!(
            p.bus().append(&ev).is_err(),
            "foreign catalog.sqlite must not validate the inner root"
        );
        assert_eq!(p.bus().count().unwrap(), 2, "zero rows on refusal");
        drop(p);

        // open_in through the outer alias recovers the full name.
        let p = Partition::open_in(
            &dir.path().join("brains"),
            &dir.path()
                .join("brains")
                .join("team")
                .join("brains")
                .join("sub")
                .join("space"),
        )
        .unwrap();
        assert_eq!(p.source_name().unwrap().as_str(), "team/brains/sub/space");
        let mut ev = NewEvent::new(E2, EventClass::Chat, "recovered");
        ev.tags = vec![
            "sub/space".into(),
            "team/brains/sub/space".into(),
            "other-brain".into(),
        ];
        let stored = p.bus().append(&ev).unwrap();
        assert_eq!(stored.tags, ["other-brain", "sub/space"]);
        drop(p);

        // Genuine-root twin: tied relative open binds exactly.
        std::env::set_current_dir(home.join("brains")).unwrap();
        let p = Partition::open(std::path::Path::new("sub/space")).unwrap();
        assert_eq!(p.source_name().unwrap().as_str(), "sub/space");
        let mut ev = NewEvent::new(E1, EventClass::Chat, "tied twin");
        ev.tags = vec!["space".into(), "sub/space".into(), "other-brain".into()];
        let stored = p.bus().append(&ev).unwrap();
        assert_eq!(stored.tags, ["other-brain", "space"]);
        drop(p);

        // ... by its one-component spelling too: the candidate
        // inferred from the cwd ancestors is paired with the
        // VERIFIED root, so it binds the same `sub/space`.
        std::env::set_current_dir(home.join("brains").join("sub")).unwrap();
        let p = Partition::open(std::path::Path::new("space")).unwrap();
        assert_eq!(p.source_name().unwrap().as_str(), "sub/space");
        let mut ev = NewEvent::new(E2, EventClass::Chat, "tied one-component");
        ev.tags = vec!["space".into(), "sub/space".into(), "other-brain".into()];
        let stored = p.bus().append(&ev).unwrap();
        assert_eq!(stored.tags, ["other-brain", "space"]);
    }

    // Turn-3 (2): evidence for a VERIFIED outer root cannot
    // validate a name derived from an inner `brains` segment.
    // From a genuine home's brains directory,
    // `staging.v1/brains/sub/space` sits inside the verified
    // root, but its name relative to THAT root is invalid (the
    // dot segment — the catalog walk skips `staging.v1`
    // entirely), so the inner `sub/space` candidate must never
    // be accepted on the outer root's evidence: tagged appends
    // fail closed until an explicit source is supplied.
    #[test]
    fn verified_outer_root_cannot_validate_inner_root_derived_name() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        init_catalog(&home);
        let part = home
            .join("brains")
            .join("staging.v1")
            .join("brains")
            .join("sub")
            .join("space");
        let p = Partition::create(&part, &manifest()).unwrap();
        drop(p);

        // Absolute spelling: the verified outer root owns the
        // evidence, and its relative name is unaddressable.
        let p = Partition::open(&part).unwrap();
        let err = p.source_name().unwrap_err();
        assert!(
            matches!(err, StoreError::UntiedSourceName { .. }),
            "absolute open must not fall through to inner `sub/space`: {err}"
        );
        drop(p);

        let _lock = CWD_LOCK.lock().unwrap();
        let _cwd = CwdGuard(std::env::current_dir().unwrap());
        std::env::set_current_dir(home.join("brains")).unwrap();
        let p = Partition::open(std::path::Path::new("staging.v1/brains/sub/space")).unwrap();
        let err = p.source_name().unwrap_err();
        assert!(
            matches!(err, StoreError::UntiedSourceName { .. }),
            "invalid verified-root-relative name requires an explicit source: {err}"
        );
        let mut ev = NewEvent::new(E1, EventClass::Chat, "tagged staging");
        ev.tags = vec!["sub/space".into(), "other-brain".into()];
        assert!(p.bus().append(&ev).is_err(), "tagged append fails closed");
        assert_eq!(p.bus().count().unwrap(), 0, "zero rows on refusal");
        assert!(p.bus().get(E1).unwrap().is_none());
        p.bus()
            .append(&NewEvent::new(E1, EventClass::Chat, "untagged"))
            .unwrap();

        // An explicit source is the recovery: only the supplied
        // name is then the implicit one.
        p.set_source_name(BrainName::parse("sub/space").unwrap());
        let mut ev = NewEvent::new(E2, EventClass::Chat, "explicit");
        ev.tags = vec!["space".into(), "sub/space".into(), "other-brain".into()];
        let stored = p.bus().append(&ev).unwrap();
        assert_eq!(stored.tags, ["other-brain", "space"]);
    }

    // Turn-2 (3): when the cwd cannot be read (deleted cwd), any
    // input that requires anchoring refuses with the cwd io error
    // BEFORE filesystem access; absolute inputs proceed and the
    // retained directory is never relative.
    #[cfg(unix)]
    #[test]
    fn failed_cwd_snapshot_refuses_relative_paths_before_io() {
        let dir = tempfile::tempdir().unwrap();
        let existing = dir.path().join("space");
        let p = Partition::create(&existing, &manifest()).unwrap();
        drop(p);
        let brains = dir.path().join("brains");
        let p = Partition::create_in(&brains, &manifest()).unwrap();
        drop(p);
        let doomed = dir.path().join("doomed");
        std::fs::create_dir_all(&doomed).unwrap();

        let _lock = CWD_LOCK.lock().unwrap();
        let _cwd = CwdGuard(std::env::current_dir().unwrap());
        std::env::set_current_dir(&doomed).unwrap();
        std::fs::remove_dir(&doomed).unwrap();
        assert!(
            std::env::current_dir().is_err(),
            "precondition: the cwd is gone, so anchoring cannot be read"
        );

        // Relative inputs: the cwd error itself, not a path verdict.
        let err = Partition::open(std::path::Path::new("space")).unwrap_err();
        assert!(matches!(err, StoreError::Io(_)), "open relative: {err}");
        let err =
            Partition::open_in(std::path::Path::new("brains"), &brains.join("space")).unwrap_err();
        assert!(matches!(err, StoreError::Io(_)), "open_in relative: {err}");
        let err = Partition::create(std::path::Path::new("fresh"), &manifest()).unwrap_err();
        assert!(matches!(err, StoreError::Io(_)), "create relative: {err}");
        let err = Partition::create_in(std::path::Path::new("brains"), &manifest()).unwrap_err();
        assert!(
            matches!(err, StoreError::Io(_)),
            "create_in relative: {err}"
        );
        assert!(
            !existing.join("fresh").exists() && !dir.path().join("fresh").exists(),
            "a refused relative create writes nothing"
        );

        // Absolute inputs proceed independently of the cwd.
        let p = Partition::open(&existing).unwrap();
        assert!(p.dir().is_absolute(), "retained dir is absolute");
        drop(p);
        let p = Partition::open_in(&brains, &brains.join("space")).unwrap();
        assert!(p.dir().is_absolute(), "retained dir is absolute");
        drop(p);
        let fresh = dir.path().join("fresh-absolute");
        let p = Partition::create(&fresh, &manifest()).unwrap();
        assert_eq!(p.dir(), fresh.as_path());
        assert!(p.lance_dir().is_absolute());
    }

    // Turn-4 (1): a partition literally named `brains` is a
    // TERMINAL segment, not an explicit root: `open("brains")`
    // from inside the inner `sub/` spells no root/suffix pair, so
    // the first-component-`brains` exception cannot validate the
    // unverified inner root's `sub/brains` candidate. Tagged
    // appends fail closed exactly as for `open("space")`, and
    // open_in through the alias root recovers
    // `team/brains/sub/brains` without dropping the distinct
    // `sub/brains` tag.
    #[cfg(unix)]
    #[test]
    fn terminal_partition_named_brains_grants_no_explicit_root_exception() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("store");
        let part = store.join("team").join("brains").join("sub").join("brains");
        let p = Partition::create(&part, &manifest()).unwrap();
        drop(p);
        std::os::unix::fs::symlink(&store, dir.path().join("brains")).unwrap();

        let _lock = CWD_LOCK.lock().unwrap();
        let _cwd = CwdGuard(std::env::current_dir().unwrap());
        std::env::set_current_dir(store.join("team").join("brains").join("sub")).unwrap();
        let p = Partition::open(std::path::Path::new("brains")).unwrap();
        let err = p.source_name().unwrap_err();
        assert!(
            matches!(
                err,
                StoreError::AmbiguousSourceName { .. } | StoreError::UntiedSourceName { .. }
            ),
            "terminal `brains` must not bind `sub/brains`: {err}"
        );
        let mut ev = NewEvent::new(E1, EventClass::Chat, "tagged terminal brains");
        ev.tags = vec![
            "sub/brains".into(),
            "team/brains/sub/brains".into(),
            "other-brain".into(),
        ];
        assert!(p.bus().append(&ev).is_err(), "tagged append fails closed");
        assert_eq!(p.bus().count().unwrap(), 0, "zero rows on refusal");
        assert!(p.bus().get(E1).unwrap().is_none());
        p.bus()
            .append(&NewEvent::new(E1, EventClass::Chat, "untagged"))
            .unwrap();
        drop(p);

        let p = Partition::open_in(
            &dir.path().join("brains"),
            &dir.path()
                .join("brains")
                .join("team")
                .join("brains")
                .join("sub")
                .join("brains"),
        )
        .unwrap();
        assert_eq!(p.source_name().unwrap().as_str(), "team/brains/sub/brains");
        let mut ev = NewEvent::new(E2, EventClass::Chat, "recovered");
        ev.tags = vec![
            "sub/brains".into(),
            "team/brains/sub/brains".into(),
            "other-brain".into(),
        ];
        let stored = p.bus().append(&ev).unwrap();
        assert_eq!(stored.tags, ["other-brain", "sub/brains"]);
    }

    // Turn-4 (2): cwd eligibility comes from the SAME candidate
    // that produced the selected name. A genuine braind home
    // nested under an unrelated outer `brains` ancestor
    // (`srv/brains/work/.braind`) binds its own verified root:
    // opening `sub/space` from the home's brains directory must
    // not be refused for the outer ancestor's lack of a catalog,
    // and the explicit `brains/sub/space` spelling from the home
    // binds the same name.
    #[test]
    fn nested_genuine_home_binds_from_its_own_verified_root() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir
            .path()
            .join("srv")
            .join("brains")
            .join("work")
            .join(".braind");
        std::fs::create_dir_all(&home).unwrap();
        init_catalog(&home);
        let part = home.join("brains").join("sub").join("space");
        let p = Partition::create(&part, &manifest()).unwrap();
        drop(p);

        let _lock = CWD_LOCK.lock().unwrap();
        let _cwd = CwdGuard(std::env::current_dir().unwrap());
        std::env::set_current_dir(home.join("brains")).unwrap();
        let p = Partition::open(std::path::Path::new("sub/space")).unwrap();
        assert_eq!(
            p.source_name().unwrap().as_str(),
            "sub/space",
            "the verified inner home root owns the evidence, not the outer ancestor"
        );
        let mut ev = NewEvent::new(E1, EventClass::Chat, "nested home");
        ev.tags = vec!["space".into(), "sub/space".into(), "other-brain".into()];
        let stored = p.bus().append(&ev).unwrap();
        assert_eq!(stored.tags, ["other-brain", "space"]);
        drop(p);

        // The one-component spelling from inside `sub/` binds the
        // same verified candidate.
        std::env::set_current_dir(home.join("brains").join("sub")).unwrap();
        let p = Partition::open(std::path::Path::new("space")).unwrap();
        assert_eq!(p.source_name().unwrap().as_str(), "sub/space");
        drop(p);

        // Explicit-root spelling with a nonempty valid suffix
        // that addresses the opened directory still binds.
        std::env::set_current_dir(&home).unwrap();
        let p = Partition::open(std::path::Path::new("brains/sub/space")).unwrap();
        assert_eq!(p.source_name().unwrap().as_str(), "sub/space");
        let mut ev = NewEvent::new(E2, EventClass::Chat, "explicit root");
        ev.tags = vec!["space".into(), "sub/space".into(), "other-brain".into()];
        let stored = p.bus().append(&ev).unwrap();
        assert_eq!(stored.tags, ["other-brain", "space"]);
    }

    // Turn-5: two root/name pairs can address ONE partition
    // directory. With an initialized inner catalog at
    // `h/brains/team/catalog.sqlite` and NO outer catalog,
    // selection produces `sub/space` from the verified inner
    // root. Opening `brains/team/brains/sub/space` from `h`
    // spells the OUTER pair (`h/brains`,
    // `team/brains/sub/space`): that address match alone must
    // not validate the selected inner name, so tagged appends
    // fail closed with zero rows until an explicit source is
    // supplied. `open_in` through the spelled outer root IS
    // that explicit source: it drops `team/brains/sub/space`
    // and preserves the distinct `sub/space` tag.
    #[test]
    fn explicit_spelling_from_a_different_root_cannot_validate_selected_name() {
        let dir = tempfile::tempdir().unwrap();
        let h = dir.path().join("h");
        let inner_home = h.join("brains").join("team");
        std::fs::create_dir_all(&inner_home).unwrap();
        init_catalog(&inner_home);
        assert!(
            !h.join("catalog.sqlite").exists(),
            "precondition: no outer catalog"
        );
        let part = inner_home.join("brains").join("sub").join("space");
        let p = Partition::create(&part, &manifest()).unwrap();
        drop(p);

        let _lock = CWD_LOCK.lock().unwrap();
        let _cwd = CwdGuard(std::env::current_dir().unwrap());
        std::env::set_current_dir(&h).unwrap();
        let p = Partition::open(std::path::Path::new("brains/team/brains/sub/space")).unwrap();
        let err = p.source_name().unwrap_err();
        assert!(
            matches!(
                err,
                StoreError::AmbiguousSourceName { .. } | StoreError::UntiedSourceName { .. }
            ),
            "outer spelled pair must not bind inner `sub/space`: {err}"
        );
        let mut ev = NewEvent::new(E1, EventClass::Chat, "tagged two-root");
        ev.tags = vec![
            "sub/space".into(),
            "team/brains/sub/space".into(),
            "other-brain".into(),
        ];
        assert!(p.bus().append(&ev).is_err(), "tagged append fails closed");
        assert_eq!(p.bus().count().unwrap(), 0, "zero rows on refusal");
        assert!(p.bus().get(E1).unwrap().is_none());
        p.bus()
            .append(&NewEvent::new(E1, EventClass::Chat, "untagged"))
            .unwrap();
        drop(p);

        // open_in through the spelled outer root supplies the
        // explicit source the plain open lacked.
        let p = Partition::open_in(
            &h.join("brains"),
            &h.join("brains")
                .join("team")
                .join("brains")
                .join("sub")
                .join("space"),
        )
        .unwrap();
        assert_eq!(p.source_name().unwrap().as_str(), "team/brains/sub/space");
        let mut ev = NewEvent::new(E2, EventClass::Chat, "recovered");
        ev.tags = vec![
            "sub/space".into(),
            "team/brains/sub/space".into(),
            "other-brain".into(),
        ];
        let stored = p.bus().append(&ev).unwrap();
        assert_eq!(stored.tags, ["other-brain", "sub/space"]);
    }

    // Turn-6 mirror: ONLY the outer catalog at
    // `h/catalog.sqlite` is initialized, so the verified outer
    // root selects `team/brains/sub/space`. Opening
    // `brains/sub/space` from `h/brains/team` spells the INNER
    // pair (`h/brains/team/brains`, `sub/space`), which
    // disagrees with the producing candidate. The cwd sits
    // under the verified outer root, but that must not override
    // the explicit-pair mismatch: tagged appends fail closed
    // with zero rows, untagged appends still work, and
    // `open_in` through the spelled inner root recovers
    // `sub/space` — dropping that tag while preserving the
    // distinct `team/brains/sub/space` tag.
    #[test]
    fn explicit_inner_spelling_cannot_be_overridden_by_outer_cwd_tie() {
        let dir = tempfile::tempdir().unwrap();
        let h = dir.path().join("h");
        std::fs::create_dir_all(&h).unwrap();
        init_catalog(&h);
        let inner_home = h.join("brains").join("team");
        assert!(
            !inner_home.join("catalog.sqlite").exists(),
            "precondition: no inner catalog"
        );
        let part = inner_home.join("brains").join("sub").join("space");
        let p = Partition::create(&part, &manifest()).unwrap();
        drop(p);

        let _lock = CWD_LOCK.lock().unwrap();
        let _cwd = CwdGuard(std::env::current_dir().unwrap());
        std::env::set_current_dir(&inner_home).unwrap();
        let p = Partition::open(std::path::Path::new("brains/sub/space")).unwrap();
        let err = p.source_name().unwrap_err();
        assert!(
            matches!(
                err,
                StoreError::AmbiguousSourceName { .. } | StoreError::UntiedSourceName { .. }
            ),
            "spelled inner pair must not bind outer `team/brains/sub/space` via ties_cwd: {err}"
        );
        let mut ev = NewEvent::new(E1, EventClass::Chat, "tagged two-root mirror");
        ev.tags = vec![
            "sub/space".into(),
            "team/brains/sub/space".into(),
            "other-brain".into(),
        ];
        assert!(p.bus().append(&ev).is_err(), "tagged append fails closed");
        assert_eq!(p.bus().count().unwrap(), 0, "zero rows on refusal");
        assert!(p.bus().get(E1).unwrap().is_none());
        p.bus()
            .append(&NewEvent::new(E1, EventClass::Chat, "untagged"))
            .unwrap();
        drop(p);

        // open_in through the spelled inner root supplies the
        // explicit source the plain open lacked.
        let p = Partition::open_in(&inner_home.join("brains"), &part).unwrap();
        assert_eq!(p.source_name().unwrap().as_str(), "sub/space");
        let mut ev = NewEvent::new(E2, EventClass::Chat, "recovered");
        ev.tags = vec![
            "sub/space".into(),
            "team/brains/sub/space".into(),
            "other-brain".into(),
        ];
        let stored = p.bus().append(&ev).unwrap();
        assert_eq!(stored.tags, ["other-brain", "team/brains/sub/space"]);
    }

    // ── E3 transactional outbox (item 26) ───────────────────────────────

    const S1: &str = "01M8E3000000000000000000S1";
    const S2: &str = "01M8E3000000000000000000S2";

    fn emit(src: &str, target: &str) -> OutboxEmit {
        let mut e = OutboxEmit::new(src, target, EventClass::Completion, "plan transition");
        e.tags = vec!["topic/build".into()];
        e.data = serde_json::json!({"transition": "status_done", "actor": "test"});
        e
    }

    // (E3-a, store half) a ledger add and its outbox row commit in ONE
    // tx; drain reads it unpublished; mark_published is a one-shot CAS.
    #[test]
    fn ledger_add_emit_drains_and_marks_exactly_once() {
        let (_d, p) = partition();
        let item = p
            .ledger()
            .add(
                &NewItem {
                    item_type: "delegation".into(),
                    title: "do the thing".into(),
                    emit: Some(emit(S1, "space")),
                    ..Default::default()
                },
                "test",
            )
            .unwrap();
        let rows = p.bus().drain_outbox(10).unwrap();
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!(row.source_event_id, S1);
        assert_eq!(row.target_brain, "space");
        assert_eq!(row.class, EventClass::Completion);
        assert!(row.published_event_id.is_none() && row.published_at.is_none());
        let payload: serde_json::Value = serde_json::from_str(&row.payload_json).unwrap();
        assert_eq!(payload["body"], "plan transition");
        assert_eq!(payload["tags"], serde_json::json!(["topic/build"]));
        // The store fills the item identity it assigns inside the tx.
        assert_eq!(payload["item_id"], item.id);
        assert_eq!(payload["data"]["transition"], "status_done");
        assert_eq!(p.bus().outbox_backlog().unwrap().0, 1);

        assert!(p.bus().mark_published(S1, E1).unwrap(), "first CAS wins");
        assert!(
            !p.bus().mark_published(S1, E2).unwrap(),
            "second CAS is a no-op, never a re-mark"
        );
        assert!(p.bus().drain_outbox(10).unwrap().is_empty());
        assert_eq!(p.bus().outbox_backlog().unwrap(), (0, None));
        // No emit on an ordinary add: byte-identical legacy behavior.
        p.ledger()
            .add(
                &NewItem {
                    item_type: "task".into(),
                    title: "plain".into(),
                    ..Default::default()
                },
                "test",
            )
            .unwrap();
        assert!(p.bus().drain_outbox(10).unwrap().is_empty());
    }

    // (E3-c) a rolled-back update (CAS failure) leaves NO outbox row;
    // an emit rides only a REAL status transition, never a same-status
    // rewrite.
    #[test]
    fn ledger_update_emit_only_on_real_transition_and_never_on_rollback() {
        let (_d, p) = partition();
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

        // CAS failure: the whole tx rolls back, emit included.
        let err = p
            .ledger()
            .update(
                item.id,
                &ItemUpdate {
                    status: Some("done".into()),
                    expect_status: Some("in_progress".into()),
                    emit: Some(emit(S1, "space")),
                    actor: "test".into(),
                    ..Default::default()
                },
            )
            .unwrap_err();
        assert!(matches!(err, StoreError::StatusConflict { .. }), "{err}");
        assert!(
            p.bus().drain_outbox(10).unwrap().is_empty(),
            "rollback emits nothing"
        );
        assert_eq!(p.ledger().get(item.id).unwrap().item.status, "open");

        // The real transition emits exactly one row.
        p.ledger()
            .update(
                item.id,
                &ItemUpdate {
                    status: Some("done".into()),
                    expect_status: Some("open".into()),
                    emit: Some(emit(S1, "space")),
                    actor: "test".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        let rows = p.bus().drain_outbox(10).unwrap();
        assert_eq!(rows.len(), 1);
        let payload: serde_json::Value = serde_json::from_str(&rows[0].payload_json).unwrap();
        assert_eq!(payload["item_id"], item.id);

        // done -> done is not a transition: no second row, even with a
        // fresh source_event_id supplied.
        p.ledger()
            .update(
                item.id,
                &ItemUpdate {
                    status: Some("done".into()),
                    emit: Some(emit(S2, "space")),
                    actor: "test".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(p.bus().drain_outbox(10).unwrap().len(), 1);
    }

    // A malformed emit refuses BEFORE the source mutation lands: the
    // item is not created and no outbox row exists.
    #[test]
    fn malformed_emit_refuses_before_any_mutation() {
        let (_d, p) = partition();
        for bad in [
            emit("not-a-ulid", "space"),
            emit(S1, "Not A Brain"),
            OutboxEmit::new(S1, "space", EventClass::Completion, ""),
            OutboxEmit::new(
                S1,
                "space",
                EventClass::Completion,
                "x".repeat(EVENT_BODY_MAX + 1),
            ),
        ] {
            let before = p.ledger().count().unwrap();
            assert!(p
                .ledger()
                .add(
                    &NewItem {
                        item_type: "delegation".into(),
                        title: "t".into(),
                        emit: Some(bad),
                        ..Default::default()
                    },
                    "test",
                )
                .is_err());
            assert_eq!(p.ledger().count().unwrap(), before);
            assert!(p.bus().drain_outbox(10).unwrap().is_empty());
        }
    }

    // (E3 review F3) the ledger resolves the emit's data INSIDE its
    // transaction: a delegation creation prepared before its id
    // exists still names the assigned item (cross-brain pointer),
    // the request-time actor, and the title; a status-only update
    // carries the STORED title, never the caller's empty default.
    #[test]
    fn ledger_resolves_item_ref_actor_and_title_in_tx() {
        let (_d, p) = partition();
        let mut e = emit(S1, "space");
        e.data = serde_json::json!({
            "transition": "delegation_created", "actor": "stale",
            "title": "", "item_ref": null, "item_id": null
        });
        let item = p
            .ledger()
            .add(
                &NewItem {
                    item_type: "delegation".into(),
                    title: "hand off the thing".into(),
                    emit: Some(e),
                    ..Default::default()
                },
                "writer-actor",
            )
            .unwrap();
        let rows = p.bus().drain_outbox(10).unwrap();
        let payload: serde_json::Value = serde_json::from_str(&rows[0].payload_json).unwrap();
        assert_eq!(payload["data"]["item_id"], item.id);
        assert_eq!(
            payload["data"]["item_ref"],
            format!("space:items:{}", item.id)
        );
        assert_eq!(payload["data"]["actor"], "writer-actor");
        assert_eq!(payload["data"]["title"], "hand off the thing");

        let mut e = emit(S2, "space");
        e.data = serde_json::json!({
            "transition": "status_done", "actor": "stale", "title": ""
        });
        p.ledger()
            .update(
                item.id,
                &ItemUpdate {
                    status: Some("done".into()),
                    emit: Some(e),
                    actor: "finisher".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        let rows = p.bus().drain_outbox(10).unwrap();
        let done = rows
            .iter()
            .find(|r| r.source_event_id == S2)
            .expect("status transition emitted");
        let payload: serde_json::Value = serde_json::from_str(&done.payload_json).unwrap();
        assert_eq!(payload["data"]["actor"], "finisher");
        assert_eq!(payload["data"]["title"], "hand off the thing");
        assert_eq!(
            payload["data"]["item_ref"],
            format!("space:items:{}", item.id)
        );
    }

    // (E3 review F2) keyset continuation: pages advance strictly
    // past attempted rows, so a healthy row behind a full page of
    // failures is reachable in the same sweep.
    #[test]
    fn drain_outbox_after_pages_past_every_row() {
        let (_d, p) = partition();
        let ids: Vec<String> = (1..=5u128)
            .map(|i| ulid::Ulid::from(i).to_string())
            .collect();
        for id in &ids {
            p.ledger()
                .add(
                    &NewItem {
                        item_type: "delegation".into(),
                        title: "t".into(),
                        emit: Some(emit(id, "space")),
                        ..Default::default()
                    },
                    "test",
                )
                .unwrap();
        }
        let mut seen: Vec<String> = Vec::new();
        let mut after: Option<(String, String)> = None;
        loop {
            let page = p
                .bus()
                .drain_outbox_after(2, after.as_ref().map(|a| (a.0.as_str(), a.1.as_str())))
                .unwrap();
            if page.is_empty() {
                break;
            }
            after = page
                .last()
                .map(|r| (r.created_at.clone(), r.source_event_id.clone()));
            seen.extend(page.iter().map(|r| r.source_event_id.clone()));
        }
        assert_eq!(seen, ids, "every row reached once, in drain order");
    }

    // (E3 review F2/F3) the unpublished scan is indexed and the
    // target-body encoding round-trips its data footer.
    #[test]
    fn outbox_scan_indexed_and_body_encoding_round_trips() {
        let (_d, p) = partition();
        let conn = p.conn();
        let plan: String = conn
            .query_row(
                "EXPLAIN QUERY PLAN SELECT source_event_id FROM bus_outbox \
                 WHERE published_event_id IS NULL \
                 ORDER BY created_at ASC, source_event_id ASC LIMIT 1",
                [],
                |r| r.get::<_, String>(3),
            )
            .unwrap();
        // EXPLAIN returns several rows; query_row reads the first —
        // assert on the full text instead.
        let mut stmt = conn
            .prepare(
                "EXPLAIN QUERY PLAN SELECT source_event_id FROM bus_outbox \
                 WHERE published_event_id IS NULL \
                 ORDER BY created_at ASC, source_event_id ASC LIMIT 1",
            )
            .unwrap();
        let rows: Vec<String> = stmt
            .query_map([], |r| r.get::<_, String>(3))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        assert!(
            rows.iter()
                .any(|r| r.contains("idx_bus_outbox_unpublished")),
            "{plan} / {rows:?}"
        );
        drop(stmt);
        drop(conn);

        let data = serde_json::json!({"item_ref": "a/b:items:7", "actor": "w"});
        let body = encode_outbox_body("plan item done", &data);
        assert_eq!(parse_outbox_data(&body), Some(data));
        assert_eq!(
            encode_outbox_body("plain", &serde_json::json!({})),
            "plain",
            "empty data carries no footer"
        );
        assert_eq!(parse_outbox_data("plain"), None);
    }

    // The knowledge side's stable identity: ULID(version_id),
    // deterministic — a ULID version id is itself; any other spelling
    // still derives one stable ULID, never a fresh random one.
    #[test]
    fn version_source_event_id_is_deterministic() {
        assert_eq!(source_event_id_for_version(S1), S1);
        assert_eq!(
            source_event_id_for_version(&S1.to_lowercase()),
            S1,
            "case variants collapse to the canonical ULID"
        );
        let a = source_event_id_for_version("v1");
        assert_eq!(a, source_event_id_for_version("v1"));
        assert_ne!(a, source_event_id_for_version("v2"));
        assert!(a.parse::<ulid::Ulid>().is_ok(), "{a} is a ULID");
    }
}
