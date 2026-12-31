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
//! exactly one logical event. E4 (item 34) bounds the log here:
//! [`BusCaps`] rate caps in the append transaction, the live-window
//! [`Bus::archive_sweep`], and the explicit
//! [`StoreError::ResyncRequired`] a pre-window cursor gets from
//! [`Bus::page_after`].
//!
//! E2 (item 25): this module is the SINGLE semantics owner of the
//! opaque delivery cursor (blob v1) and of ack advancement. The
//! daemon stores the blob verbatim in `Session.cursor_blob` and must
//! never grow a second ack rule: its `EventSource::ack` resolves ids
//! to [`SourcedEvent`]s and defers to [`Cursor::validate_ack`] /
//! [`Bus::ack_presented`] here, supplying the session's [`SentIds`]
//! (T3a `mark_sent`) as receipt evidence. Received/preview/delivery
//! never advance a cursor; only an explicit ack of previously SENT
//! event_ids does, contiguously per source.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use brain_core::{BrainName, HostOrigin, NameSpec};
use chrono::{DateTime, Datelike, Utc};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::de::{self, Deserializer, MapAccess, Visitor};
use serde::{Deserialize, Serialize};

use crate::error::{Result, StoreError};
use crate::partition::Partition;

mod advance;
mod retention;

pub use retention::{is_retention_notice, RetentionHold, SweepReport};

impl advance::Skips for Option<&BTreeSet<i64>> {
    fn contains_slot(&self, seq: i64) -> bool {
        self.is_some_and(|slots| slots.contains(&seq))
    }
}

/// Hard cap on an event body, enforced on append. Exactly this many
/// bytes is accepted; one more refuses.
pub const EVENT_BODY_MAX: usize = 64 * 1024;

/// The bounded-log caps (E4, item 34; frozen defaults — the daemon's
/// `[bus]` config section carries the same values into here). One
/// struct threads every boundary so the rate check, the body cap, and
/// the archive window can never drift apart between call sites.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BusCaps {
    /// Per-space ingest body ceiling (bytes).
    pub max_body_bytes: usize,
    /// Sustained per-space ingest rate, events per minute.
    pub rate_per_min: u64,
    /// Burst allowance: at most this many events in any 60 seconds.
    pub burst: u64,
    /// Live replay window, count half: the newest this many events.
    pub live_max_events: u64,
    /// Live replay window, age half: events admitted to this log
    /// within this many days (a late delivery's source `created_at`
    /// does not age it).
    pub live_days: u64,
}

impl Default for BusCaps {
    fn default() -> Self {
        BusCaps {
            max_body_bytes: EVENT_BODY_MAX,
            rate_per_min: 60,
            burst: 300,
            live_max_events: 100_000,
            live_days: 90,
        }
    }
}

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

/// An event plus the brain that sourced it — the unit every
/// multi-source operation (matching, merging, acking) works on. The
/// source is the partition's CANONICAL name (§2): the same spelling
/// a [`Cursor`] keys its positions by, so a cursor stays meaningful
/// when the partition is copied to another host.
#[derive(Debug, Clone, Serialize)]
pub struct SourcedEvent {
    pub source: BrainName,
    pub event: Event,
    /// The log incarnation this event was read/delivered from
    /// (2f7b turn-2 F3), captured by every store read path
    /// (`sourced`, `page_after*`, ack resolution). Sent
    /// evidence and settlement tokens bind to it, so evidence
    /// gathered against a retired log can never settle its
    /// same-named replacement. `None` only for events built
    /// in memory without a delivering partition. Provenance,
    /// not event identity: equality is source+event.
    #[serde(skip)]
    pub incarnation: Option<String>,
}

impl PartialEq for SourcedEvent {
    fn eq(&self, other: &Self) -> bool {
        self.source == other.source && self.event == other.event
    }
}

impl SourcedEvent {
    /// Does subscription `spec` cover this event (source or any tag)?
    /// Single-spelling rule: use [`SourcedEvent::matches_on_host`] for
    /// canonical sources from [`Bus::page_after`].
    pub fn matches(&self, spec: &NameSpec) -> bool {
        matches(spec, &self.source, &self.event.tags)
    }

    pub fn matches_any(&self, specs: &[NameSpec]) -> bool {
        specs.iter().any(|s| self.matches(s))
    }

    /// [`matches_on_host`] as a method.
    pub fn matches_on_host(&self, spec: &NameSpec, host: &HostOrigin) -> bool {
        matches_on_host(spec, &self.source, &self.event.tags, host)
    }

    pub fn matches_any_on_host(&self, specs: &[NameSpec], host: &HostOrigin) -> bool {
        specs.iter().any(|s| self.matches_on_host(s, host))
    }
}

/// Single-namespace subscription matching (frozen): an event matches
/// iff its SOURCE brain is covered by `spec` OR any of its tags,
/// read as a brain/topic path in the same namespace, is covered.
/// Spelling is preserved exactly — a bare brain is exact, a trailing
/// slash is the subtree ([`NameSpec::covers`]); no local/canonical
/// aliasing happens here, callers pass one consistent spelling.
pub fn matches(spec: &NameSpec, source: &BrainName, tags: &[String]) -> bool {
    spec.covers(source) || tag_matches(spec, tags)
}

/// As [`matches`], but the SOURCE is also read in its spelling on the
/// subscribing host: [`Bus::page_after`] sources are canonical
/// (`<user>/<host>/<local>`), while a session's stored subscriptions
/// keep the local spelling (`team/`, `team/alpha`, DESIGN-v1 §2
/// local addressing). The source matches iff `spec` covers the
/// canonical name OR this host's local form of it
/// ([`BrainName::localize`] — an imported source under another origin
/// keeps its literal path, so a local spec never aliases it). Tags
/// still match under the ORIGINAL `spec` only: stored tags keep their
/// exact/prefix semantics and are never origin-qualified here.
pub fn matches_on_host(
    spec: &NameSpec,
    source: &BrainName,
    tags: &[String],
    host: &HostOrigin,
) -> bool {
    spec.covers(source) || spec.covers(&source.localize(host)) || tag_matches(spec, tags)
}

fn tag_matches(spec: &NameSpec, tags: &[String]) -> bool {
    tags.iter()
        .any(|t| BrainName::parse(t).is_ok_and(|n| spec.covers(&n)))
}

/// Merge per-source pages into one delivery page: ordered by
/// `(source, seq)` — per-source total order only, no cross-source
/// order is invented. Repeated views of the same
/// `(source, seq, event_id)` (the same logical event reached via its
/// source and via a tag page) dedupe to one. The same `event_id` at
/// a DIFFERENT `(source, seq)` — or two ids in one slot — is a
/// crossed identity and refuses whole
/// ([`StoreError::ConflictingEventPosition`]) BEFORE delivery:
/// per-partition uniqueness does not make them one event, and
/// silently keeping one copy would deliver the other again after
/// the ack (a logical duplicate).
pub fn merge_pages(pages: Vec<Vec<SourcedEvent>>) -> Result<Vec<SourcedEvent>> {
    let mut all: Vec<SourcedEvent> = pages.into_iter().flatten().collect();
    all.sort_by(|a, b| {
        a.source
            .cmp(&b.source)
            .then(a.event.seq.cmp(&b.event.seq))
            .then(a.event.event_id.cmp(&b.event.event_id))
    });
    let mut by_id: HashMap<&str, (&BrainName, i64)> = HashMap::new();
    let mut by_slot: HashMap<(&BrainName, i64), &str> = HashMap::new();
    for e in &all {
        let id = e.event.event_id.as_str();
        let slot = (&e.source, e.event.seq);
        if let Some(prev) = by_id.insert(id, slot) {
            if prev != slot {
                return Err(StoreError::ConflictingEventPosition(format!(
                    "event {id} at {} seq {} and {} seq {}",
                    prev.0, prev.1, slot.0, slot.1
                )));
            }
        }
        if let Some(prev) = by_slot.insert(slot, id) {
            if prev != id {
                return Err(StoreError::ConflictingEventPosition(format!(
                    "events {prev} and {id} both at {} seq {}",
                    slot.0, slot.1
                )));
            }
        }
    }
    // Sorted: repeated views of one (source, seq, id) are adjacent.
    all.dedup_by(|a, b| {
        a.source == b.source && a.event.seq == b.event.seq && a.event.event_id == b.event.event_id
    });
    Ok(all)
}

/// Prepare pages for delivery: merge them ([`merge_pages`]) and
/// check every id against this session's EXISTING sent evidence, so
/// a page carrying an id at a different `(source, seq)` than an
/// earlier delivery — or than the durable identity re-seeded after
/// a restart ([`Bus::seed_sent_presented`]) — refuses here, before
/// delivery. Preparing establishes NO evidence: marking sent is the
/// receipt that a handoff actually happened, so only the slots a
/// caller truly handed off may be recorded, via
/// [`SentIds::mark_sent_events`] AFTER the handoff. A prepared page
/// that is discarded (failed write, dropped stream) therefore
/// still refuses to ack with [`StoreError::UnsentEvent`].
pub fn merge_pages_for_delivery(
    pages: Vec<Vec<SourcedEvent>>,
    sent: &SentIds,
) -> Result<Vec<SourcedEvent>> {
    let merged = merge_pages(pages)?;
    sent.check_events(&merged)?;
    Ok(merged)
}

/// One source's archive gap as [`Bus::archive_gap_for`] reports it
/// (item 63): a cursor whose spendable position `from_seq` precedes
/// `eligible_archived` events the subscriber was owed, now archived
/// at or below `floor_seq` - the highest archived position, through
/// which the session has now been told. `resume_seq` is where replay
/// resumes: never past a live row, so it sits just below the oldest
/// LIVE row in `(from_seq, floor_seq)` (an age-based sweep can archive
/// a high-seq event while lower seqs stay live) and equals `floor_seq`
/// when no live row lies below it. `followable_ids` is bounded by the
/// caller's cap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveGap {
    pub source: BrainName,
    pub incarnation: String,
    pub from_seq: i64,
    pub floor_seq: i64,
    pub resume_seq: i64,
    pub eligible_archived: u64,
    /// The seq of every eligible archived event, ascending.
    pub eligible_seqs: Vec<i64>,
    /// The ids of the oldest of them, at most the caller's cap: the
    /// id of `eligible_seqs[i]` is `followable_ids[i]`.
    pub followable_ids: Vec<String>,
}

/// Per-source slots an ack may CROSS without acking them (item 63):
/// positions this session was never owed an ack for - an event
/// ineligible for it under the inbox's delivery predicate (addressed
/// elsewhere, outside its subscription), or one already archived
/// below the live window (which a [`StoreError::ResyncRequired`]
/// notice surfaced and replay can never deliver). The daemon builds
/// it with [`Bus::skippable_between`]; [`Cursor::advance_skipping`]
/// consults it only between a position and an acked event.
pub type SkipSlots = BTreeMap<BrainName, BTreeSet<i64>>;

/// The opaque multi-source delivery cursor (E2): INDEPENDENT
/// per-source positions, each the last PRESENTED (acked) `seq` for
/// that source. Blob v1 is the JSON
/// `{"v":1,"pos":{"<canonical brain name>":<seq>}}`; blob v2 adds
/// `"inc":{"<canonical brain name>":"<source incarnation id>"}` —
/// the incarnation each position was earned against
/// ([`Partition::bus_source_id`](crate::Partition::bus_source_id));
/// blob v3 additionally carries any PENDING legacy-continuity
/// proof as `"legacy_proof":{"<name>":"<receipt agent>"}` so a
/// reconciled-but-unsettled cursor round-trips its settlement
/// check instead of dropping it (turn-8 F4). Cursors with no
/// pending proof encode at the lowest version that fits, so
/// ordinary checkpoints stay byte-stable at v1/v2.
/// A position is only spendable against its own incarnation: a
/// brain recreated under the same name is a new log whose fresh
/// sequence must restart its subscribers at zero, while the
/// original file — including one that survives a FAILED delete —
/// keeps honoring the position. That binding is what makes
/// delete-time cursor invalidation unnecessary: the daemon
/// carries the bytes verbatim through a delete (successful or
/// not), and this layer refuses to spend a stale position at
/// delivery/ack time instead. Decoded ONLY here. A corrupt or
/// foreign-version blob refuses loudly ([`StoreError::InvalidCursor`]):
/// never a silent reset, which would redeliver the whole log as if
/// nothing had ever been acked — or worse, be mistaken for one.
/// A v1 blob — and equally, any position a decoded blob carries
/// WITHOUT an incarnation binding — is a legacy unproven
/// position: the blob cannot say WHICH log under that name
/// earned it, so [`Cursor::decode`] marks it `legacy` and it
/// spends as ZERO against every incarnation (redelivery,
/// at-least-once) until an ack settles the live log from zero
/// and binds it (b149 turn-5 F1 / 675e turn-4) — OR until the
/// surviving log's own durable `presented` receipts prove it
/// was earned there, in which case it spends as recorded and
/// binds on the next ack (turn-6 F1 / 675e turn-5: an unchanged
/// source must be a no-op, not a reset). Spending it verbatim
/// WITHOUT that proof could silently skip a recreated log's
/// first events, which is the one outcome this cursor must
/// never produce.
/// The mark is decode provenance, not wire shape: a cursor
/// built in memory ([`Cursor::from_positions`], resync) asserts
/// its positions against the current log by construction and
/// carries no mark.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Cursor {
    pos: BTreeMap<BrainName, i64>,
    inc: BTreeMap<BrainName, String>,
    legacy: BTreeSet<BrainName>,
    // Pending legacy-continuity proof (turn-7 F4): for a
    // position reconciliation kept on a proof, the receipt
    // agent whose durable `presented` row proved it.
    // Settlement re-checks the predecessor under the token's
    // OWN receipt keys, so a position proven by another
    // agent's receipt can never validate this agent's
    // advance. The check is PENDING until an advance settles
    // past the proven position, so it round-trips through
    // the blob (v3 `legacy_proof`, turn-8 F4): serializing a
    // reconciled cursor must never silently drop it and let
    // the identical advance through unchecked.
    legacy_proof: BTreeMap<BrainName, String>,
}

#[derive(Serialize)]
struct CursorBlob {
    v: u64,
    pos: BTreeMap<String, i64>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    inc: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    legacy_proof: BTreeMap<String, String>,
}

/// The decode side, hand-written because a derived struct decoder
/// also accepts the sequence form (`[1,{}]`) and a map decoder keeps
/// the last of duplicate keys — both would silently reset or skip
/// replay. Only a top-level JSON object decodes, every key (top
/// level and inside `pos`) must appear once, unknown fields refuse.
struct CursorBlobDe {
    v: u64,
    pos: Vec<(String, i64)>,
    inc: Vec<(String, String)>,
    // Whether the `inc` KEY appeared at all (turn-7 F6): the
    // frozen v1 shape has no such field, so version validation
    // must see presence, not just a non-empty map.
    inc_present: bool,
    legacy_proof: Vec<(String, String)>,
    // Same presence rule for the v3-only proof field.
    legacy_proof_present: bool,
}

impl<'de> Deserialize<'de> for CursorBlobDe {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct BlobVisitor;
        impl<'de> Visitor<'de> for BlobVisitor {
            type Value = CursorBlobDe;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(
                    r#"a cursor blob object {"v":1|2|3,"pos":{...},"inc":{...},"legacy_proof":{...}}"#,
                )
            }

            fn visit_map<A: MapAccess<'de>>(
                self,
                mut map: A,
            ) -> std::result::Result<CursorBlobDe, A::Error> {
                let mut v: Option<u64> = None;
                let mut pos: Option<Vec<(String, i64)>> = None;
                let mut inc: Option<Vec<(String, String)>> = None;
                let mut legacy_proof: Option<Vec<(String, String)>> = None;
                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "v" => {
                            if v.is_some() {
                                return Err(de::Error::duplicate_field("v"));
                            }
                            v = Some(map.next_value()?);
                        }
                        "pos" => {
                            if pos.is_some() {
                                return Err(de::Error::duplicate_field("pos"));
                            }
                            pos = Some(map.next_value::<PosMap>()?.0);
                        }
                        "inc" => {
                            if inc.is_some() {
                                return Err(de::Error::duplicate_field("inc"));
                            }
                            inc = Some(map.next_value::<IncMap>()?.0);
                        }
                        "legacy_proof" => {
                            if legacy_proof.is_some() {
                                return Err(de::Error::duplicate_field("legacy_proof"));
                            }
                            legacy_proof = Some(map.next_value::<IncMap>()?.0);
                        }
                        other => {
                            return Err(de::Error::custom(format!(
                                "unknown field {other:?} in cursor blob (expected \"v\"/\"pos\"/\"inc\"/\"legacy_proof\")"
                            )));
                        }
                    }
                }
                Ok(CursorBlobDe {
                    v: v.ok_or_else(|| de::Error::missing_field("v"))?,
                    pos: pos.ok_or_else(|| de::Error::missing_field("pos"))?,
                    inc_present: inc.is_some(),
                    inc: inc.unwrap_or_default(),
                    legacy_proof_present: legacy_proof.is_some(),
                    legacy_proof: legacy_proof.unwrap_or_default(),
                })
            }
        }
        deserializer.deserialize_map(BlobVisitor)
    }
}

/// `pos` entries in encounter order, duplicates refused while reading
/// (a `BTreeMap` decoder would keep the last value).
struct PosMap(Vec<(String, i64)>);

impl<'de> Deserialize<'de> for PosMap {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct PosVisitor;
        impl<'de> Visitor<'de> for PosVisitor {
            type Value = PosMap;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a cursor pos object {\"<source>\":<seq>}")
            }

            fn visit_map<A: MapAccess<'de>>(
                self,
                mut map: A,
            ) -> std::result::Result<PosMap, A::Error> {
                let mut entries: Vec<(String, i64)> = Vec::new();
                let mut seen: HashSet<String> = HashSet::new();
                while let Some(key) = map.next_key::<String>()? {
                    if !seen.insert(key.clone()) {
                        return Err(de::Error::custom(format!(
                            "duplicate source {key:?} in cursor pos"
                        )));
                    }
                    let seq: i64 = map.next_value()?;
                    entries.push((key, seq));
                }
                Ok(PosMap(entries))
            }
        }
        deserializer.deserialize_map(PosVisitor)
    }
}

/// `inc` entries in encounter order, duplicates refused while
/// reading, exactly like [`PosMap`].
struct IncMap(Vec<(String, String)>);

impl<'de> Deserialize<'de> for IncMap {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct IncVisitor;
        impl<'de> Visitor<'de> for IncVisitor {
            type Value = IncMap;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a cursor inc object {\"<source>\":\"<incarnation id>\"}")
            }

            fn visit_map<A: MapAccess<'de>>(
                self,
                mut map: A,
            ) -> std::result::Result<IncMap, A::Error> {
                let mut entries: Vec<(String, String)> = Vec::new();
                let mut seen: HashSet<String> = HashSet::new();
                while let Some(key) = map.next_key::<String>()? {
                    if !seen.insert(key.clone()) {
                        return Err(de::Error::custom(format!(
                            "duplicate source {key:?} in cursor inc"
                        )));
                    }
                    let id: String = map.next_value()?;
                    entries.push((key, id));
                }
                Ok(IncMap(entries))
            }
        }
        deserializer.deserialize_map(IncVisitor)
    }
}

/// The newest blob version this build reads (v3 = v2 plus a
/// pending `legacy_proof`); encoding picks the LOWEST version
/// that carries the cursor, so only proof-bearing cursors are v3.
const CURSOR_BLOB_VERSION: u64 = 3;

/// Cursor positions are keyed ONLY by canonical source names
/// (`<user>/<host>/<local path>`, §2): a local spelling would be
/// invisible to [`Bus::page_after`]'s canonical lookup and silently
/// lose the position. Checked on every construction path (decode,
/// [`Cursor::from_positions`], [`Cursor::advance`]).
fn require_canonical_source(name: &BrainName) -> Result<()> {
    if name.segments().count() < 3 {
        return Err(StoreError::InvalidCursor(format!(
            "source {name} is not canonical (<user>/<host>/<path>)"
        )));
    }
    Ok(())
}

impl Cursor {
    pub fn new() -> Self {
        Cursor::default()
    }

    /// Build from explicit positions (resync/tests): every source
    /// canonical, every seq non-negative (0 = nothing presented yet).
    pub fn from_positions(pos: BTreeMap<BrainName, i64>) -> Result<Self> {
        for (name, seq) in &pos {
            require_canonical_source(name)?;
            if *seq < 0 {
                return Err(StoreError::InvalidCursor(format!(
                    "negative position {seq} for source {name}"
                )));
            }
        }
        Ok(Cursor {
            pos,
            inc: BTreeMap::new(),
            legacy: BTreeSet::new(),
            legacy_proof: BTreeMap::new(),
        })
    }

    pub fn decode(blob: &[u8]) -> Result<Self> {
        let parsed: CursorBlobDe = serde_json::from_slice(blob)
            .map_err(|e| StoreError::InvalidCursor(format!("not a cursor blob: {e}")))?;
        match parsed.v {
            // The frozen v1 shape carries NO `inc` field: its
            // mere presence — even as an empty map — is a v2-only
            // field in a v1 blob and refuses (turn-7 F6). The v3
            // proof field is likewise foreign to v1 and v2.
            1 if parsed.inc_present => {
                return Err(StoreError::InvalidCursor(
                    "incarnation bindings in a v1 cursor blob".into(),
                ));
            }
            1..=2 if parsed.legacy_proof_present => {
                return Err(StoreError::InvalidCursor(
                    "legacy proof in a pre-v3 cursor blob".into(),
                ));
            }
            1..=CURSOR_BLOB_VERSION => {}
            other => {
                return Err(StoreError::InvalidCursor(format!(
                    "unsupported cursor version {other} (this build reads v1-v{CURSOR_BLOB_VERSION}); \
                     rebuild the session cursor"
                )));
            }
        }
        let mut pos = BTreeMap::new();
        for (name, seq) in parsed.pos {
            let name = BrainName::parse(&name).map_err(|_| {
                StoreError::InvalidCursor(format!("invalid source name {name:?} in cursor blob"))
            })?;
            require_canonical_source(&name)?;
            if seq < 0 {
                return Err(StoreError::InvalidCursor(format!(
                    "negative position {seq} for source {name}"
                )));
            }
            pos.insert(name, seq);
        }
        let mut inc = BTreeMap::new();
        for (name, id) in parsed.inc {
            let name = BrainName::parse(&name).map_err(|_| {
                StoreError::InvalidCursor(format!("invalid source name {name:?} in cursor inc"))
            })?;
            require_canonical_source(&name)?;
            if id.is_empty() {
                return Err(StoreError::InvalidCursor(format!(
                    "empty incarnation id for source {name}"
                )));
            }
            inc.insert(name, id);
        }
        // The pending proof restores verbatim (turn-8 F4): it
        // may only name a bound position this blob carries —
        // the exact shape reconciliation stamps — anything
        // else is a corrupt check and refuses loudly.
        let mut legacy_proof = BTreeMap::new();
        for (name, agent) in parsed.legacy_proof {
            let name = BrainName::parse(&name).map_err(|_| {
                StoreError::InvalidCursor(format!(
                    "invalid source name {name:?} in cursor legacy_proof"
                ))
            })?;
            require_canonical_source(&name)?;
            if agent.is_empty() {
                return Err(StoreError::InvalidCursor(format!(
                    "empty legacy-proof agent for source {name}"
                )));
            }
            if pos.get(&name).copied().unwrap_or(0) < 1 || !inc.contains_key(&name) {
                return Err(StoreError::InvalidCursor(format!(
                    "legacy proof for {name} without a bound position in the same blob"
                )));
            }
            legacy_proof.insert(name, agent);
        }
        // Every decoded position with no incarnation binding is
        // legacy-unproven (see the type notes): it must spend as
        // zero until an ack re-earns it against a proven log.
        let legacy: BTreeSet<BrainName> = pos
            .keys()
            .filter(|n| !inc.contains_key(*n))
            .cloned()
            .collect();
        Ok(Cursor {
            pos,
            inc,
            legacy,
            legacy_proof,
        })
    }

    /// `None` (a session that never acked) is the empty cursor.
    pub fn decode_opt(blob: Option<&[u8]>) -> Result<Self> {
        match blob {
            None => Ok(Cursor::new()),
            Some(b) => Cursor::decode(b),
        }
    }

    /// Blob bytes; keys sorted (BTreeMap) so equal cursors encode
    /// byte-equal. A cursor with no incarnation bindings encodes
    /// as the exact v1 bytes it always did; a bound cursor is v2;
    /// a cursor carrying a pending legacy proof is v3, so the
    /// settlement check round-trips instead of being silently
    /// dropped by serialization (turn-8 F4).
    pub fn encode(&self) -> Vec<u8> {
        let blob = CursorBlob {
            v: if !self.legacy_proof.is_empty() {
                CURSOR_BLOB_VERSION
            } else if self.inc.is_empty() {
                1
            } else {
                2
            },
            pos: self
                .pos
                .iter()
                .map(|(n, s)| (n.as_str().to_string(), *s))
                .collect(),
            inc: self
                .inc
                .iter()
                .map(|(n, s)| (n.as_str().to_string(), s.clone()))
                .collect(),
            legacy_proof: self
                .legacy_proof
                .iter()
                .map(|(n, s)| (n.as_str().to_string(), s.clone()))
                .collect(),
        };
        serde_json::to_vec(&blob).expect("a cursor blob always serializes")
    }

    /// Last presented `seq` for `source`, 0 when it has no position.
    pub fn position(&self, source: &BrainName) -> i64 {
        self.pos.get(source).copied().unwrap_or(0)
    }

    pub fn positions(&self) -> &BTreeMap<BrainName, i64> {
        &self.pos
    }

    /// The incarnation `source`'s position is bound to, when it is
    /// bound (see the type notes on blob v2 `inc`).
    pub fn incarnation(&self, source: &BrainName) -> Option<&str> {
        self.inc.get(source).map(String::as_str)
    }

    pub fn incarnations(&self) -> &BTreeMap<BrainName, String> {
        &self.inc
    }

    /// This cursor with `source` positioned at `pos` and bound to
    /// `incarnation` - a REPLAY point ([`ArchiveGap::floor_seq`], the
    /// oldest live position), never a checkpoint: no receipt backs
    /// it, so an ack still validates against the stored checkpoint.
    /// Every other source rides verbatim (unaffected sources are
    /// never advanced). Any legacy marker on `source` is replaced
    /// by the explicit binding.
    pub fn with_recovery_position(
        &self,
        source: &BrainName,
        pos: i64,
        incarnation: &str,
    ) -> Cursor {
        let mut next = self.clone();
        next.pos.insert(source.clone(), pos);
        next.inc.insert(source.clone(), incarnation.to_string());
        next.legacy.remove(source);
        next.legacy_proof.remove(source);
        next
    }

    /// This cursor with each source ALSO named by `floor` lowered
    /// to at most `floor`'s position for it. Sources absent from
    /// this cursor stay absent (position 0: lowering to a positive
    /// floor must never RAISE a replay base and skip events);
    /// bindings, legacy marks and proofs ride verbatim from `self`.
    pub fn lowered_to(&self, floor: &Cursor) -> Cursor {
        let mut next = self.clone();
        for (source, seq) in &floor.pos {
            if let Some(mine) = next.pos.get_mut(source) {
                *mine = (*mine).min(*seq);
            }
        }
        next
    }

    /// This cursor with `source`'s position AND incarnation
    /// binding dropped. Every other source rides verbatim, so a
    /// dropped position redelivers, never skips. (Retirement is
    /// normally enforced by the incarnation check at delivery/ack
    /// time — a recreated source rebinds through
    /// [`Bus::reconciled_cursor`] — not by rewriting checkpoints
    /// at delete time.)
    pub fn without_source(&self, source: &BrainName) -> Cursor {
        let mut next = self.clone();
        next.pos.remove(source);
        next.inc.remove(source);
        next.legacy.remove(source);
        next.legacy_proof.remove(source);
        next
    }

    /// THE ack rule (single semantics owner): the cursor advances
    /// only across `acked`, CONTIGUOUSLY per source. Per source the
    /// acked seqs beyond its position must form exactly
    /// `pos+1, pos+2, …` — any gap refuses with [`StoreError::AckGap`]
    /// and NOTHING advances (the input is untouched; a new cursor is
    /// returned on success). Seqs at or below the position are an
    /// idempotent re-ack (the ack's own crash-retry): the position
    /// invariant already proves they were presented. A repeated
    /// event_id dedupes; the same id at two positions, or two ids at
    /// one (source, seq), is a crossed identity and refuses.
    pub fn advance(&self, acked: &[SourcedEvent]) -> Result<Cursor> {
        self.advance_skipping(acked, &SkipSlots::new())
    }

    /// [`Cursor::advance`] that may also cross `skip`: slots the
    /// caller PROVED this subscriber was never owed an ack for
    /// (see [`SkipSlots`]). A skipped slot closes a gap exactly as
    /// an acked one would; a gap with ANY other missing slot — an
    /// eligible, unacked event — still refuses [`StoreError::AckGap`].
    /// Only slots beyond the position matter, and only the ones
    /// between the position and an acked event are ever consulted,
    /// so a skip set can never move a cursor by itself.
    pub fn advance_skipping(&self, acked: &[SourcedEvent], skip: &SkipSlots) -> Result<Cursor> {
        let mut by_id: HashMap<&str, (&BrainName, i64)> = HashMap::new();
        let mut by_slot: HashSet<(&BrainName, i64)> = HashSet::new();
        let mut per_source: BTreeMap<&BrainName, Vec<(i64, &str)>> = BTreeMap::new();
        for e in acked {
            require_canonical_source(&e.source)?;
            let id = e.event.event_id.as_str();
            let slot = (&e.source, e.event.seq);
            if e.event.seq < 1 {
                return Err(StoreError::AckRefused(format!(
                    "event {id} has non-positive seq {}",
                    e.event.seq
                )));
            }
            match by_id.insert(id, slot) {
                Some(prev) if prev != slot => {
                    return Err(StoreError::AckRefused(format!(
                        "event {id} acked at two positions ({} seq {}, {} seq {})",
                        prev.0, prev.1, slot.0, slot.1
                    )));
                }
                Some(_) => continue, // the same (id, source, seq) repeated
                None => {}
            }
            if !by_slot.insert(slot) {
                return Err(StoreError::AckRefused(format!(
                    "two event ids acked at {} seq {}",
                    slot.0, slot.1
                )));
            }
            per_source
                .entry(&e.source)
                .or_default()
                .push((e.event.seq, id));
        }
        let mut next = self.clone();
        for (source, mut run) in per_source {
            run.sort_unstable();
            let pos = self.position(source);
            let skippable = skip.get(source);
            let mut last = pos;
            for (seq, id) in run {
                last = advance::advance(&skippable, last, seq).map_err(|expected| {
                    StoreError::AckGap {
                        source_brain: source.as_str().to_string(),
                        event_id: id.to_string(),
                        expected,
                        found: seq,
                    }
                })?;
            }
            if last > pos {
                next.pos.insert(source.clone(), last);
                // The pending legacy proof named the OLD
                // position as predecessor; the token carries
                // that check into settlement, and the settled
                // cursor must not re-demand a proof at the new
                // position it just earned.
                next.legacy_proof.remove(source);
            }
        }
        Ok(next)
    }

    /// The ack BOUNDARY a store write requires: every acked slot
    /// beyond this cursor must carry this session's sent evidence AT
    /// THAT SLOT ([`SentIds`], the T3a `mark_sent` handoff — an id
    /// sent at a different `(source, seq)` is a conflicting identity,
    /// so a fabricated seq refuses here), AND the batch must advance
    /// this cursor contiguously ([`Cursor::advance`]). Slots already
    /// at/below this cursor need no volatile evidence — they are the
    /// committed-ack retry, and settlement verifies their durable
    /// presented row instead. Success returns a [`ValidatedAck`]
    /// token — the only settlement input [`Bus::record_presented`]
    /// accepts — so per-source `presented` rows can never name an
    /// event outside the validated batch, and a refusal (unsent,
    /// gapped, crossed) is decided before any source writes. Pure:
    /// nothing is written here.
    pub fn validate_ack(&self, acked: &[SourcedEvent], sent: &SentIds) -> Result<ValidatedAck> {
        self.validate_ack_skipping(acked, sent, &SkipSlots::new())
    }

    /// [`Cursor::validate_ack`] whose contiguity may cross `skip`
    /// ([`Cursor::advance_skipping`]). Sent evidence is still
    /// required for every ACKED slot; a skipped slot is never
    /// acked, so it gains no receipt and no evidence.
    pub fn validate_ack_skipping(
        &self,
        acked: &[SourcedEvent],
        sent: &SentIds,
        skip: &SkipSlots,
    ) -> Result<ValidatedAck> {
        for e in acked {
            let slot = (&e.source, e.event.seq);
            match sent.slot_for(&e.event.event_id) {
                Some((sent_source, sent_seq)) if (sent_source, sent_seq) != (slot.0, slot.1) => {
                    return Err(StoreError::ConflictingEventPosition(format!(
                        "event {} was sent at {} seq {} but is acked at {} seq {}",
                        e.event.event_id, sent_source, sent_seq, slot.0, slot.1
                    )));
                }
                Some(_) => {
                    // Bound sent evidence (2f7b turn-2 F3): the
                    // incarnation the slot was DELIVERED from must
                    // be the incarnation this ack resolves against.
                    // Old evidence at the same (source, seq) in a
                    // replacement log is a conflicting identity.
                    if let (Some(sent_inc), Some(ev_inc)) = (
                        sent.incarnation_for(&e.event.event_id),
                        e.incarnation.as_deref(),
                    ) {
                        if sent_inc != ev_inc {
                            return Err(StoreError::ConflictingEventPosition(format!(
                                "event {} was sent from incarnation {sent_inc} of {} \
                                 but is acked against incarnation {ev_inc}",
                                e.event.event_id, e.source
                            )));
                        }
                    }
                }
                // Already at/below this cursor: a committed-ack retry
                // (the success reply was lost, the daemon restarted,
                // the volatile sent set is empty). No volatile
                // evidence is required here; settlement verifies the
                // durable `presented` row for the bound agent before
                // it writes anything (see `verify_token_in`). New
                // advancement (seq above the position) still requires
                // sent evidence for every id in the batch.
                None if e.event.seq <= self.position(&e.source) && e.event.seq >= 1 => {}
                None => return Err(StoreError::UnsentEvent(e.event.event_id.clone())),
            }
        }
        let next = self.advance_skipping(acked, skip)?;
        let mut per_source: BTreeMap<BrainName, Vec<(i64, String)>> = BTreeMap::new();
        let mut committed: BTreeMap<BrainName, Vec<(i64, String)>> = BTreeMap::new();
        for e in acked {
            let ids = per_source.entry(e.source.clone()).or_default();
            if !ids.iter().any(|(_, id)| id == &e.event.event_id) {
                ids.push((e.event.seq, e.event.event_id.clone()));
                if e.event.seq <= self.position(&e.source) {
                    committed
                        .entry(e.source.clone())
                        .or_default()
                        .push((e.event.seq, e.event.event_id.clone()));
                }
            }
        }
        for ids in per_source.values_mut().chain(committed.values_mut()) {
            ids.sort_unstable();
        }
        // Every touched source whose base position is
        // legacy-unproven, or was kept only on a legacy-
        // continuity proof, spends that predecessor (turn-7
        // F4): settlement re-checks it under this token's own
        // receipt keys.
        let mut legacy_predecessors: BTreeMap<BrainName, i64> = BTreeMap::new();
        for e in acked {
            let pos = self.position(&e.source);
            if pos >= 1
                && (self.legacy.contains(&e.source) || self.legacy_proof.contains_key(&e.source))
            {
                legacy_predecessors.insert(e.source.clone(), pos);
            }
        }
        // Incarnation-scope the token (2f7b t1 F3, turn-2 F3):
        // every settleable source carries a binding into the
        // token — from the delivered events themselves, from
        // the sent evidence captured at delivery, or from the
        // cursor — so settlement on a replacement log (same
        // name, different incarnation) refuses, and a source
        // with NO binding from any of them is refused at
        // settlement (`verify_token_in` requires one).
        let mut source_incarnations: BTreeMap<BrainName, String> = BTreeMap::new();
        for s in per_source.keys() {
            let mut bound: Option<String> = None;
            for e in acked.iter().filter(|e| &e.source == s) {
                let candidates = [
                    e.incarnation.clone(),
                    sent.incarnation_for(&e.event.event_id).map(str::to_string),
                ];
                for cand in candidates.into_iter().flatten() {
                    match &bound {
                        Some(prev) if *prev != cand => {
                            return Err(StoreError::ConflictingEventPosition(format!(
                                "ack for {s} mixes incarnations {prev} and {cand}"
                            )));
                        }
                        _ => bound = Some(cand),
                    }
                }
            }
            if let (Some(b), Some(cursor_inc)) = (&bound, self.inc.get(s)) {
                if b != cursor_inc {
                    return Err(StoreError::ConflictingEventPosition(format!(
                        "ack for {s} is bound to incarnation {b} but the cursor \
                         position was earned against {cursor_inc} (reconcile first)"
                    )));
                }
            }
            if bound.is_none() {
                bound = self.inc.get(s).or_else(|| next.inc.get(s)).cloned();
            }
            if let Some(inc) = bound {
                source_incarnations.insert(s.clone(), inc);
            }
        }
        Ok(ValidatedAck {
            next,
            base: self.clone(),
            checkpoint_base: None,
            session_id: sent.session_id.clone(),
            agent_id: sent.agent_id.clone(),
            committed_agents: sent.committed_agent_ids(),
            per_source,
            committed,
            legacy_predecessors,
            source_incarnations,
        })
    }

    /// [`Cursor::validate_ack`] against a RECONCILED base
    /// ([`Bus::reconciled_cursor`]) while keeping THIS cursor as
    /// the checkpoint the token may persist over: the daemon
    /// reconciles a stored checkpoint against each resolved
    /// source's current incarnation, validates the batch against
    /// the result, and — only on success — CAS-persists
    /// `next_cursor` over the stored bytes. A refusal therefore
    /// still moves nothing, not even an incarnation rebind. The
    /// reconciled cursor may differ from this one only the way
    /// reconciliation can, and only for sources THIS ack
    /// touches: per touched source it may RETIRE a position
    /// (drop it while binding a different incarnation — the
    /// stale-bound and legacy-unproven cases), it may BIND a
    /// legacy position it keeps at the same seq (the
    /// receipt-proven upgrade [`Bus::reconciled_cursor_for`]
    /// performs), it may stamp a binding on a source that has
    /// no position, and it may never raise, invent, lower, or
    /// erase a position any other way. Positions AND bindings
    /// of sources outside the ack's source set must ride
    /// through IDENTICAL (b149 turn-5 F5 + turn-6 F4: neither an
    /// absent position nor a changed binding there may mint a
    /// token that resets sources it did not settle). Anything
    /// else refuses here, so this entry point cannot be used to
    /// smuggle an advance — or a reset — past the boundary.
    pub fn validate_ack_reconciled(
        &self,
        reconciled: &Cursor,
        acked: &[SourcedEvent],
        sent: &SentIds,
    ) -> Result<ValidatedAck> {
        self.validate_ack_reconciled_skipping(reconciled, acked, sent, &SkipSlots::new())
    }

    /// [`Cursor::validate_ack_reconciled`] whose contiguity may
    /// cross `skip` ([`Cursor::advance_skipping`]).
    pub fn validate_ack_reconciled_skipping(
        &self,
        reconciled: &Cursor,
        acked: &[SourcedEvent],
        sent: &SentIds,
        skip: &SkipSlots,
    ) -> Result<ValidatedAck> {
        // 2f7b t1 F4: an EMPTY ack names no events — preserve
        // this cursor EXACTLY (positions, bindings, and any
        // pending legacy-proof check), like `ack_presented`'s
        // empty form. Building the token from `reconciled`
        // would silently discard proof state it does not carry.
        if acked.is_empty() {
            let mut validated = self.validate_ack(&[], sent)?;
            validated.checkpoint_base = Some(self.clone());
            return Ok(validated);
        }
        let touched: BTreeSet<&BrainName> = acked.iter().map(|e| &e.source).collect();
        for (source, mine) in &self.pos {
            let stored_inc = self.incarnation(source);
            let rec_inc = reconciled.incarnation(source);
            if !touched.contains(source) {
                if reconciled.pos.get(source) != Some(mine)
                    || rec_inc != stored_inc
                    || reconciled.legacy_proof.get(source) != self.legacy_proof.get(source)
                    || reconciled.legacy.contains(source) != self.legacy.contains(source)
                {
                    return Err(StoreError::AckRefused(format!(
                        "reconciled cursor rewrites untouched source {source} at {mine}"
                    )));
                }
                continue;
            }
            // Retired: the reconciled cursor binds a DIFFERENT
            // incarnation than the one that earned the position
            // (including binding where a legacy position had
            // none). Only retirement may drop the position.
            let retired = rec_inc.is_some() && rec_inc != stored_inc;
            match reconciled.pos.get(source) {
                None if retired => {}
                None => {
                    return Err(StoreError::AckRefused(format!(
                        "reconciled cursor erases {source} at {mine} without retiring its incarnation"
                    )));
                }
                Some(seq) if *seq > *mine => {
                    return Err(StoreError::AckRefused(format!(
                        "reconciled cursor raises {source} to {seq} over checkpoint {mine}"
                    )));
                }
                Some(seq) if *seq < *mine => {
                    return Err(StoreError::AckRefused(format!(
                        "reconciled cursor lowers {source} to {seq} over checkpoint {mine}"
                    )));
                }
                // A bound position may not silently rebind (or
                // unbind) at the same seq; an UNBOUND (legacy)
                // position gaining its first binding at the same
                // seq is the receipt-proven upgrade.
                Some(_) if stored_inc.is_some() && rec_inc != stored_inc => {
                    return Err(StoreError::AckRefused(format!(
                        "reconciled cursor rebinds {source} without retiring its position"
                    )));
                }
                Some(_) => {}
            }
        }
        // Bindings of sources with no stored position: untouched
        // ones are identical too; a touched one may be stamped.
        for (source, inc) in &self.inc {
            if self.pos.contains_key(source) || touched.contains(source) {
                continue;
            }
            if reconciled.incarnation(source) != Some(inc.as_str()) {
                return Err(StoreError::AckRefused(format!(
                    "reconciled cursor rewrites untouched source {source} binding"
                )));
            }
        }
        for (source, seq) in &reconciled.pos {
            if !self.pos.contains_key(source) && *seq != 0 {
                return Err(StoreError::AckRefused(format!(
                    "reconciled cursor raises {source} to {seq} over checkpoint 0"
                )));
            }
        }
        let mut validated = reconciled.validate_ack_skipping(acked, sent, skip)?;
        // The checkpoint's own legacy positions the reconciliation
        // KEPT (the receipt-proven upgrade) are predecessors too
        // (turn-7 F4): whichever receipt keys the caller used to
        // reconcile, settlement re-checks the predecessor under
        // the token's own keys.
        for source in &touched {
            let pos = self.position(source);
            // 2f7b t1 F4: the checkpoint's own PENDING PROOF is a
            // predecessor too, even when `reconciled` (an
            // ordinary bound cursor at the same seq) carries no
            // proof marker of its own.
            if pos >= 1
                && (self.legacy.contains(*source) || self.legacy_proof.contains_key(*source))
                && reconciled.position(source) == pos
            {
                validated.legacy_predecessors.insert((*source).clone(), pos);
            }
        }
        // Pending proofs for sources this batch did not ADVANCE
        // ride into the next cursor verbatim (2f7b t1 F4).
        for (source, agent) in &self.legacy_proof {
            if validated.next.position(source) == self.position(source)
                && !validated.next.legacy_proof.contains_key(source)
            {
                validated
                    .next
                    .legacy_proof
                    .insert(source.clone(), agent.clone());
            }
        }
        validated.checkpoint_base = Some(self.clone());
        Ok(validated)
    }
}

/// Sent evidence for ONE registered session/agent: the canonical
/// `(source, seq, event_id)` slots the outbound pump actually wrote
/// to that session's stream (T3a `EventSource::mark_sent`). The
/// session and agent are bound ONCE here; settlement identity is
/// derived from this binding ([`ValidatedAck::agent_id`]), never
/// supplied separately, so evidence gathered for B cannot settle an
/// acknowledgement for A. Slots, not bare ids: an id seen at a
/// second `(source, seq)` — in a later page, or after a restart
/// once re-seeded from durable presented rows
/// ([`Bus::seed_sent_presented`]) — is a conflicting identity and
/// refuses, so one delivery's evidence can never satisfy another
/// delivery of the same id. brain-store holds no session state —
/// the stream adapter owns one `SentIds` per live session; losing
/// it (restart) loses nothing durable: unacked events redeliver and
/// are re-marked on the rewrite, and already-committed acks retry
/// through the durable presented rows. Marking never advances any
/// cursor; re-marking the same slot on redelivery is harmless.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentIds {
    session_id: String,
    agent_id: String,
    // This session's pre-registration receipt key (`session:<id>`,
    // the daemon's legacy agent key) when it now settles under a
    // registered agent_id: `presented` rows written before the
    // session registered keep proving THIS session's committed
    // acks and identity seed. Derived here from the bound session
    // id only — never caller-supplied — so it can name no other
    // session's rows; new advancement still requires fresh sent
    // evidence and settles under `agent_id` alone.
    legacy_agent_id: Option<String>,
    // `(source, seq, incarnation)`: the incarnation is captured
    // AT DELIVERY (2f7b turn-2 F3) from the delivered event, so
    // evidence from a retired log can never satisfy an ack
    // against its replacement at the same `(source, seq)`.
    slots: HashMap<String, (BrainName, i64, Option<String>)>,
    // Highest durable presented position already seeded per `(source, incarnation)`,
    // avoiding repeated SQLite scans across unchanged checkpoint polls.
    seeded_upto: HashMap<(BrainName, String), i64>,
}

impl SentIds {
    pub fn new(session_id: impl Into<String>, agent_id: impl Into<String>) -> Self {
        let session_id = session_id.into();
        let agent_id = agent_id.into();
        let legacy = format!("session:{session_id}");
        SentIds {
            legacy_agent_id: (legacy != agent_id).then_some(legacy),
            session_id,
            agent_id,
            slots: HashMap::new(),
            seeded_upto: HashMap::new(),
        }
    }

    /// The agent keys whose durable `presented` rows count as this
    /// session's own receipts: the bound agent, plus its legacy
    /// pre-registration session key when it has one.
    fn committed_agent_ids(&self) -> Vec<String> {
        let mut out = vec![self.agent_id.clone()];
        if let Some(legacy) = &self.legacy_agent_id {
            out.push(legacy.clone());
        }
        out
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// The agent this evidence may settle acknowledgements for.
    pub fn agent_id(&self) -> &str {
        &self.agent_id
    }

    /// Record the sourced events the pump actually sent to this
    /// session. Atomic: a conflicting slot for a known id (against
    /// prior evidence or within this batch) refuses whole and
    /// records nothing. Ids are strictly canonicalized like every
    /// event-id write path, so evidence always joins to the stored
    /// spelling.
    pub fn mark_sent_events(&mut self, events: &[SourcedEvent]) -> Result<()> {
        let mut slots: Vec<(BrainName, i64, String, Option<String>)> =
            Vec::with_capacity(events.len());
        for e in events {
            slots.push((
                e.source.clone(),
                e.event.seq,
                canonical_event_id(&e.event.event_id)?,
                e.incarnation.clone(),
            ));
        }
        self.insert_slots(&slots)
    }

    /// The pre-delivery half of [`SentIds::mark_sent_events`]: would
    /// marking these events conflict with the identity already
    /// evidenced (or within the batch)? Records nothing — a caller
    /// checks a prepared page with this, then marks only the slots
    /// its handoff actually delivered.
    pub fn check_events(&self, events: &[SourcedEvent]) -> Result<()> {
        self.clone().mark_sent_events(events)
    }

    /// Drop every evidenced slot of `source` (its log lifetime
    /// ended — the companion to [`Cursor::without_source`]): a
    /// recreated source's fresh seqs must not conflict with the
    /// retired incarnation's identity evidence.
    pub fn forget_source(&mut self, source: &BrainName) {
        self.slots.retain(|_, (src, _, _)| src != source);
        self.seeded_upto.retain(|(src, _), _| src != source);
    }

    // (source, seq, id, incarnation) tuples in, all-or-nothing.
    // The same id at the same slot from a DIFFERENT incarnation
    // is a conflicting identity too (2f7b turn-2 F3).
    pub(crate) fn insert_slots(
        &mut self,
        slots: &[(BrainName, i64, String, Option<String>)],
    ) -> Result<()> {
        let mut batch: HashMap<&str, (&BrainName, i64, Option<&String>)> = HashMap::new();
        for (source, seq, id, inc) in slots {
            let slot = (source, *seq, inc.as_ref());
            if let Some(prev) = self.slots.get(id.as_str()) {
                if (prev.0.clone(), prev.1) != (slot.0.clone(), slot.1) {
                    return Err(StoreError::ConflictingEventPosition(format!(
                        "event {id} was sent at {} seq {} but now appears at {} seq {}",
                        prev.0, prev.1, slot.0, slot.1
                    )));
                }
                if let (Some(prev_inc), Some(inc)) = (&prev.2, inc) {
                    if prev_inc != inc {
                        return Err(StoreError::ConflictingEventPosition(format!(
                            "event {id} was sent from incarnation {prev_inc} of {} \
                             but now appears from incarnation {inc}",
                            prev.0
                        )));
                    }
                }
            }
            if let Some(prev) = batch.insert(id.as_str(), slot) {
                if prev.0 != slot.0
                    || prev.1 != slot.1
                    || matches!((prev.2, slot.2), (Some(a), Some(b)) if a != b)
                {
                    return Err(StoreError::ConflictingEventPosition(format!(
                        "event {id} at {} seq {} and {} seq {}",
                        prev.0, prev.1, slot.0, slot.1
                    )));
                }
            }
        }
        for (source, seq, id, inc) in slots {
            let entry = self
                .slots
                .entry(id.clone())
                .or_insert_with(|| (source.clone(), *seq, inc.clone()));
            if entry.2.is_none() && inc.is_some() {
                entry.2 = inc.clone();
            }
        }
        Ok(())
    }

    /// The canonical slot this session was sent `event_id` at, if any.
    pub fn slot_for(&self, event_id: &str) -> Option<(&BrainName, i64)> {
        self.slots
            .get(&lookup_id(event_id))
            .map(|(source, seq, _)| (source, *seq))
    }

    /// The incarnation `event_id` was delivered from, when the
    /// delivering read captured one (2f7b turn-2 F3).
    pub fn incarnation_for(&self, event_id: &str) -> Option<&str> {
        self.slots
            .get(&lookup_id(event_id))
            .and_then(|(_, _, inc)| inc.as_deref())
    }

    pub fn contains(&self, event_id: &str) -> bool {
        self.slots.contains_key(&lookup_id(event_id))
    }

    pub fn len(&self) -> usize {
        self.slots.len()
    }

    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }
}

/// ── N1 delivery contract (plan §4.2, §9 A1-A3/A7, §10 A9-A12) ──────
///
/// Subscription delivery modes, immutable group scope, competing
/// group assignment (exactly one live assignee, lease + generation),
/// durable group checkpoint as settlement target, logical delivery
/// identity, target-aware ack resolution, and ephemeral lifecycle.
/// This layer is pure state + the existing [`Cursor`] ack rule: it
/// owns no second cursor semantics. Adapter injection is N3; this
/// stage implements assignment state and settlement rules only.
/// Delivery mode of a subscription (plan §4.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeliveryMode {
    Broadcast,
    Group(String),
}

impl DeliveryMode {
    pub fn parse(s: &str) -> Result<Self> {
        if s == "broadcast" {
            return Ok(DeliveryMode::Broadcast);
        }
        if let Some(name) = s.strip_prefix("group:") {
            if !name.is_empty() && !name.contains(':') {
                return Ok(DeliveryMode::Group(name.to_string()));
            }
        }
        Err(StoreError::UnknownVocab {
            what: "delivery mode",
            value: s.to_string(),
            expected: "broadcast | group:<name>",
        })
    }
    pub fn as_str(&self) -> String {
        match self {
            DeliveryMode::Broadcast => "broadcast".to_string(),
            DeliveryMode::Group(n) => format!("group:{n}"),
        }
    }
}

/// Durability of a subscription/group (A11: part of the immutable
/// group definition).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Durability {
    Durable,
    Ephemeral,
}

impl Durability {
    pub fn parse(s: &str) -> Result<Self> {
        Ok(match s {
            "durable" => Durability::Durable,
            "ephemeral" => Durability::Ephemeral,
            other => {
                return Err(StoreError::UnknownVocab {
                    what: "durability",
                    value: other.to_string(),
                    expected: "durable | ephemeral",
                })
            }
        })
    }
    pub fn as_str(&self) -> &'static str {
        match self {
            Durability::Durable => "durable",
            Durability::Ephemeral => "ephemeral",
        }
    }
}

/// A subscription spec: the one-namespace filter set (brain names /
/// topic paths, exact or trailing-slash prefix, as stored strings),
/// its delivery mode, and its durability. Filters are normalised
/// (sorted, deduped) so scope identity is order-independent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubscriptionSpec {
    pub filters: Vec<String>,
    pub mode: DeliveryMode,
    pub durability: Durability,
}

impl SubscriptionSpec {
    pub fn new(filters: Vec<String>, mode: DeliveryMode, durability: Durability) -> Result<Self> {
        let mut f: Vec<String> = filters.into_iter().filter(|s| !s.is_empty()).collect();
        f.sort();
        f.dedup();
        if f.is_empty() {
            return Err(StoreError::AckRefused(
                "subscription needs at least one filter".into(),
            ));
        }
        if let DeliveryMode::Group(name) = &mode {
            if name.is_empty() {
                return Err(StoreError::AckRefused("group name is empty".into()));
            }
        }
        Ok(SubscriptionSpec {
            filters: f,
            mode,
            durability,
        })
    }
    pub fn broadcast(filters: Vec<String>) -> Result<Self> {
        SubscriptionSpec::new(filters, DeliveryMode::Broadcast, Durability::Durable)
    }
    /// The immutable group scope this spec joins, if it is a group spec.
    pub fn group_scope(&self) -> Option<GroupScope> {
        match &self.mode {
            DeliveryMode::Group(name) => Some(GroupScope {
                name: name.clone(),
                filters: self.filters.clone(),
                durability: self.durability,
            }),
            DeliveryMode::Broadcast => None,
        }
    }
}

/// Immutable group scope (A2/A11): name + identical filter set +
/// durability. A join whose scope differs refuses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupScope {
    pub name: String,
    pub filters: Vec<String>,
    pub durability: Durability,
}

/// Settlement target (A2/A9): the durable GROUP checkpoint for a
/// group delivery, or the owning session/agent for a broadcast one.
/// The acking member is evidence, never the target.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum SettlementTarget {
    Broadcast { owner: String },
    Group { name: String },
}

impl SettlementTarget {
    pub fn key(&self) -> String {
        match self {
            SettlementTarget::Broadcast { owner } => format!("broadcast:{owner}"),
            SettlementTarget::Group { name } => format!("group:{name}"),
        }
    }
    pub fn parse(key: &str) -> Result<Self> {
        if let Some(o) = key.strip_prefix("broadcast:") {
            if !o.is_empty() {
                return Ok(SettlementTarget::Broadcast {
                    owner: o.to_string(),
                });
            }
        }
        if let Some(n) = key.strip_prefix("group:") {
            if !n.is_empty() {
                return Ok(SettlementTarget::Group {
                    name: n.to_string(),
                });
            }
        }
        Err(StoreError::AckRefused(format!(
            "invalid settlement target {key:?} (expected broadcast:<owner> | group:<name>)"
        )))
    }
}

/// Logical delivery identity (A9): (settlement_target, source
/// incarnation, event_id, assignment_generation?). Broadcast and
/// group obligations on the same event are independent identities.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveryIdentity {
    pub target: SettlementTarget,
    pub source: BrainName,
    pub incarnation: String,
    pub event_id: String,
    pub seq: i64,
    pub generation: Option<u64>,
}

impl DeliveryIdentity {
    pub fn for_event(
        target: SettlementTarget,
        ev: &SourcedEvent,
        generation: Option<u64>,
    ) -> Result<Self> {
        let incarnation = ev.incarnation.clone().ok_or_else(|| {
            StoreError::AckRefused(format!(
                "event {} carries no source incarnation; delivery identity requires one (A3/A9)",
                ev.event.event_id
            ))
        })?;
        Ok(DeliveryIdentity {
            target,
            source: ev.source.clone(),
            incarnation,
            event_id: ev.event.event_id.clone(),
            seq: ev.event.seq,
            generation,
        })
    }
}

/// One live group assignment (A1/A10): exactly one assignee, a lease
/// (`lease_until`, caller-supplied seconds), and a generation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupAssignment {
    pub identity: DeliveryIdentity,
    pub assignee: String,
    pub lease_until: i64,
}

/// Outcome of a group join. `starts_at_live_tail` is stated at
/// subscribe for a (re)created ephemeral group (A11) so the lack of
/// backlog replay is never a surprise.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupJoin {
    pub created: bool,
    pub starts_at_live_tail: bool,
    pub checkpoint: Cursor,
}

/// A settled group delivery: the new durable group checkpoint and
/// the acking member recorded as evidence (not the target).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupSettlement {
    pub checkpoint: Cursor,
    pub acked_by: String,
    pub identity: DeliveryIdentity,
    pub idempotent_replay: bool,
}

#[derive(Debug, Clone)]
struct GroupMember {
    lease_until: i64,
}

#[derive(Debug, Clone)]
struct GroupState {
    scope: GroupScope,
    checkpoint: Cursor,
    members: BTreeMap<String, GroupMember>,
    outstanding: Option<GroupAssignment>,
    /// The member whose assignment last lapsed or was released
    /// unsettled; the pick starts after it. Volatile, like the
    /// members it names.
    passed_over: Option<String>,
    next_generation: u64,
    last_settled: Option<DeliveryIdentity>,
}

/// Store-level group registry (N1): assignment state + settlement
/// rules. Behind `&mut self`, so simultaneous assignment attempts
/// serialise and exactly one wins. Durable group checkpoint state
/// round-trips via [`GroupRegistry::checkpoint`] / the caller's
/// existing CAS checkpoint publish and `bus_pending_presented`
/// receipt journal; recovery re-seeds members by re-join.
#[derive(Debug, Default, Clone)]
pub struct GroupRegistry {
    groups: BTreeMap<String, GroupState>,
}

impl GroupRegistry {
    pub fn new() -> Self {
        GroupRegistry::default()
    }

    fn live_members(g: &GroupState, now: i64) -> Vec<String> {
        g.members
            .iter()
            .filter(|(_, m)| m.lease_until > now)
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// The one member an assignment is offered to at `now`: the first
    /// live member by name after the one passed over, wrapping round.
    /// A stuck or idle assignee so hands the group's work on, and gets
    /// it back only when no other member is live or the next one
    /// lapses too. An expired lease not yet freed already passes its
    /// holder over.
    fn pick(g: &GroupState, now: i64) -> Option<String> {
        let passed_over = match &g.outstanding {
            Some(a) if a.lease_until <= now => Some(&a.assignee),
            _ => g.passed_over.as_ref(),
        };
        let live = Self::live_members(g, now);
        let next = passed_over.and_then(|passed| live.iter().find(|id| *id > passed));
        next.or_else(|| live.first()).cloned()
    }

    /// Free an outstanding assignment whose lease ran out at `now`,
    /// passing its holder over.
    fn free_expired(g: &mut GroupState, now: i64) -> Option<GroupAssignment> {
        if !matches!(&g.outstanding, Some(a) if a.lease_until <= now) {
            return None;
        }
        let freed = g.outstanding.take()?;
        g.passed_over = Some(freed.assignee.clone());
        Some(freed)
    }

    /// Join `member` to the group named by `spec` (A2/A11).
    /// `member_lease_until` is the member's live-lease horizon;
    /// `live_tail` seeds a (re)created ephemeral group's checkpoint.
    pub fn join(
        &mut self,
        member: &str,
        spec: &SubscriptionSpec,
        member_lease_until: i64,
        live_tail: &Cursor,
    ) -> Result<GroupJoin> {
        let scope = spec.group_scope().ok_or_else(|| {
            StoreError::AckRefused("join requires a group:<name> subscription spec".into())
        })?;
        if let Some(g) = self.groups.get_mut(&scope.name) {
            if g.scope.filters != scope.filters || g.scope.durability != scope.durability {
                return Err(StoreError::GroupScopeConflict {
                    group: scope.name.clone(),
                    detail: format!(
                        "existing group has filters {:?} durability {}, join named {:?} {}",
                        g.scope.filters,
                        g.scope.durability.as_str(),
                        scope.filters,
                        scope.durability.as_str()
                    ),
                });
            }
            g.members.insert(
                member.to_string(),
                GroupMember {
                    lease_until: member_lease_until,
                },
            );
            return Ok(GroupJoin {
                created: false,
                starts_at_live_tail: false,
                checkpoint: g.checkpoint.clone(),
            });
        }
        let ephemeral = scope.durability == Durability::Ephemeral;
        let checkpoint = if ephemeral {
            live_tail.clone()
        } else {
            Cursor::new()
        };
        let mut members = BTreeMap::new();
        members.insert(
            member.to_string(),
            GroupMember {
                lease_until: member_lease_until,
            },
        );
        self.groups.insert(
            scope.name.clone(),
            GroupState {
                scope,
                checkpoint: checkpoint.clone(),
                members,
                outstanding: None,
                passed_over: None,
                next_generation: 0,
                last_settled: None,
            },
        );
        Ok(GroupJoin {
            created: true,
            starts_at_live_tail: ephemeral,
            checkpoint,
        })
    }

    pub fn heartbeat(&mut self, group: &str, member: &str, lease_until: i64) -> Result<()> {
        let g = self
            .groups
            .get_mut(group)
            .ok_or_else(|| StoreError::AckRefused(format!("unknown group {group:?}")))?;
        let m = g.members.get_mut(member).ok_or_else(|| {
            StoreError::AckRefused(format!("{member} is not a member of {group:?}"))
        })?;
        m.lease_until = lease_until;
        Ok(())
    }

    /// Disconnect a member. Returns `true` when an ephemeral group
    /// dissolved (final member gone, A11); a later re-join recreates
    /// it at the live tail. While >=1 member stays, an outstanding
    /// assignment survives for recovery per A10 (its lease governs).
    pub fn disconnect(&mut self, group: &str, member: &str) -> bool {
        let dissolved = match self.groups.get_mut(group) {
            Some(g) => {
                g.members.remove(member);
                g.scope.durability == Durability::Ephemeral && g.members.is_empty()
            }
            None => return false,
        };
        if dissolved {
            self.groups.remove(group);
        }
        dissolved
    }

    /// Disconnect a member from every group; returns dissolved groups.
    pub fn disconnect_everywhere(&mut self, member: &str) -> Vec<String> {
        let names: Vec<String> = self.groups.keys().cloned().collect();
        let mut out = Vec::new();
        for n in names {
            if self.disconnect(&n, member) {
                out.push(n);
            }
        }
        out
    }

    pub fn checkpoint(&self, group: &str) -> Option<Cursor> {
        self.groups.get(group).map(|g| g.checkpoint.clone())
    }

    pub fn outstanding(&self, group: &str) -> Option<GroupAssignment> {
        self.groups.get(group).and_then(|g| g.outstanding.clone())
    }

    pub fn live_member_ids(&self, group: &str, now: i64) -> Vec<String> {
        self.groups
            .get(group)
            .map(|g| Self::live_members(g, now))
            .unwrap_or_default()
    }

    /// Expire assignment leases at `now` (A10: expiry frees the
    /// assignment, never the settlement/checkpoint). Returns the
    /// freed assignments.
    pub fn expire(&mut self, now: i64) -> Vec<GroupAssignment> {
        self.groups
            .values_mut()
            .filter_map(|g| Self::free_expired(g, now))
            .collect()
    }

    /// Release the current assignment (assignee only, current
    /// generation only), passing the releaser over; settlement is
    /// untouched.
    pub fn release(&mut self, group: &str, member: &str, generation: u64) -> Result<()> {
        let g = self
            .groups
            .get_mut(group)
            .ok_or_else(|| StoreError::AckRefused(format!("unknown group {group:?}")))?;
        match &g.outstanding {
            Some(a) if a.assignee == member && a.identity.generation == Some(generation) => {
                g.outstanding = None;
                g.passed_over = Some(member.to_string());
                Ok(())
            }
            Some(a) => Err(StoreError::StaleGeneration {
                group: group.to_string(),
                expected: a.identity.generation,
                found: Some(generation),
            }),
            None => Err(StoreError::AckRefused(format!(
                "group {group:?} has no outstanding assignment to release"
            ))),
        }
    }

    /// Competing claim (A1/A10): `candidate` becomes the assignee
    /// iff no live outstanding assignment exists for this
    /// (group, canonical source, incarnation), the event is not
    /// already settled, and `candidate` is the deterministic single
    /// pick: the first live member by name, or after a lapse the next
    /// one after the member that lapsed. Exactly one of any set of
    /// racing candidates wins; the rest get `Ok(None)`.
    /// A live outstanding assignment for a DIFFERENT source or
    /// incarnation does not block (the A10 key is per source).
    pub fn claim_assignment(
        &mut self,
        group: &str,
        ev: &SourcedEvent,
        candidate: &str,
        now: i64,
        lease_until: i64,
    ) -> Result<Option<GroupAssignment>> {
        let g = self
            .groups
            .get_mut(group)
            .ok_or_else(|| StoreError::AckRefused(format!("unknown group {group:?}")))?;
        // An expired lease frees the assignment slot (not settlement).
        Self::free_expired(g, now);
        if ev.event.seq >= 1
            && g.checkpoint.position(&ev.source) >= ev.event.seq
            && match g.checkpoint.incarnation(&ev.source) {
                Some(inc) => ev.incarnation.as_deref() == Some(inc),
                None => false, // legacy-unproven position settles nothing
            }
        {
            return Ok(None); // already settled for the group (same incarnation)
        }
        if let Some(a) = &g.outstanding {
            if a.identity.source == ev.source
                && a.identity.incarnation == ev.incarnation.clone().unwrap_or_default()
            {
                return Ok(None); // A10: one outstanding per (group, source, incarnation)
            }
            // Outstanding for another source/incarnation: A10 keys
            // per source, but the frozen contiguous group checkpoint
            // is one cursor; keep one global outstanding to avoid an
            // out-of-order completion journal (plan A10 rationale).
            return Ok(None);
        }
        if Self::pick(g, now).as_deref() != Some(candidate) {
            return Ok(None); // not the single pick, or no live members
        }
        g.next_generation += 1;
        let generation = g.next_generation;
        let identity = DeliveryIdentity::for_event(
            SettlementTarget::Group {
                name: group.to_string(),
            },
            ev,
            Some(generation),
        )?;
        let assignment = GroupAssignment {
            identity,
            assignee: candidate.to_string(),
            lease_until,
        };
        g.outstanding = Some(assignment.clone());
        Ok(Some(assignment))
    }

    /// Whether `ev` is already settled for `group`: checkpoint at
    /// or past its seq AND (when the checkpoint position is bound)
    /// earned against the same source incarnation. A position earned
    /// against a retired incarnation never covers a replacement log.
    pub fn is_settled(&self, group: &str, ev: &SourcedEvent) -> bool {
        let Some(g) = self.groups.get(group) else {
            return false;
        };
        if ev.event.seq < 1 || g.checkpoint.position(&ev.source) < ev.event.seq {
            return false;
        }
        // An UNBOUND positive position is legacy-unproven: it spends
        // as zero against every incarnation until an ack re-earns it,
        // so it settles nothing here.
        match g.checkpoint.incarnation(&ev.source) {
            Some(inc) => ev.incarnation.as_deref() == Some(inc),
            None => false,
        }
    }

    pub fn is_member(&self, group: &str, member: &str) -> bool {
        self.groups
            .get(group)
            .is_some_and(|g| g.members.contains_key(member))
    }

    /// Scope pre-check without mutating (refusal-at-subscribe):
    /// joining `spec` would conflict with the existing group scope.
    pub fn check_scope(&self, spec: &SubscriptionSpec) -> Result<()> {
        let Some(scope) = spec.group_scope() else {
            return Ok(());
        };
        if let Some(g) = self.groups.get(&scope.name) {
            if g.scope.filters != scope.filters || g.scope.durability != scope.durability {
                return Err(StoreError::GroupScopeConflict {
                    group: scope.name.clone(),
                    detail: format!(
                        "existing group has filters {:?} durability {}, join named {:?} {}",
                        g.scope.filters,
                        g.scope.durability.as_str(),
                        scope.filters,
                        scope.durability.as_str()
                    ),
                });
            }
        }
        Ok(())
    }

    /// Drop members whose lease expired at `now`; dissolves
    /// ephemeral groups left with no members (A11).
    pub fn prune_expired_members(&mut self, now: i64) -> Vec<String> {
        let mut dissolved = Vec::new();
        let names: Vec<String> = self.groups.keys().cloned().collect();
        for name in names {
            let empty_ephemeral = match self.groups.get_mut(&name) {
                Some(g) => {
                    g.members.retain(|_, m| m.lease_until > now);
                    g.scope.durability == Durability::Ephemeral && g.members.is_empty()
                }
                None => false,
            };
            if empty_ephemeral {
                self.groups.remove(&name);
                dissolved.push(name);
            }
        }
        dissolved
    }

    /// Settle a group delivery by explicit ack (A2/A9/A10/A12).
    /// The settlement target is the durable group checkpoint; the
    /// acking member is recorded as evidence only. Generation must
    /// be the CURRENT assignment generation; a stale generation
    /// refuses loudly and settles nothing. Preview/delivery never
    /// reach here, so they never ack.
    ///
    /// This form crosses NO intervening slot: the acked seq must be
    /// contiguous from the group checkpoint. Crossing slots the
    /// group was never owed requires [`GroupRegistry::settle_ack_skipping`]
    /// with a skip set the caller proved against the group's own
    /// scope (e.g. via [`Bus::skippable_between`]).
    pub fn settle_ack(
        &mut self,
        group: &str,
        ev: &SourcedEvent,
        identity: &DeliveryIdentity,
        acked_by: &str,
        now: i64,
    ) -> Result<GroupSettlement> {
        self.settle_ack_skipping(group, ev, identity, acked_by, now, &SkipSlots::new())
    }

    /// [`GroupRegistry::settle_ack`] whose contiguity may cross
    /// `skip` — ONLY slots the caller proved this group was never
    /// owed (its scope predicate rejects them). A group-owed slot in
    /// `(checkpoint, ev.seq)` is never in a proven skip set, so it
    /// still refuses [`StoreError::AckGap`] and settles nothing.
    pub fn settle_ack_skipping(
        &mut self,
        group: &str,
        ev: &SourcedEvent,
        identity: &DeliveryIdentity,
        acked_by: &str,
        now: i64,
        skip: &SkipSlots,
    ) -> Result<GroupSettlement> {
        let g = self
            .groups
            .get_mut(group)
            .ok_or_else(|| StoreError::AckRefused(format!("unknown group {group:?}")))?;
        if !g.members.contains_key(acked_by) {
            return Err(StoreError::AckRefused(format!(
                "{acked_by} is not a member of group {group:?}"
            )));
        }
        let _ = now;
        if ev.event.seq < 1 {
            return Err(StoreError::AckRefused(format!(
                "event {} has invalid seq {}; delivery identities are 1-based",
                ev.event.event_id, ev.event.seq
            )));
        }
        // The acked event must live in the incarnation the
        // checkpoint position was earned against (when bound): a
        // replacement log's same-seq event is a different delivery.
        if let Some(bound) = g.checkpoint.incarnation(&ev.source) {
            if ev.incarnation.as_deref() != Some(bound) {
                return Err(StoreError::AckRefused(format!(
                    "event {} is from incarnation {:?} of {} but the group \
                     checkpoint position was earned against {bound}",
                    ev.event.event_id, ev.incarnation, ev.source
                )));
            }
        }
        // Idempotent replay of the just-settled delivery (the
        // crash-retry / second-member ack): same identity already
        // settled, checkpoint already past it.
        if g.last_settled.as_ref() == Some(identity)
            && g.checkpoint.position(&ev.source) >= ev.event.seq
        {
            return Ok(GroupSettlement {
                checkpoint: g.checkpoint.clone(),
                acked_by: acked_by.to_string(),
                identity: identity.clone(),
                idempotent_replay: true,
            });
        }
        let current = g
            .outstanding
            .clone()
            .ok_or_else(|| StoreError::StaleGeneration {
                group: group.to_string(),
                expected: None,
                found: identity.generation,
            })?;
        if identity.generation.is_none()
            || current.identity.generation != identity.generation
            || current.identity.event_id != identity.event_id
            || current.identity.source != identity.source
            || current.identity.incarnation != identity.incarnation
        {
            return Err(StoreError::StaleGeneration {
                group: group.to_string(),
                expected: current.identity.generation,
                found: identity.generation,
            });
        }
        // The contiguous cursor rule decides advancement: only the
        // caller-proven `skip` slots may be crossed. A group-owed
        // slot between the checkpoint and this delivery is never in
        // a proven skip set, so it refuses AckGap and settles nothing.
        let mut next = g
            .checkpoint
            .advance_skipping(std::slice::from_ref(ev), skip)?;
        // Bind the earned position to this delivery's incarnation.
        if let Some(inc) = &ev.incarnation {
            next.inc.insert(ev.source.clone(), inc.clone());
            next.legacy.remove(&ev.source);
            next.legacy_proof.remove(&ev.source);
        }
        g.checkpoint = next.clone();
        g.outstanding = None;
        g.last_settled = Some(identity.clone());
        Ok(GroupSettlement {
            checkpoint: next,
            acked_by: acked_by.to_string(),
            identity: identity.clone(),
            idempotent_replay: false,
        })
    }
}

/// Durable snapshot of one group (scope + checkpoint + generation
/// counter + last settled identity) for SQLite persistence by the
/// caller. Members and the outstanding assignment are volatile
/// (lease-governed) and are rebuilt by re-join after a restart.
/// `last_settled` persists so a post-restart idempotent ack replay
/// of that exact delivery resolves via the replay shortcut; any
/// other ack still goes through full settlement validation, and
/// with `last_settled == None` (rows written before it existed)
/// there is no replay shortcut at all — a group with no outstanding
/// assignment refuses as stale.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupSnapshot {
    pub scope: GroupScope,
    pub checkpoint: Cursor,
    pub next_generation: u64,
    pub last_settled: Option<DeliveryIdentity>,
}

impl GroupRegistry {
    pub fn snapshot(&self, group: &str) -> Option<GroupSnapshot> {
        self.groups.get(group).map(|g| GroupSnapshot {
            scope: g.scope.clone(),
            checkpoint: g.checkpoint.clone(),
            next_generation: g.next_generation,
            last_settled: g.last_settled.clone(),
        })
    }
    pub fn snapshots(&self) -> Vec<GroupSnapshot> {
        self.groups
            .values()
            .map(|g| GroupSnapshot {
                scope: g.scope.clone(),
                checkpoint: g.checkpoint.clone(),
                next_generation: g.next_generation,
                last_settled: g.last_settled.clone(),
            })
            .collect()
    }
    pub fn group_names(&self) -> Vec<String> {
        self.groups.keys().cloned().collect()
    }
    /// Restore one persisted group (no members, no outstanding).
    pub fn restore(&mut self, snap: GroupSnapshot) {
        self.groups.insert(
            snap.scope.name.clone(),
            GroupState {
                scope: snap.scope,
                checkpoint: snap.checkpoint,
                members: BTreeMap::new(),
                outstanding: None,
                passed_over: None,
                next_generation: snap.next_generation,
                last_settled: snap.last_settled,
            },
        );
    }

    /// The last settled delivery identity for `group`, if any.
    pub fn last_settled(&self, group: &str) -> Option<DeliveryIdentity> {
        self.groups.get(group).and_then(|g| g.last_settled.clone())
    }

    /// Retire one source's checkpoint position when it was earned
    /// against a different incarnation than `incarnation` (the log
    /// was deleted and recreated under the same name): the position
    /// drops to zero and redelivers, never skips the new log.
    /// Returns true when a position was retired.
    pub fn retire_mismatched_source(
        &mut self,
        group: &str,
        source: &BrainName,
        incarnation: &str,
    ) -> bool {
        let Some(g) = self.groups.get_mut(group) else {
            return false;
        };
        // Bound to a different incarnation, or UNBOUND with a
        // positive position (legacy-unproven: spends as zero and
        // must be re-earned from the start, never bound at its old
        // high seq by the first lower-seq ack).
        let retire = match g.checkpoint.incarnation(source) {
            Some(bound) => bound != incarnation,
            None => g.checkpoint.position(source) > 0,
        };
        if !retire {
            return false;
        }
        g.checkpoint = g.checkpoint.without_source(source);
        // The settled identity of a retired source is stale proof
        // for a log that no longer exists: drop it with the position.
        if g.last_settled.as_ref().is_some_and(|s| &s.source == source) {
            g.last_settled = None;
        }
        true
    }

    /// Advance `group`'s position for `source` to `floor` in log
    /// `incarnation`, across slots that will never be delivered. The
    /// caller proves that every group-owed slot up to `floor` is
    /// archived and has been named to a member. A position never moves
    /// down.
    pub fn cross_archived(
        &mut self,
        group: &str,
        source: &BrainName,
        incarnation: &str,
        floor: i64,
    ) {
        let Some(g) = self.groups.get_mut(group) else {
            return;
        };
        if floor > g.checkpoint.position(source) {
            g.checkpoint = g
                .checkpoint
                .with_recovery_position(source, floor, incarnation);
        }
    }

    /// Lower `group`'s position for `source` to `head` when it was
    /// earned against this `incarnation` and is ahead of the head (the
    /// log lost its tail): events appended at the reused seqs are owed
    /// again. Returns the position it was lowered from.
    pub fn clamp_to_head(
        &mut self,
        group: &str,
        source: &BrainName,
        incarnation: &str,
        head: i64,
    ) -> Option<i64> {
        let g = self.groups.get_mut(group)?;
        let from = g.checkpoint.position(source);
        if g.checkpoint.incarnation(source) != Some(incarnation) || from <= head {
            return None;
        }
        g.checkpoint = g
            .checkpoint
            .with_recovery_position(source, head, incarnation);
        // Proof and assignments of lost slots name events that no
        // longer exist.
        if g.last_settled
            .as_ref()
            .is_some_and(|s| &s.source == source && s.seq > head)
        {
            g.last_settled = None;
        }
        if g.outstanding
            .as_ref()
            .is_some_and(|a| &a.identity.source == source && a.identity.seq > head)
        {
            g.outstanding = None;
        }
        Some(from)
    }

    /// Clone only `group`'s entry into a standalone registry for
    /// single-group trial/rollback without copying unrelated groups.
    pub fn isolate_group(&self, group: &str) -> GroupRegistry {
        let mut groups = std::collections::BTreeMap::new();
        if let Some(g) = self.groups.get(group) {
            groups.insert(group.to_string(), g.clone());
        }
        GroupRegistry { groups }
    }

    /// Replace one group's full in-memory state with `other`'s copy
    /// (atomic settlement rollback: restore the pre-settlement group
    /// when the durable publish fails, members included).
    pub fn restore_from(&mut self, other: &GroupRegistry, group: &str) {
        match other.groups.get(group) {
            Some(g) => {
                self.groups.insert(group.to_string(), g.clone());
            }
            None => {
                self.groups.remove(group);
            }
        }
    }

    /// Read-only deliverability peek for presentation (digest):
    /// would `member` be the assignee for `ev` right now? Mirrors
    /// [`GroupRegistry::claim_assignment`] without mutating —
    /// no assignment is created, no generation is consumed, and
    /// nothing is settled. A live outstanding assignment for a
    /// DIFFERENT event does not hide this queued event from the
    /// deterministic pick: digest counts stay
    /// consistent (N pending before a claim, N after it) instead of
    /// dropping to 1 until the head settles.
    pub fn peek_deliverable(&self, group: &str, ev: &SourcedEvent, member: &str, now: i64) -> bool {
        let Some(g) = self.groups.get(group) else {
            return false;
        };
        if ev.incarnation.is_none() {
            return false; // claim would refuse: no delivery identity
        }
        if self.is_settled(group, ev) {
            return false; // already settled for the group
        }
        if let Some(a) = &g.outstanding {
            if a.lease_until > now
                && a.identity.event_id == ev.event.event_id
                && a.identity.source == ev.source
                && a.identity.incarnation == ev.incarnation.clone().unwrap_or_default()
            {
                return a.assignee == member;
            }
            // Live assignment for another event: this event is
            // queued behind it; fall through to the pick.
        }
        Self::pick(g, now).as_deref() == Some(member)
    }
}

/// A journaled group settlement whose receipt was recorded but
/// whose group-checkpoint publish may not have landed (crash
/// between receipt and checkpoint). Recovery republishes the
/// journaled checkpoint once; it never retracts the receipt and
/// never double-advances (the checkpoint CAS is position-checked
/// by the caller's existing publish path).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingGroupSettlement {
    pub identity: DeliveryIdentity,
    pub acked_by: String,
    pub next_checkpoint: Cursor,
    pub receipt_recorded: bool,
    pub checkpoint_published: bool,
}

/// Recovery decision for a [`PendingGroupSettlement`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GroupRecovery {
    /// Receipt stands; publish this checkpoint to complete settlement.
    RepublishCheckpoint(Cursor),
    /// Already published (or superseded past it); drop the journal.
    AlreadySettled,
}

pub fn recover_group_settlement(
    pending: &PendingGroupSettlement,
    current: &Cursor,
) -> GroupRecovery {
    if pending.checkpoint_published {
        return GroupRecovery::AlreadySettled;
    }
    // Published iff every journaled position is already spent.
    let spent = pending
        .next_checkpoint
        .positions()
        .iter()
        .all(|(s, seq)| current.position(s) >= *seq);
    if spent {
        GroupRecovery::AlreadySettled
    } else {
        GroupRecovery::RepublishCheckpoint(pending.next_checkpoint.clone())
    }
}

/// Target-aware ack resolution (A9/A12). With an explicit target,
/// the ack must name that target (and, for generation-carrying
/// deliveries, the generation rides on the candidate identity and
/// is validated at settlement). Without one (legacy event_ids-only),
/// the ack is valid ONLY when exactly one live target can own it
/// and that delivery is not generation-sensitive.
pub fn resolve_ack_target(
    candidates: &[DeliveryIdentity],
    requested: Option<&SettlementTarget>,
) -> Result<DeliveryIdentity> {
    match requested {
        Some(target) => {
            let hits: Vec<&DeliveryIdentity> =
                candidates.iter().filter(|c| &c.target == target).collect();
            match hits.as_slice() {
                [one] => Ok((*one).clone()),
                [] => Err(StoreError::AckRefused(format!(
                    "no live delivery for target {}",
                    target.key()
                ))),
                _ => Err(StoreError::AmbiguousAck(format!(
                    "{} live deliveries match target {}",
                    hits.len(),
                    target.key()
                ))),
            }
        }
        None => {
            // Legacy inference (A9/A12): valid ONLY for a single
            // live target that is not generation-sensitive. More
            // than one live target — even when one of them is a
            // generation delivery legacy could never settle — is
            // ambiguous, because the caller's intent cannot be
            // inferred; name the target instead.
            match candidates {
                [] => Err(StoreError::EventNotFound(
                    "no live delivery for legacy ack".into(),
                )),
                [one] if one.generation.is_none() => Ok(one.clone()),
                [_] => Err(StoreError::AckRefused(
                    "generation-sensitive deliveries are excluded from legacy ack \
                     inference (A12); use a target-aware ack naming the current generation"
                        .into(),
                )),
                _ => Err(StoreError::AmbiguousAck(format!(
                    "legacy ack could match {} live targets; name the settlement target",
                    candidates.len()
                ))),
            }
        }
    }
}

/// Retention eligibility (A7): reuse the frozen live window
/// ([`BusCaps::live_max_events`] / [`BusCaps::live_days`], 90d/100k)
/// only — no second caps. An event is held while any matching
/// durable subscription/group checkpoint has not passed it.
pub fn durable_checkpoint_holds(cursor: &Cursor, source: &BrainName, seq: i64) -> bool {
    seq >= 1 && cursor.position(source) < seq
}

/// Oldest seq still inside the count half of the frozen live
/// window for a source at `head_seq`.
pub fn live_window_floor_seq(head_seq: i64, caps: &BusCaps) -> i64 {
    if head_seq <= 0 {
        return 0;
    }
    let keep = caps.live_max_events.max(1) as i64;
    (head_seq - keep + 1).max(1)
}

/// Loud overrun notice (A7): a durable checkpoint still needs an
/// event the frozen live window can no longer hold. The caller
/// emits this as a notification event to the affected owner; it is
/// never silent and never substitutes archive-follow for live
/// delivery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetentionOverrun {
    pub target: SettlementTarget,
    pub source: BrainName,
    pub needed_seq: i64,
    pub window_floor_seq: i64,
}

pub fn retention_overrun(
    target: &SettlementTarget,
    cursor: &Cursor,
    source: &BrainName,
    head_seq: i64,
    caps: &BusCaps,
) -> Option<RetentionOverrun> {
    let needed = cursor.position(source) + 1;
    let floor = live_window_floor_seq(head_seq, caps);
    if needed >= 1 && needed < floor {
        Some(RetentionOverrun {
            target: target.clone(),
            source: source.clone(),
            needed_seq: needed,
            window_floor_seq: floor,
        })
    } else {
        None
    }
}

/// A whole ack batch that passed [`Cursor::validate_ack`]: the
/// advanced cursor, the base cursor it was computed from, the bound
/// session/agent whose evidence validated it, and the exact
/// per-source canonical `(seq, event_id)` slots to settle. Fields
/// are private and there is no other constructor, so holding one
/// proves sent-evidence (or an already-committed position, for the
/// slots in `committed`) and contiguity were both checked for
/// precisely these slots. Settlement re-resolves every slot
/// against the store and refuses if the stored event no longer —
/// or never did — sit at the validated seq.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedAck {
    next: Cursor,
    base: Cursor,
    // The stored checkpoint this token may persist OVER when it
    // was validated against a reconciled base
    // ([`Cursor::validate_ack_reconciled`]): the CAS compares the
    // stored bytes against this, never against the reconciled
    // intermediate nobody persisted. `None` = the base itself.
    checkpoint_base: Option<Cursor>,
    session_id: String,
    agent_id: String,
    // Receipt keys a durable `presented` row may sit under for the
    // committed slots: the bound agent plus the session's legacy
    // pre-registration key (see `SentIds::legacy_agent_id`).
    // Settlement still WRITES under `agent_id` alone.
    committed_agents: Vec<String>,
    per_source: BTreeMap<BrainName, Vec<(i64, String)>>,
    // Slots already at/below `base` when validated: settlement must
    // find a durable `presented` row for the bound agent.
    committed: BTreeMap<BrainName, Vec<(i64, String)>>,
    // Legacy predecessors this advance spends (turn-7 F4): per
    // touched source, a base position that was legacy-unproven
    // or kept only on a legacy-continuity proof. Settlement
    // re-checks the durable `presented` receipt AT that seq
    // under THIS token's receipt keys — a reconciliation proven
    // by another agent's receipt can never validate an advance
    // for the bound agent.
    legacy_predecessors: BTreeMap<BrainName, i64>,
    // Incarnation bindings of the settleable sources, captured
    // from the base cursor at validation (2f7b t1 F3):
    // settlement verifies each against the receiving
    // partition's live incarnation, so evidence from a retired
    // log can never write a receipt into its replacement.
    source_incarnations: BTreeMap<BrainName, String>,
}

impl ValidatedAck {
    /// The cursor to persist (LAST, after settlement) once every
    /// source in [`ValidatedAck::sources`] has settled.
    pub fn next_cursor(&self) -> &Cursor {
        &self.next
    }

    /// The checkpoint this advance was computed from.
    pub fn base_cursor(&self) -> &Cursor {
        &self.base
    }

    /// The stored checkpoint bytes this token may replace: the
    /// pre-reconciliation cursor for a reconciled validation,
    /// else [`ValidatedAck::base_cursor`]. CAS-persist callers
    /// compare the stored blob against THIS.
    pub fn checkpoint_base(&self) -> &Cursor {
        self.checkpoint_base.as_ref().unwrap_or(&self.base)
    }

    /// The session whose sent evidence validated this batch.
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// The agent settlement writes `presented` rows for: derived
    /// from the evidence binding, never supplied at settle time.
    pub fn agent_id(&self) -> &str {
        &self.agent_id
    }

    /// The canonical `(seq, event_id)` slots to settle in `source`
    /// (empty when the batch named none of its events), in seq order.
    pub fn slots_for(&self, source: &BrainName) -> &[(i64, String)] {
        self.per_source.get(source).map_or(&[], |s| s.as_slice())
    }

    pub(crate) fn committed_slots_for(&self, source: &BrainName) -> &[(i64, String)] {
        self.committed.get(source).map_or(&[], |s| s.as_slice())
    }

    pub fn sources(&self) -> impl Iterator<Item = &BrainName> {
        self.per_source.keys()
    }

    /// The checkpoint-target binding: this token may only persist
    /// its cursor onto the session (and, when that session is
    /// registered, the agent) whose evidence validated it. The
    /// daemon calls this before the CAS publish; B's evidence can
    /// never advance A's checkpoint even when both started equal.
    /// The stable settlement-attempt identity the durable
    /// journal keys on (2f7b turn-2 F4): derived from the
    /// bound session/agent, the base and next checkpoints,
    /// and the exact slots, so a crash-retry of the same ack
    /// re-journals as the SAME attempt (its original
    /// preserve flags stand) while any different advance is
    /// a different attempt.
    pub fn attempt_id(&self) -> String {
        let mut material = format!(
            "presented:{}:{}:{}:{}",
            self.session_id,
            self.agent_id,
            String::from_utf8_lossy(&self.checkpoint_base().encode()),
            String::from_utf8_lossy(&self.next.encode()),
        );
        for (source, slots) in &self.per_source {
            for (seq, id) in slots {
                material.push_str(&format!(":{source}@{seq}={id}"));
            }
        }
        source_event_id_for_version(&material)
    }

    pub fn check_checkpoint_target(&self, session_id: &str, agent_id: Option<&str>) -> Result<()> {
        if session_id != self.session_id {
            return Err(StoreError::AckRefused(format!(
                "validated ack for session {} cannot settle session {session_id}",
                self.session_id
            )));
        }
        if let Some(agent) = agent_id {
            if agent != self.agent_id {
                return Err(StoreError::AckRefused(format!(
                    "validated ack for agent {} cannot settle agent {agent}",
                    self.agent_id
                )));
            }
        }
        Ok(())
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

/// One `bus_pins` row (M2): the crash-pairing between an event and
/// the ONE decision record a pin mints from it. Written BEFORE the
/// knowledge publish with the pre-minted `decision_entity`, so a
/// crash in between is discoverable and re-runnable with that same
/// entity — never a second decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BusPin {
    pub event_id: String,
    /// Local name of the (space) brain holding the decision.
    pub decision_brain: String,
    pub decision_entity: String,
    /// The pinning session's agent_id when registered (provenance).
    pub pinned_by: Option<String>,
    pub at: String,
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

/// The partition kind + file identity read from a
/// `state.sqlite` through a READ-ONLY connection — no open, no
/// migration, no writes (64a6 F1). This is the fallback a
/// delete gate uses when the full partition open FAILS: the
/// failure can be a recoverable write (a schema upgrade's
/// manifest stamp faults and rolls back) that leaves the kind
/// keys and every owed outbox row intact, so the kind must be
/// established without the open — proven plain deletes as
/// before, proven bundle/space refuses. Returns `None` when
/// the file carries no readable manifest at all (foreign or
/// corrupt beyond kind evidence); `Some((Err(_), _))` when
/// manifest kind keys are present but broken. The identity is
/// the file-bound `bus_source_id` (legacy partitions derive it
/// from `created_at`, exactly like
/// [`Partition::bus_source_id`]), so a caller can bind a kind
/// decision to the partition file it was read from (64a6 F2).
pub fn read_only_partition_kind(
    state_db: &std::path::Path,
) -> Option<(
    std::result::Result<crate::partition::PartitionKind, String>,
    Option<String>,
)> {
    use crate::partition::PartitionKind;
    let conn =
        Connection::open_with_flags(state_db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    let _ = conn.busy_timeout(std::time::Duration::from_secs(5));
    let get = |key: &str| -> Option<Option<String>> {
        conn.query_row(
            "SELECT value FROM manifest WHERE key = ?1",
            params![key],
            |r| r.get(0),
        )
        .optional()
        .ok()
    };
    let kind = get("space_kind")?;
    let space = get("bundle_space")?;
    let source_id = get("bus_source_id")?.filter(|s| !s.is_empty());
    let identity = match source_id {
        Some(id) => Some(id),
        None => get("created_at")?.map(|c| format!("legacy:{c}")),
    };
    let parsed = match (kind.as_deref(), space.as_deref()) {
        (None | Some(""), None | Some("")) => Ok(PartitionKind::Plain),
        (Some("space"), None | Some("")) => Ok(PartitionKind::Space),
        (Some("bundle"), Some(s)) if !s.is_empty() => BrainName::parse(s)
            .map(|space| PartitionKind::Bundle { space })
            .map_err(|e| format!("bundle_space: {e}")),
        (Some("bundle"), _) => Err("space_kind 'bundle' without a bundle_space".to_string()),
        (Some("space"), Some(_)) => Err("bundle_space with space_kind 'space'".to_string()),
        (None | Some(""), Some(_)) => Err("bundle_space without space_kind 'bundle'".to_string()),
        (Some(other), _) => Err(format!("space_kind: expected space|bundle, got {other:?}")),
    };
    Some((parsed, identity))
}

/// Read-only bundle-closeout probe over the bus (D3, item 39).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BusCloseout {
    /// Blocker / owner_question / delegation events in this
    /// partition's own log (live + archive) with no `presented` ack
    /// from any agent.
    pub unacked_blocking_events: usize,
    /// Logical events not yet published: `bus_outbox` rows not yet
    /// stamped published, plus durable `pending_emissions`
    /// obligations and `pending_writes` intents PROVEN to owe an
    /// emission whose outbox row has not landed (9605 turn-3 F2,
    /// turn-4 F1, narrowed turn-5 F2, via
    /// [`Bus::outbox_backlog`]) — any kind is unresolved
    /// bundle-local work a closeout must not delete over. A bare
    /// intent (in-flight untagged learn, never-published orphan)
    /// is not bus work and never blocks.
    pub unpublished_outbox: usize,
    /// The log's head seq at probe time (0 when empty).
    pub head_seq: i64,
}

impl BusCloseout {
    /// Is any bundle-blocking bus count nonzero?
    pub fn blocks(&self) -> bool {
        self.unacked_blocking_events > 0 || self.unpublished_outbox > 0
    }

    /// The `key=value` spelling the closeout refusal and the space
    /// completion body share.
    pub fn summary(&self) -> String {
        format!(
            "unacked_blocking_events={} unpublished_outbox={} head_seq={}",
            self.unacked_blocking_events, self.unpublished_outbox, self.head_seq
        )
    }
}

/// The deterministic space-side closeout completion identity (D3):
/// derived from the bundle's CANONICAL name plus its durable source
/// INCARNATION ([`Bus::source_incarnation`], minted with the
/// partition file), hashed to a stable ULID exactly like
/// [`source_event_id_for_version`]. A delete that crashes after the
/// space append and is retried recomputes the same id, and
/// [`Bus::append`]'s `event_id` dedupe returns the original — one
/// closeout per bundle LIFETIME. The name alone (or name + head
/// seq, which is 0 for every empty bundle) is not a lifetime: a
/// bundle deleted and recreated under a reused name is a new
/// incarnation and records its own closeout.
pub fn closeout_event_id(bundle_canonical: &BrainName, incarnation: &str) -> String {
    source_event_id_for_version(&format!("braind-closeout:{bundle_canonical}:{incarnation}"))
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
    // Refuse here, before any source state lands, what no configured
    // cap could accept: a BODY that alone busts the ceiling. A cap
    // below the ceiling may change after the row is queued, so the
    // publisher fits it (`encode_outbox_body_within`). `data` is
    // bounded by construction at render/encode time (9605 turn-2):
    // unbounded caller metadata (a huge actor label, a wide topic
    // list) never refuses an otherwise valid source write.
    if emit.body.len() > EVENT_BODY_MAX {
        return Err(StoreError::EventBodyTooLarge {
            bytes: emit.body.len(),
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
        // Stored bounded, so the row the publisher drains can
        // always be appended (the identical bound re-applies in
        // `encode_outbox_body` for rows written before it existed).
        "data": bound_outbox_data(&emit.body, &emit.data, EVENT_BODY_MAX),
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
    encode_outbox_body_within(body, data, EVENT_BODY_MAX)
}

/// [`encode_outbox_body`] fitted to `max` bytes: the publisher's
/// configured [`BusCaps::max_body_bytes`], which may be lower than
/// the ceiling the row was queued under. The data footer sheds to
/// fit; a body that alone is over the limit is cut at a character
/// boundary, so no queued row becomes undeliverable.
pub fn encode_outbox_body_within(body: &str, data: &serde_json::Value, max: usize) -> String {
    if body.len() > max {
        let marker = if max >= 3 { "..." } else { "" };
        let end = (0..=max - marker.len())
            .rev()
            .find(|i| body.is_char_boundary(*i))
            .unwrap_or(0);
        return format!("{}{marker}", &body[..end]);
    }
    let data = bound_outbox_data(body, data, max);
    if outbox_data_is_empty(&data) {
        body.to_string()
    } else {
        format!("{body}\n\n{OUTBOX_DATA_MARKER}{data}")
    }
}

fn outbox_data_is_empty(data: &serde_json::Value) -> bool {
    data.is_null() || data.as_object().is_some_and(|o| o.is_empty())
}

/// The encoded length WITHOUT bounding (the fit measure bounding
/// itself works against).
fn raw_encoded_len(body: &str, data: &serde_json::Value) -> usize {
    if outbox_data_is_empty(data) {
        body.len()
    } else {
        body.len() + 2 + OUTBOX_DATA_MARKER.len() + data.to_string().len()
    }
}

/// The reference/identity keys bounding must never damage (9605
/// turn-3 F4): the complete typed source references and the
/// writer identity ride verbatim (the actor stamp is bounded
/// FIELD-WISE inside [`bound_actor_value`], before it is ever
/// serialized) — generic string shrinking applies only to keys
/// outside this set, so a valid brain name longer than the old
/// 256-char cut keeps its item suffix and the actor stamp stays
/// parseable JSON the publisher can lift the agent_id from.
const OUTBOX_REQUIRED_DATA_KEYS: &[&str] = &[
    "transition",
    "item_ref",
    "item_id",
    "record_ref",
    "entity_id",
    "version_id",
    "rev",
    "actor",
    "agent_id",
    "title",
];

/// Bound `data` so the encoded target body fits `max` bytes
/// whenever `body` alone does (9605 turn-2): generated completion
/// bodies must never depend on unbounded accepted source data (an
/// unrestricted registration label in the actor stamp, a thousand
/// topics). Data that already fits rides BYTE-IDENTICAL. Oversized
/// data sheds, in order: the routing-topics copy (the tags carry
/// them), actor bulk (the stamp shrinks field-wise to bounded
/// identity scalars plus the complete agent_id; the full stamp
/// stays in `item_events`, reachable through `item_ref`), and an
/// over-long title; then generic shrinking of every NON-required
/// value; then, only if still oversized, every key outside the
/// required reference/identity set, then the title and the actor;
/// the last resort is no footer at all (the body itself already
/// spells the refs). Deterministic in (body, data, max), so a
/// healed or re-drained emit re-derives the identical row.
fn bound_outbox_data(body: &str, data: &serde_json::Value, max: usize) -> serde_json::Value {
    if raw_encoded_len(body, data) <= max {
        return data.clone();
    }
    let mut bounded = data.clone();
    if let Some(obj) = bounded.as_object_mut() {
        obj.remove("topics");
        if let Some(actor) = obj.get("actor").cloned() {
            obj.insert("actor".into(), bound_actor_value(&actor));
        }
        if let Some(title) = obj.get("title").and_then(|t| t.as_str()) {
            let preview: String = title.chars().take(200).collect();
            obj.insert("title".into(), serde_json::json!(preview));
        }
    }
    if raw_encoded_len(body, &bounded) <= max {
        return bounded;
    }
    // Generic shrink reaches only optional metadata: required
    // references and the (already field-bounded) actor stamp are
    // never cut mid-value.
    let bounded = match &bounded {
        serde_json::Value::Object(obj) => serde_json::Value::Object(
            obj.iter()
                .map(|(k, v)| {
                    let v = if OUTBOX_REQUIRED_DATA_KEYS.contains(&k.as_str()) {
                        v.clone()
                    } else {
                        shrink_json(v)
                    };
                    (k.clone(), v)
                })
                .collect(),
        ),
        other => shrink_json(other),
    };
    if raw_encoded_len(body, &bounded) <= max {
        return bounded;
    }
    if let Some(obj) = bounded.as_object() {
        let mut kept: serde_json::Map<String, serde_json::Value> = obj
            .iter()
            .filter(|(k, _)| OUTBOX_REQUIRED_DATA_KEYS.contains(&k.as_str()))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        // The descriptive fields go before the references do.
        for shed in [None, Some("title"), Some("actor")] {
            if let Some(key) = shed {
                kept.remove(key);
            }
            let candidate = serde_json::Value::Object(kept.clone());
            if raw_encoded_len(body, &candidate) <= max {
                return candidate;
            }
        }
    }
    serde_json::json!({})
}

/// The actor stamp shrunk to writer IDENTITY: for the daemon's
/// origin-JSON stamp, the origin scalars and the agent's
/// `agent_id` — every free-text registration label (harness,
/// model, persona, …) is provenance bulk that stays in the source
/// `item_events` row. The scalars themselves are bounded HERE,
/// field-wise, before the stamp is re-serialized (9605 turn-3
/// F4): the registry accepts any nonempty session id, so the
/// identity fields can be arbitrarily long on their own — each
/// rides as at most a 256-char preview (the full stamp stays in
/// `item_events`), while the registered `agent_id` the publisher
/// lifts onto the envelope rides COMPLETE. A non-JSON actor is a
/// 200-char preview, the same bound item titles already ride.
fn bound_actor_value(actor: &serde_json::Value) -> serde_json::Value {
    let stamp = match actor {
        serde_json::Value::String(s) => match serde_json::from_str::<serde_json::Value>(s) {
            Ok(v) if v.is_object() => Some(v),
            _ => {
                return serde_json::json!(s.chars().take(200).collect::<String>());
            }
        },
        serde_json::Value::Object(_) => Some(actor.clone()),
        _ => None,
    };
    let Some(stamp) = stamp else {
        return actor.clone();
    };
    let scalar = |v: &serde_json::Value| !v.is_array() && !v.is_object();
    let bounded_scalar = |v: &serde_json::Value| match v {
        serde_json::Value::String(s) => {
            serde_json::json!(s.chars().take(256).collect::<String>())
        }
        other => other.clone(),
    };
    let mut kept = serde_json::Map::new();
    for key in ["host", "user", "session", "actor"] {
        if let Some(v) = stamp.get(key).filter(|v| scalar(v)) {
            kept.insert(key.into(), bounded_scalar(v));
        }
    }
    if let Some(agent_id) = stamp
        .get("agent")
        .and_then(|a| a.get("agent_id"))
        .filter(|v| scalar(v))
    {
        kept.insert(
            "agent".into(),
            serde_json::json!({ "agent_id": agent_id.clone() }),
        );
    }
    // Keep the original ride shape: a stamp string stays a string
    // (the publisher re-parses it for the envelope agent_id).
    if actor.is_string() {
        serde_json::json!(serde_json::Value::Object(kept).to_string())
    } else {
        serde_json::Value::Object(kept)
    }
}

/// Last-resort generic shrink: strings to 256 chars, arrays to
/// their first 8 shrunk items, objects value-wise.
fn shrink_json(value: &serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::String(s) => {
            serde_json::json!(s.chars().take(256).collect::<String>())
        }
        serde_json::Value::Array(items) => {
            serde_json::Value::Array(items.iter().take(8).map(shrink_json).collect())
        }
        serde_json::Value::Object(obj) => serde_json::Value::Object(
            obj.iter()
                .map(|(k, v)| (k.clone(), shrink_json(v)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// Recover the outbox `data` a published event's body carries, or
/// `None` when the event was not outbox-published with data. The
/// footer is framed as the body's FINAL LINE (9605 turn-2 F3): a
/// title or actor spelling the bare marker mid-text — or inside
/// the footer's own JSON, where it rides escaped on that one line
/// — can no longer split the JSON in the wrong place.
pub fn parse_outbox_data(body: &str) -> Option<serde_json::Value> {
    let footer = body.lines().last()?;
    let json = footer.strip_prefix(OUTBOX_DATA_MARKER)?;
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

fn attach_tags(conn: &Connection, events: &mut [Event]) -> Result<()> {
    if events.is_empty() {
        return Ok(());
    }
    const BATCH: usize = 250;
    for chunk in events.chunks_mut(BATCH) {
        let placeholders: Vec<String> = (1..=chunk.len()).map(|i| format!("?{i}")).collect();
        let sql = format!(
            "SELECT event_id, tag FROM bus_event_tags WHERE event_id IN ({}) ORDER BY event_id, tag",
            placeholders.join(", ")
        );
        let mut stmt = conn.prepare(&sql)?;
        let mut by_id: HashMap<String, Vec<String>> = HashMap::with_capacity(chunk.len());
        let rows = stmt.query_map(
            rusqlite::params_from_iter(chunk.iter().map(|e| e.event_id.as_str())),
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )?;
        for row in rows {
            let (id, tag) = row?;
            by_id.entry(id).or_default().push(tag);
        }
        for ev in chunk.iter_mut() {
            if let Some(tags) = by_id.remove(&ev.event_id) {
                ev.tags = tags;
            }
        }
    }
    Ok(())
}

/// [`Bus::after`] against a caller-held connection/transaction.
fn after_in(conn: &Connection, after_seq: i64, limit: usize) -> Result<Vec<Event>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {EVENT_COLS} FROM bus_events WHERE seq > ?1 ORDER BY seq ASC LIMIT ?2"
    ))?;
    let rows = stmt.query_map(params![after_seq, limit as i64], |r| row_to_event(r, None))?;
    let mut events: Vec<Event> = rows.collect::<rusqlite::Result<_>>()?;
    attach_tags(conn, &mut events)?;
    Ok(events)
}

/// [`Bus::head_seq`] against a caller-held connection/transaction.
fn head_in(conn: &Connection) -> Result<i64> {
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

/// A stretch of one log's archive proven to hold nothing a predicate
/// accepts: every archived seq in `(after, through]`. Archived rows
/// never change and `through` never passes a live row, so it stays
/// true for that log lifetime as long as the predicate only narrows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClearArchive {
    pub after: i64,
    pub through: i64,
}

/// Archived rows the eligibility probe reads per statement.
const PROBE_CHUNK: usize = 250;

/// Does any archived event in `(pos, floor]` satisfy `pred`?
/// The archived half of the pre-window question
/// ([`Bus::page_after_matching`]): tags ride along, so the
/// predicate sees exactly what a live delivery filter sees.
/// Rows are read [`PROBE_CHUNK`] at a time with one tag lookup per
/// chunk, and the probe stops at the first match (b149 turn-5 F6):
/// the archived range — bodies included — is never materialized
/// before the first predicate evaluation, and a row behind the match
/// is never decoded. Proving "none" still reads the range — the
/// archive is the only place that answer lives — which is why a
/// caller remembers it ([`ClearArchive`]).
fn archived_any_eligible(
    conn: &Connection,
    source: &BrainName,
    incarnation: Option<&str>,
    pos: i64,
    floor_seq: i64,
    pred: &dyn Fn(&SourcedEvent) -> bool,
) -> Result<bool> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {EVENT_COLS}, archived_at FROM bus_events_archive \
         WHERE seq > ?1 AND seq <= ?2 ORDER BY seq ASC LIMIT {PROBE_CHUNK}"
    ))?;
    let mut after = pos;
    loop {
        let mut chunk = Vec::with_capacity(PROBE_CHUNK);
        // A row that cannot be decoded refuses only if nothing
        // before it matches.
        let mut undecodable = None;
        let mut rows = stmt.query(params![after, floor_seq])?;
        while let Some(row) = rows.next()? {
            let decoded = row
                .get::<_, String>(10)
                .and_then(|archived_at| row_to_event(row, Some(archived_at)));
            match decoded {
                Ok(ev) => chunk.push(ev),
                Err(e) => {
                    undecodable = Some(e);
                    break;
                }
            }
        }
        drop(rows);
        let read = chunk.len();
        attach_tags(conn, &mut chunk)?;
        for event in chunk {
            after = event.seq;
            let sourced = SourcedEvent {
                source: source.clone(),
                event,
                incarnation: incarnation.map(str::to_string),
            };
            if pred(&sourced) {
                return Ok(true);
            }
        }
        if let Some(e) = undecodable {
            return Err(e.into());
        }
        if read < PROBE_CHUNK {
            return Ok(false);
        }
    }
}

/// [`Bus::window_floor_seq`] against a caller-held
/// connection/transaction.
fn floor_in(conn: &Connection) -> Result<i64> {
    Ok(conn.query_row(
        "SELECT COALESCE((SELECT MAX(seq) FROM bus_events_archive), 0)",
        [],
        |r| r.get(0),
    )?)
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

/// Resolve ack ids against ONE source inside `conn` (a transaction):
/// every id is strictly canonicalized and must exist live-or-archive
/// here — a miss is unknown/foreign ([`StoreError::EventNotFound`])
/// and the caller writes nothing.
fn resolve_in(
    conn: &Connection,
    source: &BrainName,
    event_ids: &[&str],
) -> Result<(Vec<SourcedEvent>, Vec<String>)> {
    let mut resolved = Vec::with_capacity(event_ids.len());
    let mut canon_ids = Vec::with_capacity(event_ids.len());
    for raw in event_ids {
        let id = canonical_event_id(raw)?;
        let event = get_any(conn, &id)?.ok_or_else(|| StoreError::EventNotFound(id.clone()))?;
        canon_ids.push(id);
        resolved.push(SourcedEvent {
            source: source.clone(),
            event,
            incarnation: None,
        });
    }
    Ok((resolved, canon_ids))
}

/// A durable `presented` receipt AT `seq` for one of `agents`
/// in this log (live or archive) — the exact-position query
/// legacy continuity and turn-7 F4 predecessor re-checks share.
fn presented_at_seq_in(conn: &Connection, seq: i64, agents: &[String]) -> Result<bool> {
    if seq < 1 {
        return Ok(false);
    }
    for agent in agents {
        for table in ["bus_events", "bus_events_archive"] {
            let found: Option<i64> = conn
                .query_row(
                    &format!(
                        "SELECT 1 FROM {table} e \
                         JOIN bus_acks a ON a.event_id = e.event_id \
                         WHERE a.agent_id = ?1 AND a.state = 'presented' AND e.seq = ?2 \
                         LIMIT 1"
                    ),
                    params![agent, seq],
                    |r| r.get(0),
                )
                .optional()?;
            if found.is_some() {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// Re-resolve a token's slots for ONE source against the store:
/// every id must still sit at its validated seq (a fabricated seq
/// in the validation input is caught here even if the same
/// fabrication was marked sent), and every slot that was already
/// at/below the token's base cursor must already hold a durable
/// `presented` row for the bound agent — that row plus the restored
/// checkpoint is what makes a post-restart retry idempotent without
/// volatile sent evidence. Returns the canonical ids to settle.
/// Read-only: callers run this for every source before ANY source
/// writes ([`Bus::verify_presented`]).
fn verify_token_in(
    conn: &Connection,
    source: &BrainName,
    validated: &ValidatedAck,
    current_incarnation: &str,
) -> Result<Vec<String>> {
    // 2f7b t1 F3 + turn-2 F3: settlement for this source
    // REQUIRES a matching incarnation binding. A token bound
    // to another incarnation refuses, and a token with NO
    // binding for a source it would write refuses too —
    // unbound sent evidence settles nothing, on every public
    // path (both preflight and settlement run through here).
    if !validated.slots_for(source).is_empty() {
        match validated.source_incarnations.get(source) {
            Some(bound) if bound == current_incarnation => {}
            Some(bound) => {
                return Err(StoreError::AckRefused(format!(
                    "validated ack for {source} is bound to retired incarnation {bound}, \
                     not this log's {current_incarnation}"
                )));
            }
            None => {
                return Err(StoreError::AckRefused(format!(
                    "validated ack for {source} carries no incarnation binding: \
                     sent evidence must be captured from the delivering log"
                )));
            }
        }
    }
    // Turn-7 F4: a legacy predecessor this advance spends is
    // re-checked HERE, under the token's own receipt keys — a
    // reconciliation proven by another agent's receipt (the
    // keys `reconciled_cursor_for` was called with are not the
    // token's) refuses before any source writes.
    if let Some(pred) = validated.legacy_predecessors.get(source) {
        if !presented_at_seq_in(conn, *pred, &validated.committed_agents)? {
            return Err(StoreError::AckRefused(format!(
                "legacy position {pred} for {source} has no presented receipt \
                 for agent {} (another agent's receipt cannot validate this advance)",
                validated.agent_id()
            )));
        }
    }
    let mut ids = Vec::with_capacity(validated.slots_for(source).len());
    for (seq, id) in validated.slots_for(source) {
        let stored = get_any(conn, id)?.ok_or_else(|| StoreError::EventNotFound(id.clone()))?;
        if stored.seq != *seq {
            return Err(StoreError::ConflictingEventPosition(format!(
                "event {id} validated at {source} seq {seq} but stored at seq {}",
                stored.seq
            )));
        }
        ids.push(id.clone());
    }
    for (_, id) in validated.committed_slots_for(source) {
        // The receipt may sit under the bound agent or under the
        // same session's legacy pre-registration key; either proves
        // THIS session's durable commit. Any other key proves
        // nothing.
        let mut presented = false;
        for agent in &validated.committed_agents {
            let row: Option<i64> = conn
                .query_row(
                    "SELECT 1 FROM bus_acks WHERE event_id = ?1 AND agent_id = ?2 \
                     AND state = 'presented' LIMIT 1",
                    params![id, agent],
                    |r| r.get(0),
                )
                .optional()?;
            if row.is_some() {
                presented = true;
                break;
            }
        }
        if !presented {
            return Err(StoreError::AckRefused(format!(
                "event {id} is at/below the checkpoint for {source} but has no \
                 presented row for agent {} (no durable commit to retry)",
                validated.agent_id()
            )));
        }
    }
    Ok(ids)
}

/// The durable settlement journal (2f7b turn-2 F4): one row
/// per (attempt, event) a `record_presented` settlement is
/// about to write, in the SAME transaction as the receipt —
/// which rows the attempt introduced (`preserve = 0`) versus
/// rows that predated it, the session/agent, and the cursor
/// the attempt must publish. A failed checkpoint publish
/// retracts through the journal; when the retraction itself
/// fails (or the daemon dies between the commits), the
/// journal survives in this partition and recovery
/// ([`Bus::pending_presented`] +
/// [`Bus::settle_pending_presented`]) finishes the decision
/// after restart by comparing the session checkpoint against
/// the journaled next cursor. Created lazily here: the table
/// is bus-internal bookkeeping, absent on partitions that
/// never settled through `record_presented`.
fn ensure_pending_table(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS bus_pending_presented (\
             attempt_id TEXT NOT NULL, \
             event_id TEXT NOT NULL, \
             agent_id TEXT NOT NULL, \
             session_id TEXT NOT NULL, \
             preserve INTEGER NOT NULL, \
             next_cursor BLOB NOT NULL, \
             at TEXT NOT NULL, \
             PRIMARY KEY (attempt_id, event_id))",
    )?;
    Ok(())
}

fn pending_table_exists(conn: &Connection) -> Result<bool> {
    let row: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' \
             AND name = 'bus_pending_presented' LIMIT 1",
            [],
            |r| r.get(0),
        )
        .optional()?;
    Ok(row.is_some())
}

/// One incomplete settlement attempt journaled in a partition
/// (2f7b turn-2 F4): receipts were written, but whether the
/// checkpoint publish landed is not yet confirmed. Recovery
/// compares the session's durable checkpoint against
/// `next_cursor` for this source: at/past it, the attempt
/// published and its receipts stand; behind it, the attempt
/// failed and the rows it introduced retract.
#[derive(Debug, Clone, PartialEq)]
pub struct PendingPresented {
    pub attempt_id: String,
    pub session_id: String,
    pub agent_id: String,
    pub next_cursor: Cursor,
    /// Every event id the attempt settled in this source.
    pub event_ids: Vec<String>,
}

fn write_ack_rows(
    conn: &Connection,
    agent_id: &str,
    event_ids: &[String],
    state: AckState,
) -> Result<()> {
    let now = Utc::now().to_rfc3339();
    let mut put = conn.prepare(
        "INSERT OR IGNORE INTO bus_acks (event_id, agent_id, state, at) VALUES (?1, ?2, ?3, ?4)",
    )?;
    for id in event_ids {
        put.execute(params![id, agent_id, state.as_str(), now])?;
    }
    Ok(())
}

/// Which clock an append is admitted by (9605 turn-5 F1,
/// turn-7 F2, turn-8 F2): a HISTORICAL append carries its
/// event's own source time and is charged to that time's
/// window, bounded by the wall clock so a future source time
/// can never become a future admission; a LIVE append is
/// admitted at the wall clock sampled inside the append
/// transaction (production — `None`), or at a
/// caller-supplied sample (`Some` — tests and other
/// injectable-clock callers), under the partition's single
/// monotonic admission clock (`LiveAdmissionClock`): stamps
/// never settle against stored future stamps, but genuinely
/// committed live admissions ahead of the sample still spend
/// capacity. On every path the stored rate windows run on
/// the append's own clock: a future admission counts only in
/// its own window and frees nothing before its time.
enum AdmissionClock {
    Historical(DateTime<Utc>),
    Live(Option<DateTime<Utc>>),
}

/// One LIVE admission genuinely committed through
/// [`Bus::append_inner`] in this process (64a6 turn-2 F4):
/// its stored stamp, and where it sits on the partition's
/// monotonic virtual admission timeline.
struct TrackedAdmission {
    stamp: DateTime<Utc>,
    virtual_at: DateTime<Utc>,
}

/// The per-partition monotonic live-admission clock. The
/// virtual timeline only moves forward: it advances by the
/// forward movement of successive live samples (and, on the
/// production clock, by real elapsed time when the wall
/// sample moved backward), and is pulled up to a sample
/// that is ahead of it. A backward wall step of ANY size
/// therefore never moves it back, and a genuinely committed
/// admission ages on this timeline — never on the distance
/// between its stored wall stamp and a later wall sample.
struct LiveAdmissionClock {
    last_sample: DateTime<Utc>,
    virtual_now: DateTime<Utc>,
    last_instant: std::time::Instant,
    admissions: Vec<TrackedAdmission>,
}

/// Genuinely recent live admissions, per partition file
/// (directory + file-bound source identity). This is the
/// ONLY source of "a stored stamp ahead of the current
/// sample still spends capacity": a pre-existing future
/// row (seeded, poisoned, or stamped by an older build)
/// was never committed through this process's live path,
/// so it is not tracked here and simply defers to its own
/// window. The daemon is the single writer process on the
/// host, so process-lifetime tracking covers every genuine
/// live admission; across a restart, a prior process's
/// stamps are ordinary stored rows counted in their own
/// windows.
static LIVE_ADMISSION_CLOCKS: std::sync::LazyLock<
    std::sync::Mutex<HashMap<String, LiveAdmissionClock>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(HashMap::new()));

/// What one live append needs from the monotonic clock: the
/// virtual "now" its admission will be recorded at, the
/// tracked admissions ahead of its sample still spending
/// burst / sustained capacity, and the newest tracked stamp
/// (admission stamps stay monotonic in commit order).
struct LiveClockSnapshot {
    key: String,
    virtual_now: DateTime<Utc>,
    burst_extra: i64,
    sustained_extra: i64,
    newest_tracked: Option<DateTime<Utc>>,
}

/// The live-clock registry key for one partition file: its
/// directory plus its file-bound `bus_source_id` (legacy:
/// `created_at`), read inside the append transaction.
fn live_admission_key(tx: &Connection, dir: &std::path::Path) -> String {
    let get = |key: &str| -> Option<String> {
        tx.query_row(
            "SELECT value FROM manifest WHERE key = ?1",
            params![key],
            |r| r.get(0),
        )
        .optional()
        .ok()
        .flatten()
        .filter(|s: &String| !s.is_empty())
    };
    let source = get("bus_source_id")
        .or_else(|| get("created_at"))
        .unwrap_or_default();
    format!("{}|{source}", dir.display())
}

/// Advance the partition's monotonic clock to this live
/// sample and snapshot the tracked admissions ahead of it.
/// `injected` samples define their own timeline (tests):
/// only their forward movement ages tracked admissions.
/// Production samples also age by real elapsed time, so a
/// backward wall step followed by real passage still
/// expires a tracked admission on schedule.
fn advance_live_admission_clock(
    key: String,
    sample: DateTime<Utc>,
    injected: bool,
) -> LiveClockSnapshot {
    let mut clocks = LIVE_ADMISSION_CLOCKS.lock().unwrap();
    let instant = std::time::Instant::now();
    let clock = clocks
        .entry(key.clone())
        .or_insert_with(|| LiveAdmissionClock {
            last_sample: sample,
            virtual_now: sample,
            last_instant: instant,
            admissions: Vec::new(),
        });
    if clock.last_sample != sample || !clock.admissions.is_empty() {
        let forward = sample.signed_duration_since(clock.last_sample);
        let forward = if forward > chrono::Duration::zero() {
            forward
        } else {
            chrono::Duration::zero()
        };
        let elapsed = if injected {
            forward
        } else {
            let real = chrono::Duration::microseconds(
                instant
                    .saturating_duration_since(clock.last_instant)
                    .as_micros() as i64,
            );
            forward.max(real)
        };
        clock.virtual_now = (clock.virtual_now + elapsed).max(sample);
        clock.last_sample = sample;
        clock.last_instant = instant;
        let cutoff = clock.virtual_now - chrono::Duration::seconds(600);
        clock.admissions.retain(|a| a.virtual_at > cutoff);
    }
    let burst_cutoff = clock.virtual_now - chrono::Duration::seconds(60);
    let sustained_cutoff = clock.virtual_now - chrono::Duration::seconds(600);
    let burst_extra = clock
        .admissions
        .iter()
        .filter(|a| a.stamp > sample && a.virtual_at > burst_cutoff)
        .count() as i64;
    let sustained_extra = clock
        .admissions
        .iter()
        .filter(|a| a.stamp > sample && a.virtual_at > sustained_cutoff)
        .count() as i64;
    LiveClockSnapshot {
        key,
        virtual_now: clock.virtual_now,
        burst_extra,
        sustained_extra,
        newest_tracked: clock.admissions.iter().map(|a| a.stamp).max(),
    }
}

/// Record one live admission that has COMMITTED, so the
/// next live append charges it even if the wall clock has
/// since stepped behind its stamp.
fn record_live_admission(key: &str, stamp: DateTime<Utc>, virtual_at: DateTime<Utc>) {
    let mut clocks = LIVE_ADMISSION_CLOCKS.lock().unwrap();
    if let Some(clock) = clocks.get_mut(key) {
        clock
            .admissions
            .push(TrackedAdmission { stamp, virtual_at });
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
    /// Enforces the frozen default [`BusCaps`]. An event carrying
    /// its own timestamp keeps it as its SOURCE time — the
    /// historical-append shape this convenience form has always
    /// had — and is charged to that time's window, but its source
    /// time never becomes a future admission stamp: the admission
    /// clock is bounded by the wall clock sampled inside the
    /// append transaction (9605 turn-5 F1), so one future-dated
    /// event can never freeze later live delivery. A
    /// timestamp-less event's clock is the production live
    /// clock: the wall time sampled inside its append
    /// transaction (9605 turn-4 F2, turn-8 F2). Live traffic
    /// with an independent admission clock belongs on
    /// [`Bus::append_with_caps`].
    pub fn append(&self, new: &NewEvent) -> Result<Event> {
        let event_time = new
            .created_at
            .as_deref()
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|t| t.with_timezone(&Utc));
        let clock = match event_time {
            Some(t) => AdmissionClock::Historical(t),
            None => AdmissionClock::Live(None),
        };
        self.append_inner(new, &BusCaps::default(), clock)
    }

    /// [`Bus::append`] under explicit caps with the production
    /// admission clock (9605 turn-7 F2, turn-8 F2): the wall
    /// clock is sampled INSIDE the append transaction, under
    /// the write lock SQLite serializes with. The windows run
    /// on that sample under the SAME single monotonic rule as
    /// the injected clock (64a6 turn-2 F4): a genuinely
    /// committed live admission ahead of the sample — the
    /// shape a genuine delivery takes after a backward
    /// wall-clock step of any size — is counted from the
    /// partition's monotonic admission clock, so its burst
    /// slot is never re-spent; a stored future stamp that no
    /// live append in this process committed advances nothing,
    /// stalls nothing, and frees nothing early.
    /// Production callers use
    /// this form; the injectable sample lives on
    /// [`Bus::append_with_caps`].
    pub fn append_with_caps_now(&self, new: &NewEvent, caps: &BusCaps) -> Result<Event> {
        self.append_inner(new, caps, AdmissionClock::Live(None))
    }

    /// [`Bus::append`] under explicit caps and an injected clock
    /// (E4): `now` stands in for the in-transaction wall
    /// reading — it timestamps the event when it carries none,
    /// anchors the rate windows, and is STORED as the row's
    /// `admitted_at` (9605 turn-3 F3), so tests inject time
    /// instead of sleeping. An injected sample may still have
    /// been taken before this append's transaction (or a wall
    /// clock may step back between serialized transactions),
    /// so genuinely committed live admissions are tracked on
    /// the partition's monotonic admission clock inside the
    /// transaction (64a6 turn-2 F4): a tracked admission ahead
    /// of `now` — a reversed sample, or a backward step of any
    /// size — still spends its capacity until it ages off that
    /// timeline, and the new stamp is never earlier than the
    /// newest tracked stamp, so admission stamps are monotonic
    /// in commit order. Stored future stamps no live append in
    /// this process committed (historical and legacy rows,
    /// poisoned stamps) are never tracked and never adopted:
    /// they count only in their own windows when the sample
    /// reaches them, so one future-dated row can never stall
    /// delivery, shadow a tracked concurrent admission, push
    /// genuine admissions off the trailing edge, or free their
    /// capacity early. The stored windows run on `now` itself;
    /// tracked admissions ahead of it are added from the
    /// monotonic clock's snapshot.
    /// The rate check runs INSIDE the append transaction, after
    /// idempotency resolves (a duplicate re-append returns the
    /// original even at capacity — a crash retry is not new traffic
    /// and consumes no budget) and counts stored admission times,
    /// live and archived together: more than `caps.burst` events in
    /// the last 60 seconds, or more than `caps.rate_per_min`
    /// sustained over the last 10 minutes, refuses with
    /// [`StoreError::BusRateLimited`] and writes nothing. Counting
    /// ADMISSION time (pre-v9 rows, which recorded none, count by
    /// `created_at`) is what charges a delayed delivery to the
    /// window it is delivered in: the event keeps its source
    /// `created_at` and dedupe identity, but a recovered target
    /// draining hours of backlog cannot spend hours of budget in
    /// one minute. Ledger/knowledge writes never pass through here,
    /// so a refusal can only ever stop new bus traffic.
    pub fn append_with_caps(
        &self,
        new: &NewEvent,
        caps: &BusCaps,
        now: DateTime<Utc>,
    ) -> Result<Event> {
        self.append_inner(new, caps, AdmissionClock::Live(Some(now)))
    }

    fn append_inner(&self, new: &NewEvent, caps: &BusCaps, clock: AdmissionClock) -> Result<Event> {
        if new.body.len() > caps.max_body_bytes {
            return Err(StoreError::EventBodyTooLarge {
                bytes: new.body.len(),
                max: caps.max_body_bytes,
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
        // The effective admission time is settled inside the
        // transaction below, so an event carrying no timestamp is
        // stamped there, not from the caller's pre-transaction
        // sample (9605 turn-4 F2).
        let supplied_created_at = match &new.created_at {
            Some(s) => {
                let utc = DateTime::parse_from_rfc3339(s)
                    .map_err(|_| StoreError::InvalidTimestamp(s.clone()))?
                    .with_timezone(&Utc);
                if !(0..=9999).contains(&utc.year()) {
                    return Err(StoreError::InvalidTimestamp(s.clone()));
                }
                Some(utc.to_rfc3339())
            }
            None => None,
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
        // Settle the effective admission time INSIDE this immediate
        // transaction (9605 turn-4 F2), after idempotency resolved
        // (a duplicate never reaches the clock). The wall clock is
        // sampled HERE, with the write transaction held: it bounds
        // a historical append's admission (a future SOURCE time
        // stays the row's created_at but can never become a future
        // admission stamp) and supplies the production live clock.
        //
        // The live rule is a single monotonic clock per partition
        // (64a6 turn-2 F4, superseding the five-second settle
        // horizon): genuinely committed live admissions are
        // tracked on a virtual timeline that never moves backward
        // (see `LiveAdmissionClock`). A tracked admission ahead of
        // this append's sample — the shape of a reversed sample
        // or a backward wall step of ANY size — still spends its
        // capacity until it ages off that timeline, and the new
        // stamp is no earlier than the newest tracked stamp, so
        // stamps stay monotonic in commit order. A stored future
        // stamp that was never committed through this process's
        // live path is NOT tracked: timestamp proximity cannot
        // tell it apart from a just-committed admission, so no
        // horizon may count it — it defers, counting only in its
        // own window when the sample reaches it, and it never
        // advances this append's clock, stalls a healthy retry,
        // or frees genuine capacity early.
        let wall_now = Utc::now();
        // Tracked genuinely-committed live admissions ahead of
        // this append's sample (64a6 turn-2 F4), and the
        // recording handle for THIS admission once it commits.
        let mut tracked_burst_extra: i64 = 0;
        let mut tracked_sustained_extra: i64 = 0;
        let mut live_track: Option<(String, DateTime<Utc>)> = None;
        let (effective_now, window_anchor) = match clock {
            AdmissionClock::Historical(source) => {
                let t = source.min(wall_now);
                (t, t)
            }
            AdmissionClock::Live(sample) => {
                // ONE monotonic live-clock rule for the
                // production sample (taken here, in-transaction)
                // and an injected sample alike: advance the
                // partition's virtual admission timeline, count
                // TRACKED genuine admissions ahead of the sample
                // on that timeline, and stamp no earlier than
                // the newest tracked admission. No stored future
                // stamp — however near — is ever adopted here.
                let base = sample.unwrap_or(wall_now);
                let key = live_admission_key(&tx, self.p.dir());
                let snap = advance_live_admission_clock(key, base, sample.is_some());
                tracked_burst_extra = snap.burst_extra;
                tracked_sustained_extra = snap.sustained_extra;
                let effective = base.max(snap.newest_tracked.unwrap_or(base));
                live_track = Some((snap.key, snap.virtual_now));
                (effective, base)
            }
        };
        let created_at = supplied_created_at.unwrap_or_else(|| effective_now.to_rfc3339());
        // E4 rate check, inside this same immediate transaction (the
        // counts cannot race a concurrent append): stored timestamps
        // are all normalized UTC RFC 3339, so window bounds compare as
        // text. Live and archive count together — sweeping must never
        // hand back ingest budget. The counted instant is the row's
        // ADMISSION time (9605 turn-3 F3): `admitted_at` as stamped
        // in its own append transaction, falling back to `created_at`
        // only for pre-v9 rows that never recorded one. The stored
        // windows run (anchor - window, anchor] on the sample
        // itself: a stored stamp ahead of the anchor is simply not
        // in them yet. Genuinely committed live admissions ahead
        // of the anchor are counted separately from the monotonic
        // clock's snapshot (below), never by raising the stored
        // window's end — that is what keeps a future stamp from
        // pushing genuine admissions off the trailing edge or
        // freeing their capacity early.
        {
            let in_window = |since: DateTime<Utc>| -> Result<i64> {
                Ok(tx.query_row(
                    &format!(
                        "SELECT (SELECT COUNT(*) FROM bus_events \
                                 WHERE COALESCE(admitted_at, created_at) > ?1 \
                                   AND COALESCE(admitted_at, created_at) <= ?2 \
                                   AND {NOT_A_NOTICE_SQL}) \
                              + (SELECT COUNT(*) FROM bus_events_archive \
                                 WHERE COALESCE(admitted_at, created_at) > ?1 \
                                   AND COALESCE(admitted_at, created_at) <= ?2 \
                                   AND {NOT_A_NOTICE_SQL})",
                        NOT_A_NOTICE_SQL = retention::NOT_A_NOTICE_SQL
                    ),
                    params![since.to_rfc3339(), window_anchor.to_rfc3339()],
                    |r| r.get(0),
                )?)
            };
            // Stored rows count in the sample's own windows
            // (a future stored stamp is excluded by the
            // `<= anchor` end and defers to its own window);
            // genuinely committed live admissions ahead of the
            // sample — visible only through the monotonic
            // clock — are added on top, so no clock step of
            // any size or direction re-spends their capacity.
            let in_last_minute =
                in_window(window_anchor - chrono::Duration::seconds(60))? + tracked_burst_extra;
            let in_last_ten_minutes = in_window(window_anchor - chrono::Duration::seconds(600))?
                + tracked_sustained_extra;
            let sustained_max = caps.rate_per_min.saturating_mul(10);
            if in_last_minute >= caps.burst as i64 || in_last_ten_minutes >= sustained_max as i64 {
                return Err(StoreError::BusRateLimited {
                    rate_per_min: caps.rate_per_min,
                    burst: caps.burst,
                    in_last_minute,
                    in_last_ten_minutes,
                });
            }
        }
        tx.execute(
            "INSERT INTO bus_events (event_id, source_event_id, class, agent_id, \
             recipient_agent_id, item_id, reply_to, body, created_at, admitted_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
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
                effective_now.to_rfc3339(),
            ],
        )?;
        // M2 publish-link: a NEW blocker (not a threaded reply — a
        // reply echoes the blocker class but opens nothing) joins
        // its item's `item_blockers` row in THIS transaction, so the
        // D2 accept gate and the event land or refuse together: a
        // link failure (e.g. a nonexistent item) rolls the append
        // back rather than stranding an unlinked blocker event.
        if new.class == EventClass::Blocker && reply_to.is_none() {
            if let Some(item_id) = new.item_id {
                tx.execute(
                    "INSERT INTO item_blockers (item_id, event_id, resolved) \
                     VALUES (?1, ?2, 0)",
                    params![item_id, event_id],
                )?;
            }
        }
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
        // Only a committed live admission is tracked: a
        // refused or rolled-back append spends nothing.
        if let Some((key, virtual_at)) = &live_track {
            record_live_admission(key, effective_now, *virtual_at);
        }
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
        after_in(&conn, after_seq, limit)
    }

    /// The highest `seq` ever assigned in this source (live or
    /// archived), 0 when the log is empty. Monotonic across archival.
    pub fn head_seq(&self) -> Result<i64> {
        let conn = self.p.conn();
        head_in(&conn)
    }

    pub fn count(&self) -> Result<usize> {
        let conn = self.p.conn();
        Ok(conn.query_row("SELECT COUNT(*) FROM bus_events", [], |r| {
            r.get::<_, i64>(0)
        })? as usize)
    }

    /// The live window's floor (E4): the highest `seq` that has moved
    /// to the archive, 0 when nothing has. A cursor position AT the
    /// floor is the last replayable one (its next event is live in
    /// the ordinary prefix case); any position below it precedes an
    /// archived event and must resync ([`Bus::page_after`]). Keyed off
    /// the archive maximum, not the live minimum, so an aged row
    /// archived from inside the count window (a hole in live seq)
    /// also forces a resync — never a silent skip.
    pub fn window_floor_seq(&self) -> Result<i64> {
        let conn = self.p.conn();
        floor_in(&conn)
    }

    /// Whether `seq` in this source lives in the archive (it can
    /// never be delivered again; the live copy is gone).
    pub fn is_archived_seq(&self, seq: i64) -> Result<bool> {
        let conn = self.p.conn();
        let n: i64 = conn.query_row(
            "SELECT COUNT(*) FROM bus_events_archive WHERE seq = ?1",
            params![seq],
            |r| r.get(0),
        )?;
        Ok(n > 0)
    }

    /// This partition's canonical source name (§2): the authoritative
    /// local name under its manifest origin — the spelling
    /// [`SourcedEvent::source`] and [`Cursor`] positions use. Fails
    /// closed exactly like a tagged append when the source is
    /// ambiguous or untied: a cursor keyed by a guessed name would
    /// silently lose its position.
    pub fn canonical_source(&self) -> Result<BrainName> {
        let own = self.p.source_name()?;
        let manifest = self.p.manifest()?;
        Ok(own.canonical(&manifest.origin)?)
    }

    /// This partition file's source incarnation id (the identity
    /// cursor positions bind to; see [`Cursor`]).
    pub fn source_incarnation(&self) -> Result<String> {
        self.p.bus_source_id()
    }

    /// Continuity proof for a legacy-unproven position (b149
    /// turn-6 F1 / 675e turn-5): this log — live or archive —
    /// durably presented the event AT `pos` to one of `agents`.
    /// Presented rows are written contiguously by the ack that
    /// earned the position, so a receipt at the exact seq proves
    /// the v1 checkpoint was earned against THIS log: a
    /// recreated source's fresh database holds no such row. No
    /// agents (or no receipt) proves nothing.
    fn legacy_continuity_proven(&self, pos: i64, agents: &[String]) -> Result<bool> {
        Ok(self.legacy_continuity_agent(pos, agents)?.is_some())
    }

    /// The first of `agents` whose receipt proves legacy
    /// continuity at `pos`, if any — the agent a kept position
    /// is stamped with in [`Cursor`]'s `legacy_proof` (turn-7
    /// F4), so settlement can re-check it under a token's own
    /// receipt keys.
    fn legacy_continuity_agent(&self, pos: i64, agents: &[String]) -> Result<Option<String>> {
        if pos < 1 || agents.is_empty() {
            return Ok(None);
        }
        let conn = self.p.conn();
        for agent in agents {
            if presented_at_seq_in(&conn, pos, std::slice::from_ref(agent))? {
                return Ok(Some(agent.clone()));
            }
        }
        Ok(None)
    }

    /// The position of `cursor` that may be SPENT against this
    /// source, with its canonical name: a position bound to a
    /// different incarnation (this name was deleted and recreated
    /// over a fresh log) spends as zero, so the new log delivers
    /// from its first event; a legacy-unproven decoded position
    /// (no binding — a v1 blob names no log) spends as zero too,
    /// against EVERY incarnation, until an ack re-earns it; a
    /// bound match and an in-memory asserted position spend as
    /// recorded, but never past the head: a position ahead of it
    /// (the log lost its tail) spends as the head, so replay resumes
    /// with the first event the surviving log appends. Pure read — the caller's checkpoint bytes are
    /// never rewritten here.
    /// The spendable position with the receipt keys a legacy
    /// position may prove continuity under: a proven position
    /// spends as recorded (an unchanged source is a no-op for a
    /// v1 checkpoint); an unproven one still spends as zero.
    fn effective_position_for(
        &self,
        cursor: &Cursor,
        agents: &[String],
    ) -> Result<(BrainName, i64)> {
        let source = self.canonical_source()?;
        let recorded = cursor.position(&source);
        let head = self.head_seq()?;
        let pos = if cursor.legacy.contains(&source) {
            if self.legacy_continuity_proven(recorded, agents)? {
                recorded
            } else {
                0
            }
        } else {
            match cursor.incarnation(&source) {
                Some(bound) if bound != self.source_incarnation()? => 0,
                _ => recorded,
            }
        };
        Ok((source, pos.min(head)))
    }

    /// The position of `cursor` that may be SPENT against this
    /// source's LIVE incarnation (see `effective_position_for`):
    /// a position bound to a retired incarnation, or a legacy
    /// position this log's receipts do not prove for `agents`,
    /// spends as zero. The daemon's resume gate compares a
    /// supplied cursor and the session checkpoint through THIS
    /// (turn-7 F1) — raw seqs from different incarnations are
    /// never comparable.
    pub fn effective_position(&self, cursor: &Cursor, agents: &[String]) -> Result<i64> {
        Ok(self.effective_position_for(cursor, agents)?.1)
    }

    /// `cursor` made spendable against THIS source for settlement:
    /// a stale-incarnation position is dropped and the source is
    /// (re)bound to the current incarnation; a legacy-unproven
    /// position is dropped the same way — the ack must re-earn
    /// this log from zero, contiguously, and the settled cursor
    /// comes back bound; an in-memory asserted unbound position
    /// keeps its seq and gains the binding. Every other source
    /// rides verbatim. The daemon reconciles a stored checkpoint
    /// through each source an ack touches before validating it —
    /// the rule itself lives here, next to the ack boundary,
    /// never in the daemon. This form has no receipt keys, so a
    /// legacy position is always unproven here; settlement paths
    /// that hold the session's evidence use
    /// [`Bus::reconciled_cursor_for`].
    pub fn reconciled_cursor(&self, cursor: &Cursor) -> Result<Cursor> {
        self.reconciled_cursor_for(cursor, &[])
    }

    /// [`Bus::reconciled_cursor`] with the session's receipt
    /// keys: a legacy position whose continuity this log's
    /// durable `presented` receipts prove KEEPS its seq and
    /// gains the current binding (the surviving-source v1
    /// upgrade); an unproven one is dropped exactly as before.
    pub fn reconciled_cursor_for(&self, cursor: &Cursor, agents: &[String]) -> Result<Cursor> {
        let source = self.canonical_source()?;
        let current = self.source_incarnation()?;
        let mut next = cursor.clone();
        if next.legacy.remove(&source) {
            let recorded = next.position(&source);
            // A kept position is stamped with the proving agent
            // (turn-7 F4): validation carries it into the token
            // as a predecessor settlement re-checks under the
            // token's OWN receipt keys.
            match self.legacy_continuity_agent(recorded, agents)? {
                Some(agent) => {
                    next.legacy_proof.insert(source.clone(), agent);
                }
                None => {
                    next.pos.remove(&source);
                    next.legacy_proof.remove(&source);
                }
            }
            next.inc.insert(source, current);
            return Ok(next);
        }
        match next.inc.get(&source) {
            Some(bound) if *bound == current => {}
            Some(_) => {
                next.pos.remove(&source);
                next.legacy_proof.remove(&source);
                next.inc.insert(source.clone(), current);
            }
            None => {
                next.inc.insert(source.clone(), current);
            }
        }
        // A position past the head replays from the head.
        let head = self.head_seq()?;
        if let Some(pos) = next.pos.get_mut(&source) {
            *pos = (*pos).min(head);
        }
        Ok(next)
    }

    /// [`Bus::get`] wrapped with this partition's canonical source.
    pub fn sourced(&self, event_id: &str) -> Result<Option<SourcedEvent>> {
        let source = self.canonical_source()?;
        let incarnation = Some(self.source_incarnation()?);
        Ok(self.get(event_id)?.map(|event| SourcedEvent {
            source,
            event,
            incarnation,
        }))
    }

    /// The next delivery page for `cursor` from this source: events
    /// after its position here, in per-source total order. Paging is
    /// NOT presentation — the cursor is read, never moved, so a crash
    /// before the ack redelivers exactly this page.
    ///
    /// E4: a position before the live window
    /// ([`Bus::window_floor_seq`]) refuses whole with
    /// [`StoreError::ResyncRequired`] naming the source, the cursor's
    /// seq, the floor, and the head — replaying from there would
    /// silently skip the archived events in between. A position AT
    /// the floor replays normally (its next event is the first one
    /// the archive does not hold past it).
    pub fn page_after(&self, cursor: &Cursor, limit: usize) -> Result<Vec<SourcedEvent>> {
        self.page_after_filtered(cursor, limit, None, &[], &mut None)
    }

    /// [`Bus::page_after`] with the session's receipt keys: a
    /// legacy v1 position this log's receipts prove spends as
    /// recorded, so an unchanged source neither redelivers its
    /// acked prefix nor resyncs over its own archive.
    pub fn page_after_for(
        &self,
        cursor: &Cursor,
        limit: usize,
        agents: &[String],
    ) -> Result<Vec<SourcedEvent>> {
        self.page_after_filtered(cursor, limit, None, agents, &mut None)
    }

    /// [`Bus::page_after`] for a subscriber that only ever
    /// receives events `eligible` accepts (its subscription +
    /// addressing predicate, applied by the caller to live pages
    /// too): the pre-window resync fires only when an ARCHIVED
    /// event in `(pos, floor]` is itself eligible — an archived
    /// event this subscriber could never have been delivered
    /// skips nothing for it, so the live page after `pos` is
    /// returned instead of a resync that would block every
    /// other source's delivery. The floor check, the archived
    /// scan, and the page read share ONE snapshot, exactly like
    /// `page_after`. Cursor position semantics stay here; the
    /// caller supplies only its delivery predicate.
    pub fn page_after_matching(
        &self,
        cursor: &Cursor,
        limit: usize,
        eligible: &dyn Fn(&SourcedEvent) -> bool,
    ) -> Result<Vec<SourcedEvent>> {
        self.page_after_filtered(cursor, limit, Some(eligible), &[], &mut None)
    }

    /// [`Bus::page_after_matching`] with the session's receipt
    /// keys (see [`Bus::page_after_for`]), reusing what an earlier
    /// call proved: archived events in `clear` are not read again, and
    /// a page records how far nothing archived is eligible. The caller
    /// keeps `clear` only while this log lifetime lasts and
    /// `eligible` accepts no archived event it rejected before.
    pub fn page_after_matching_for(
        &self,
        cursor: &Cursor,
        limit: usize,
        eligible: &dyn Fn(&SourcedEvent) -> bool,
        agents: &[String],
        clear: &mut Option<ClearArchive>,
    ) -> Result<Vec<SourcedEvent>> {
        self.page_after_filtered(cursor, limit, Some(eligible), agents, clear)
    }

    fn page_after_filtered(
        &self,
        cursor: &Cursor,
        limit: usize,
        eligible: Option<&dyn Fn(&SourcedEvent) -> bool>,
        agents: &[String],
        clear: &mut Option<ClearArchive>,
    ) -> Result<Vec<SourcedEvent>> {
        // The spendable position (675e): one bound to a dead
        // incarnation spends as zero here too, so the archived
        // scan below questions THIS log's window from the same
        // origin the live page replays from.
        let (source, pos) = self.effective_position_for(cursor, agents)?;
        // Captured BEFORE the snapshot transaction opens:
        // `source_incarnation` takes its own connection, which
        // would deadlock against the held tx on a 1-conn pool.
        let incarnation = Some(self.source_incarnation()?);
        // Floor, head, archived scan, and page from ONE SQLite
        // snapshot: an archive sweep committing between the floor
        // check and the page read would otherwise hand back a
        // page past an archived predecessor instead of the
        // promised resync.
        let mut conn = self.p.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Deferred)?;
        // 2f7b turn-2 F5: a recorded position this log cannot
        // spend (bound to a retired incarnation, or a legacy
        // v1 position its receipts do not prove for `agents`)
        // is a source-history discontinuity: EVERY replay path
        // — direct store calls included — surfaces an explicit
        // Resync instead of a successful page from zero that
        // looks like an ordinary replay. The usable recovery
        // position is `reconciled_cursor_for` of the same
        // cursor. In-memory asserted positions
        // (`Cursor::from_positions`) spend as recorded, so
        // chunked paging and resync points never trip this.
        let recorded = cursor.position(&source);
        if recorded > pos {
            return Err(StoreError::ResyncRequired {
                source_brain: source.to_string(),
                your_seq: recorded,
                floor_seq: pos,
                head_seq: head_in(&tx)?,
            });
        }
        let floor_seq = floor_in(&tx)?;
        if pos < floor_seq {
            let blocked = match eligible {
                None => true,
                Some(pred) => {
                    let known = clear.filter(|c| c.after <= pos && pos <= c.through);
                    let from = known.map_or(pos, |c| c.through);
                    let blocked = archived_any_eligible(
                        &tx,
                        &source,
                        incarnation.as_deref(),
                        from,
                        floor_seq,
                        pred,
                    )?;
                    if !blocked {
                        // Never past a live row: a later sweep may
                        // archive it.
                        let live: Option<i64> = tx.query_row(
                            "SELECT MIN(seq) FROM bus_events WHERE seq > ?1",
                            params![pos],
                            |r| r.get(0),
                        )?;
                        let through = live.map_or(floor_seq, |seq| floor_seq.min(seq - 1));
                        *clear = Some(ClearArchive {
                            after: known.map_or(pos, |c| c.after),
                            through: through.max(from),
                        });
                    }
                    blocked
                }
            };
            if blocked {
                return Err(StoreError::ResyncRequired {
                    source_brain: source.to_string(),
                    your_seq: pos,
                    floor_seq,
                    head_seq: head_in(&tx)?,
                });
            }
        }
        // `pos` never exceeds the head here: a recorded position past
        // it was refused above.
        if pos == head_in(&tx)? {
            return Ok(Vec::new());
        }
        Ok(after_in(&tx, pos, limit)?
            .into_iter()
            .map(|event| SourcedEvent {
                source: source.clone(),
                event,
                incarnation: incarnation.clone(),
            })
            .collect())
    }

    /// The slots strictly between `after_seq` and `upto_seq` that an
    /// ack of an event at `upto_seq` may CROSS without acking them
    /// ([`SkipSlots`]): every event, archived or live, that `eligible`
    /// rejects (this subscriber was never owed it). An event
    /// `eligible` accepts is never returned - it stays an ack gap -
    /// ARCHIVED ones included (item 69 F3): replay can never deliver
    /// an archived slot, but crossing it silently would lose an event
    /// the subscriber was owed, so the caller's predicate must itself
    /// stop owing archived events once a resync notice has covered
    /// them (archived rows carry `archived_at`). ONE snapshot, like
    /// [`Bus::page_after_matching`]; tags ride along so the predicate
    /// sees exactly what a delivery filter sees.
    pub fn skippable_between(
        &self,
        after_seq: i64,
        upto_seq: i64,
        eligible: &dyn Fn(&SourcedEvent) -> bool,
    ) -> Result<BTreeSet<i64>> {
        let mut out = BTreeSet::new();
        if upto_seq <= after_seq.saturating_add(1) {
            return Ok(out); // nothing strictly between
        }
        let source = self.canonical_source()?;
        let incarnation = Some(self.source_incarnation()?);
        let mut conn = self.p.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Deferred)?;
        let mut archived_events = Vec::new();
        {
            let mut stmt = tx.prepare(&format!(
                "SELECT {EVENT_COLS}, archived_at FROM bus_events_archive \
                 WHERE seq > ?1 AND seq < ?2 ORDER BY seq"
            ))?;
            let mut rows = stmt.query(params![after_seq, upto_seq])?;
            while let Some(row) = rows.next()? {
                let archived_at = Some(row.get::<_, String>(10)?);
                archived_events.push(row_to_event(row, archived_at)?);
            }
        }
        attach_tags(&tx, &mut archived_events)?;
        for ev in archived_events {
            let seq = ev.seq;
            let sourced = SourcedEvent {
                source: source.clone(),
                event: ev,
                incarnation: incarnation.clone(),
            };
            if !eligible(&sourced) {
                out.insert(seq);
            }
        }
        let mut live_events = Vec::new();
        {
            let mut stmt = tx.prepare(&format!(
                "SELECT {EVENT_COLS} FROM bus_events WHERE seq > ?1 AND seq < ?2 ORDER BY seq"
            ))?;
            let mut rows = stmt.query(params![after_seq, upto_seq])?;
            while let Some(row) = rows.next()? {
                live_events.push(row_to_event(row, None)?);
            }
        }
        attach_tags(&tx, &mut live_events)?;
        for ev in live_events {
            let seq = ev.seq;
            let sourced = SourcedEvent {
                source: source.clone(),
                event: ev,
                incarnation: incarnation.clone(),
            };
            if !eligible(&sourced) {
                out.insert(seq);
            }
        }
        Ok(out)
    }

    /// The archive gap behind a pre-window refusal, for the one
    /// recovery path (item 63, de0a F2): when `cursor`'s spendable
    /// position here precedes ELIGIBLE archived events, report the
    /// source, its live incarnation, the oldest LIVE position replay
    /// can resume from (`floor_seq`: the position AT the floor
    /// replays normally), the exact eligible-archived count, and up
    /// to `id_cap` of their ids in seq order (archived events keep
    /// their identity, so each id still resolves). `None` when
    /// nothing eligible was archived past the position - the same
    /// predicate semantics as [`Bus::page_after_matching`]. Read-only:
    /// no ack is minted and no checkpoint moves.
    pub fn archive_gap_for(
        &self,
        cursor: &Cursor,
        agents: &[String],
        eligible: &dyn Fn(&SourcedEvent) -> bool,
        id_cap: usize,
    ) -> Result<Option<ArchiveGap>> {
        let (source, pos) = self.effective_position_for(cursor, agents)?;
        let incarnation = self.source_incarnation()?;
        let mut conn = self.p.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Deferred)?;
        let floor_seq = floor_in(&tx)?;
        if pos >= floor_seq {
            return Ok(None);
        }
        let mut archived_events = Vec::new();
        {
            let mut stmt = tx.prepare(&format!(
                "SELECT {EVENT_COLS}, archived_at FROM bus_events_archive \
                 WHERE seq > ?1 AND seq <= ?2 ORDER BY seq ASC"
            ))?;
            let mut rows = stmt.query(params![pos, floor_seq])?;
            while let Some(row) = rows.next()? {
                let archived_at = Some(row.get::<_, String>(10)?);
                archived_events.push(row_to_event(row, archived_at)?);
            }
        }
        attach_tags(&tx, &mut archived_events)?;
        let mut eligible_seqs = Vec::new();
        let mut followable_ids = Vec::new();
        for ev in archived_events {
            let sourced = SourcedEvent {
                source: source.clone(),
                event: ev,
                incarnation: Some(incarnation.clone()),
            };
            if eligible(&sourced) {
                eligible_seqs.push(sourced.event.seq);
                if followable_ids.len() < id_cap {
                    followable_ids.push(sourced.event.event_id);
                }
            }
        }
        if eligible_seqs.is_empty() {
            return Ok(None);
        }
        // Resume just below the oldest LIVE row under the floor: an
        // age-based sweep can archive a late, high-seq event while
        // lower seqs stay live, and replay from the floor would skip
        // them (item 69 F1). Any live row counts, eligible or not -
        // an ineligible one only costs a re-read.
        let oldest_live: Option<i64> = tx.query_row(
            "SELECT MIN(seq) FROM bus_events WHERE seq > ?1 AND seq < ?2",
            params![pos, floor_seq],
            |r| r.get(0),
        )?;
        let resume_seq = oldest_live.map_or(floor_seq, |live| live - 1);
        Ok(Some(ArchiveGap {
            source,
            incarnation,
            from_seq: pos,
            floor_seq,
            resume_seq,
            eligible_archived: eligible_seqs.len() as u64,
            eligible_seqs,
            followable_ids,
        }))
    }

    /// The presented-ack for THIS source: resolve `event_ids` in this
    /// partition (live or archive — a miss is unknown/foreign and
    /// refuses), validate the batch at the ack boundary
    /// ([`Cursor::validate_ack`]: this session's sent evidence plus
    /// contiguous advance — an event merely stored here was never
    /// necessarily received by this session), and only then write
    /// the `presented` `bus_acks` rows, all in one transaction: a
    /// gapped, unsent or unknown ack writes nothing and the
    /// returned-cursor question never arises. The caller persists
    /// `next.encode()` LAST (the daemon via `ack_cursor`); a crash
    /// between the row write and that persist simply redelivers, and
    /// the re-ack is idempotent.
    ///
    /// Multi-source acks: resolve every source's events, reconcile
    /// the checkpoint through EVERY touched source
    /// ([`Bus::reconciled_cursor`] — a persisted cursor must be
    /// incarnation-bound, or it restores legacy-unproven), validate
    /// the WHOLE batch once with
    /// [`Cursor::validate_ack_reconciled`], run
    /// [`Bus::verify_presented`] for EVERY source (so a slot that no
    /// longer resolves is decided before any source writes), then
    /// settle each source with [`Bus::record_presented`] from that
    /// token and persist `validated.next_cursor()`.
    ///
    /// The settled agent is derived from the evidence binding
    /// (`sent.agent_id()`), never supplied here: B's evidence can
    /// only ever write B's presented rows.
    pub fn ack_presented(
        &self,
        cursor: &Cursor,
        event_ids: &[&str],
        sent: &SentIds,
    ) -> Result<Cursor> {
        // An empty ack names no events: a no-op for positions
        // (turn-7 F5), returned BEFORE reconciliation — a
        // checkpoint bound to a retired incarnation comes back
        // byte-for-byte, never with its position erased.
        if event_ids.is_empty() {
            return Ok(cursor.clone());
        }
        self.p.check_writable()?;
        let source = self.canonical_source()?;
        // Settle against THIS incarnation: a checkpoint bound to a
        // retired log restarts from zero here, and the returned
        // cursor carries the current binding forward. The
        // evidence binding's own receipt keys may prove a legacy
        // position against this surviving log (turn-6 F1).
        let cursor = self.reconciled_cursor_for(cursor, &sent.committed_agent_ids())?;
        let incarnation = self.source_incarnation()?;
        let mut conn = self.p.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (mut resolved, _) = resolve_in(&tx, &source, event_ids)?;
        // Resolution happened against THIS log: stamp it, so
        // sent evidence captured from a retired incarnation
        // conflicts at the ack boundary instead of this helper
        // silently binding old evidence to the receiving
        // partition (2f7b turn-2 F3).
        for ev in &mut resolved {
            ev.incarnation = Some(incarnation.clone());
        }
        let validated = cursor.validate_ack(&resolved, sent)?;
        let ids = verify_token_in(&tx, &source, &validated, &incarnation)?;
        write_ack_rows(&tx, validated.agent_id(), &ids, AckState::Presented)?;
        tx.commit()?;
        Ok(validated.next_cursor().clone())
    }

    /// Read-only settlement pre-flight for THIS source: the
    /// partition is writable, every slot the token carries here
    /// still resolves to a stored event at the validated seq,
    /// and every already-committed slot holds a durable
    /// presented row for the bound agent. Multi-source callers
    /// verify ALL sources before settling ANY, so a refusal —
    /// a poisoned partition included — is decided before any
    /// source writes.
    pub fn verify_presented(&self, validated: &ValidatedAck) -> Result<()> {
        // Turn-8 F3: writability is part of the preflight, not
        // a surprise at settlement — a partition already known
        // unwritable (poisoned) refuses HERE, before a
        // multi-source caller settles any other source.
        self.p.check_writable()?;
        let source = self.canonical_source()?;
        let incarnation = self.source_incarnation()?;
        let conn = self.p.conn();
        verify_token_in(&conn, &source, validated, &incarnation)?;
        Ok(())
    }

    /// Settle THIS source's slice of a validated batch (the
    /// multi-source settle step documented on
    /// [`Bus::ack_presented`]): only the slots the token carries for
    /// this source can settle — there is no raw-id-list form, and
    /// the agent written is the token's bound agent. Slots are
    /// re-resolved in the same transaction: an id that vanished, or
    /// stored at a different seq than validated, refuses with
    /// nothing written. Settling twice is the crash-retry and stays
    /// idempotent.
    pub fn record_presented(&self, validated: &ValidatedAck) -> Result<()> {
        self.p.check_writable()?;
        let source = self.canonical_source()?;
        let incarnation = self.source_incarnation()?;
        let mut conn = self.p.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let ids = verify_token_in(&tx, &source, validated, &incarnation)?;
        // Journal the attempt in the SAME transaction as the
        // receipts (2f7b turn-2 F4): which rows this attempt
        // introduces is durable BEFORE any checkpoint publish
        // is attempted, so a failed publish whose retraction
        // also fails — or a daemon exit between the commits —
        // is recoverable after restart. `INSERT OR IGNORE`: a
        // crash-retry of the same attempt keeps the original
        // preserve flags.
        if !ids.is_empty() {
            ensure_pending_table(&tx)?;
            let attempt = validated.attempt_id();
            let next_blob = validated.next_cursor().encode();
            let now = Utc::now().to_rfc3339();
            for id in &ids {
                let existed: Option<i64> = tx
                    .query_row(
                        "SELECT 1 FROM bus_acks WHERE event_id = ?1 AND agent_id = ?2 \
                         AND state = 'presented' LIMIT 1",
                        params![id, validated.agent_id()],
                        |r| r.get(0),
                    )
                    .optional()?;
                tx.execute(
                    "INSERT OR IGNORE INTO bus_pending_presented \
                     (attempt_id, event_id, agent_id, session_id, preserve, next_cursor, at) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![
                        attempt,
                        id,
                        validated.agent_id(),
                        validated.session_id(),
                        existed.is_some() as i64,
                        next_blob,
                        now,
                    ],
                )?;
            }
        }
        write_ack_rows(&tx, validated.agent_id(), &ids, AckState::Presented)?;
        tx.commit()?;
        Ok(())
    }

    /// Confirm a settled attempt published its checkpoint
    /// (2f7b turn-2 F4): drop its journal rows in THIS source,
    /// receipts stand. Called by the settling caller after
    /// the durable checkpoint write; a confirm that fails or
    /// never runs is healed by recovery, which sees the
    /// checkpoint at/past the journaled next cursor.
    pub fn confirm_presented(&self, validated: &ValidatedAck) -> Result<()> {
        self.p.check_writable()?;
        let mut conn = self.p.conn();
        if !pending_table_exists(&conn)? {
            return Ok(());
        }
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "DELETE FROM bus_pending_presented WHERE attempt_id = ?1",
            params![validated.attempt_id()],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Every incomplete settlement attempt journaled in THIS
    /// source (2f7b turn-2 F4), oldest first. Read-only; an
    /// absent journal table is an empty list.
    pub fn pending_presented(&self) -> Result<Vec<PendingPresented>> {
        let conn = self.p.conn();
        if !pending_table_exists(&conn)? {
            return Ok(Vec::new());
        }
        let mut stmt = conn.prepare(
            "SELECT attempt_id, session_id, agent_id, next_cursor, event_id \
             FROM bus_pending_presented ORDER BY at ASC, attempt_id ASC, event_id ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Vec<u8>>(3)?,
                r.get::<_, String>(4)?,
            ))
        })?;
        let mut out: Vec<PendingPresented> = Vec::new();
        for row in rows {
            let (attempt_id, session_id, agent_id, blob, event_id) = row?;
            match out.last_mut().filter(|p| p.attempt_id == attempt_id) {
                Some(p) => p.event_ids.push(event_id),
                None => out.push(PendingPresented {
                    attempt_id,
                    session_id,
                    agent_id,
                    next_cursor: Cursor::decode(&blob)?,
                    event_ids: vec![event_id],
                }),
            }
        }
        Ok(out)
    }

    /// Finish one journaled attempt (2f7b turn-2 F4 recovery):
    /// `published = true` keeps its receipts and drops the
    /// journal; `false` retracts exactly the rows the attempt
    /// introduced (its journaled preserve flags) and drops
    /// the journal — atomically, so a recovery that itself
    /// crashes simply runs again.
    pub fn settle_pending_presented(&self, attempt_id: &str, published: bool) -> Result<()> {
        self.p.check_writable()?;
        let mut conn = self.p.conn();
        if !pending_table_exists(&conn)? {
            return Ok(());
        }
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !published {
            tx.execute(
                "DELETE FROM bus_acks WHERE state = 'presented' AND (event_id, agent_id) IN \
                 (SELECT event_id, agent_id FROM bus_pending_presented \
                  WHERE attempt_id = ?1 AND preserve = 0)",
                params![attempt_id],
            )?;
        }
        tx.execute(
            "DELETE FROM bus_pending_presented WHERE attempt_id = ?1",
            params![attempt_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// The token's slot ids for THIS source that ALREADY hold a
    /// durable `presented` row for the token's agent — the
    /// pre-settlement snapshot a caller preserving receipts
    /// across a failed commit boundary passes back to
    /// [`Bus::retract_presented`] (2f7b t1 F1). Read-only.
    pub fn presented_slot_ids(&self, validated: &ValidatedAck) -> Result<Vec<String>> {
        let source = self.canonical_source()?;
        let conn = self.p.conn();
        let mut out = Vec::new();
        for (_, id) in validated.slots_for(&source) {
            let row: Option<i64> = conn
                .query_row(
                    "SELECT 1 FROM bus_acks WHERE event_id = ?1 AND agent_id = ?2 \
                     AND state = 'presented' LIMIT 1",
                    params![id, validated.agent_id()],
                    |r| r.get(0),
                )
                .optional()?;
            if row.is_some() {
                out.push(id.clone());
            }
        }
        Ok(out)
    }

    /// Retract `presented` rows this token's settlement
    /// introduced in THIS source (2f7b t1 F1): every slot id
    /// except `preserve` (rows that predated the failed
    /// attempt, from [`Bus::presented_slot_ids`]) loses its
    /// presented row for the token's agent. Presented receipts
    /// exist only with a durably written checkpoint — a caller
    /// whose commit boundary fails after settling retracts
    /// here so the refusal leaves no durable presentation
    /// behind. Incarnation-bound like settlement: a token
    /// bound to another log retracts nothing here.
    pub fn retract_presented(&self, validated: &ValidatedAck, preserve: &[String]) -> Result<()> {
        self.p.check_writable()?;
        let source = self.canonical_source()?;
        if let Some(bound) = validated.source_incarnations.get(&source) {
            if *bound != self.source_incarnation()? {
                return Err(StoreError::AckRefused(format!(
                    "validated ack for {source} is bound to another incarnation"
                )));
            }
        }
        let mut conn = self.p.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for (_, id) in validated.slots_for(&source) {
            if preserve.iter().any(|p| p == id) {
                continue;
            }
            tx.execute(
                "DELETE FROM bus_acks WHERE event_id = ?1 AND agent_id = ?2 \
                 AND state = 'presented'",
                params![id, validated.agent_id()],
            )?;
        }
        // The journal clears in the same transaction (2f7b
        // turn-2 F4): a successful retraction leaves no
        // pending recovery work; a FAILED one (this whole
        // transaction rolls back) leaves receipts and journal
        // together for post-restart recovery.
        if pending_table_exists(&tx)? {
            tx.execute(
                "DELETE FROM bus_pending_presented WHERE attempt_id = ?1",
                params![validated.attempt_id()],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Rebuild cross-page identity evidence after a restart: seed
    /// `sent` with the `(source, seq, event_id)` slots this source
    /// durably presented to the bound agent at/below the restored
    /// checkpoint (live or archive). A later page carrying one of
    /// those ids at a different slot then refuses at delivery
    /// ([`merge_pages_for_delivery`]) or at the ack boundary,
    /// instead of redelivering it as if new.
    pub fn seed_sent_presented(&self, cursor: &Cursor, sent: &mut SentIds) -> Result<()> {
        let (source, pos) = self.effective_position_for(cursor, &sent.committed_agent_ids())?;
        if pos <= 0 {
            return Ok(());
        }
        // Seeded identity was earned against THIS log: stamp
        // its incarnation, so a committed-retry token seeded
        // here is bound exactly like a freshly delivered one.
        // Captured before `conn()` — it takes the same Mutex.
        let raw_incarnation = self.source_incarnation()?;
        let seed_key = (source.clone(), raw_incarnation.clone());
        let already = sent.seeded_upto.get(&seed_key).copied().unwrap_or(0);
        if already >= pos {
            return Ok(());
        }
        let incarnation = Some(raw_incarnation);
        let conn = self.p.conn();
        let mut slots: Vec<(BrainName, i64, String, Option<String>)> = Vec::new();
        // The session's own receipt keys (bound agent + its legacy
        // pre-registration key): identity earned before the session
        // registered still seeds.
        for agent in sent.committed_agent_ids() {
            for table in ["bus_events", "bus_events_archive"] {
                let mut stmt = conn.prepare(&format!(
                    "SELECT e.seq, e.event_id FROM {table} e \
                     JOIN bus_acks a ON a.event_id = e.event_id \
                     WHERE a.agent_id = ?1 AND a.state = 'presented' AND e.seq > ?2 AND e.seq <= ?3 \
                     ORDER BY e.seq ASC"
                ))?;
                let rows = stmt.query_map(params![agent, already, pos], |r| {
                    Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
                })?;
                for row in rows {
                    let (seq, id) = row?;
                    slots.push((source.clone(), seq, id, incarnation.clone()));
                }
            }
        }
        sent.insert_slots(&slots)?;
        sent.seeded_upto.insert(seed_key, pos);
        Ok(())
    }

    /// The read-ack: a SEPARATE `read` row (blocker/delegation read
    /// tracking). It takes no cursor and can never move one — the
    /// event keeps redelivering until a presented-ack settles it.
    /// This is the only public raw ack writer, and it can only ever
    /// write `read`: there is no public raw `presented` path.
    pub fn ack_read(&self, agent_id: &str, event_id: &str) -> Result<()> {
        // Write path: canonicalize strictly — a malformed id must
        // refuse, never persist an ack that can join to no event.
        let canon = canonical_event_id(event_id)?;
        self.p.check_writable()?;
        let mut conn = self.p.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if get_any(&tx, &canon)?.is_none() {
            return Err(StoreError::EventNotFound(canon));
        }
        write_ack_rows(&tx, agent_id, &[canon], AckState::Read)?;
        tx.commit()?;
        Ok(())
    }

    /// The ack states recorded for (event, agent), `presented` first.
    pub fn acks(&self, event_id: &str, agent_id: &str) -> Result<Vec<AckState>> {
        let conn = self.p.conn();
        let mut stmt = conn.prepare(
            "SELECT state FROM bus_acks WHERE event_id = ?1 AND agent_id = ?2 ORDER BY state",
        )?;
        let rows = stmt.query_map(params![lookup_id(event_id), agent_id], |r| {
            r.get::<_, String>(0)
        })?;
        let states: Vec<String> = rows.collect::<rusqlite::Result<_>>()?;
        states.iter().map(|s| AckState::parse(s)).collect()
    }

    /// Which of `event_ids` `agent_id` has a `read` row for: one query
    /// however many ids are asked about.
    pub fn read_among(&self, event_ids: &[&str], agent_id: &str) -> Result<BTreeSet<String>> {
        if event_ids.is_empty() {
            return Ok(BTreeSet::new());
        }
        let ids: Vec<String> = event_ids.iter().map(|id| lookup_id(id)).collect();
        let ids = serde_json::to_string(&ids).expect("a string list always serializes");
        let conn = self.p.conn();
        let mut stmt = conn.prepare(
            "SELECT event_id FROM bus_acks WHERE agent_id = ?1 AND state = ?2 \
             AND event_id IN (SELECT value FROM json_each(?3))",
        )?;
        let rows = stmt.query_map(params![agent_id, AckState::Read.as_str(), ids], |r| {
            r.get::<_, String>(0)
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The pin row for `event_id`, if a pin ever landed. A row whose
    /// decision was later forgotten by the ordinary verbs still
    /// returns here — it dangles LOUDLY at follow time (accepted v1
    /// limit), it never silently re-mints.
    pub fn get_pin(&self, event_id: &str) -> Result<Option<BusPin>> {
        let conn = self.p.conn();
        let row = conn
            .query_row(
                "SELECT event_id, decision_brain, decision_entity, pinned_by, at \
                 FROM bus_pins WHERE event_id = ?1",
                params![lookup_id(event_id)],
                |r| {
                    Ok(BusPin {
                        event_id: r.get(0)?,
                        decision_brain: r.get(1)?,
                        decision_entity: r.get(2)?,
                        pinned_by: r.get(3)?,
                        at: r.get(4)?,
                    })
                },
            )
            .optional()?;
        Ok(row)
    }

    /// Claim the pin for `event_id` with the caller's PRE-MINTED
    /// decision entity, or return the row that got there first —
    /// put-if-absent in one immediate transaction, so two racing
    /// pins can never mint two decisions: the loser's entity is
    /// discarded unpublished and the winner's row is the answer.
    /// Write path: the event id canonicalizes strictly.
    pub fn put_pin_if_absent(
        &self,
        event_id: &str,
        decision_brain: &str,
        decision_entity: &str,
        pinned_by: Option<&str>,
        at: &str,
    ) -> Result<BusPin> {
        let canon = canonical_event_id(event_id)?;
        self.p.check_writable()?;
        let mut conn = self.p.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT OR IGNORE INTO bus_pins \
             (event_id, decision_brain, decision_entity, pinned_by, at) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![canon, decision_brain, decision_entity, pinned_by, at],
        )?;
        let row = tx.query_row(
            "SELECT event_id, decision_brain, decision_entity, pinned_by, at \
             FROM bus_pins WHERE event_id = ?1",
            params![canon],
            |r| {
                Ok(BusPin {
                    event_id: r.get(0)?,
                    decision_brain: r.get(1)?,
                    decision_entity: r.get(2)?,
                    pinned_by: r.get(3)?,
                    at: r.get(4)?,
                })
            },
        )?;
        tx.commit()?;
        Ok(row)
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

    /// Whether an outbox row carries a durable delivery receipt
    /// (`published_event_id` stamped) under `source_event_id`
    /// (64a6 F3): a delivered completion is terminal even if a
    /// faulted cleanup left its write intent standing.
    pub fn has_published_receipt(&self, source_event_id: &str) -> Result<bool> {
        let conn = self.p.conn();
        Ok(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM bus_outbox \
             WHERE source_event_id = ?1 AND published_event_id IS NOT NULL)",
            params![source_event_id],
            |r| r.get(0),
        )?)
    }

    /// The read-only closeout probe (D3): the unpublished outbox
    /// backlog, the blocking events in THIS partition's own log
    /// (live + archive) that no agent has a `presented` ack for,
    /// and the head seq the deterministic closeout event id binds.
    /// Only blocker / owner_question / delegation events block —
    /// chat, completion, and presence traffic never does.
    pub fn closeout_probe(&self) -> Result<BusCloseout> {
        // Each helper takes the partition connection lock: finish
        // (and drop) one before calling the next, never nest them.
        let head_seq = self.head_seq()?;
        let (unpublished_outbox, _) = self.outbox_backlog()?;
        let unacked_blocking_events: i64 = {
            let conn = self.p.conn();
            conn.query_row(
                "SELECT COUNT(*) FROM (\
                     SELECT event_id, class FROM bus_events \
                     UNION ALL SELECT event_id, class FROM bus_events_archive\
                 ) e \
                 WHERE e.class IN ('blocker', 'owner_question', 'delegation') \
                 AND NOT EXISTS (SELECT 1 FROM bus_acks a \
                                 WHERE a.event_id = e.event_id AND a.state = 'presented')",
                [],
                |r| r.get(0),
            )?
        };
        Ok(BusCloseout {
            unacked_blocking_events: unacked_blocking_events as usize,
            unpublished_outbox,
            head_seq,
        })
    }

    /// The unpublished backlog, for the publisher's loud report:
    /// `(count, oldest created_at)`. Rows are never dropped for
    /// being unpublishable — this is how they stay counted.
    ///
    /// The count is in LOGICAL events still owed (9605 turn-3 F2):
    /// unpublished `bus_outbox` rows PLUS durable
    /// `pending_emissions` obligations whose outbox row has not
    /// landed yet (a qualified knowledge emission whose insert
    /// faulted). An obligation whose row exists under its
    /// deterministic `ULID(version_id)` is that row's count, never
    /// a second one. The D3 closeout probe reads this same count,
    /// so a bundle can never delete the only durable evidence of
    /// a completion it still owes.
    ///
    /// A surviving `pending_writes` intent counts too — but only
    /// when it is PROVEN to owe a bus event under the E3 closed
    /// emit list (9605 turn-4 F1, narrowed turn-5 F2). When the
    /// obligation INSERT itself faults, the tagged learn still
    /// succeeds and the intent is the only durable evidence heal
    /// recovers the completion from. But EVERY learn writes an
    /// intent before its appends, so a bare intent is equally an
    /// in-flight untagged learn or a never-published orphan heal
    /// will clear without emitting — neither is unpublished bus
    /// traffic, and counting them reports ordinary writes as a
    /// backlog and blocks closeout of an otherwise clear bundle
    /// until heal happens to run. Qualification is proven ONE
    /// way (stamp-only accounting, 64a6 F4): the durable
    /// `bus_qualified` stamp `finish_publish` writes on the
    /// intent before attempting the obligation (it survives
    /// later supersession). Current+tagged in the derived
    /// indexes is NOT proof: those facts commit alongside a
    /// kept intent even when the qualification write itself
    /// faulted, so accepting them counts a fresh stamp failure
    /// until supersession silently drops it. An intent without
    /// the stamp
    /// owes nothing this probe may count; if its version DID
    /// publish to the records table without reaching
    /// `finish_publish` (a crash in that window), heal — at open,
    /// or via `reconcile_pending_writes` under the bundle writer
    /// lock closeout holds BEFORE this probe (9605 turn-7 F1) —
    /// is what reconciles it against the authoritative records,
    /// stamping or clearing it there. Each version counts once
    /// across intent, obligation, and outbox row, aged by its
    /// earliest durable stamp.
    pub fn outbox_backlog(&self) -> Result<(usize, Option<String>)> {
        let conn = self.p.conn();
        let (count, mut oldest): (i64, Option<String>) = conn.query_row(
            "SELECT COUNT(*), MIN(created_at) FROM bus_outbox \
             WHERE published_event_id IS NULL",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let mut count = count as usize;
        // Owed versions and their earliest durable stamp.
        // `pending_emissions` rows exist only for versions that
        // qualified, so they count unconditionally.
        let mut owed: Vec<(String, String)> = Vec::new();
        {
            let mut stmt =
                conn.prepare("SELECT version_id, at FROM pending_emissions ORDER BY at")?;
            let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
            for row in rows {
                let (version_id, at): (String, String) = row?;
                match owed.iter_mut().find(|(v, _)| *v == version_id) {
                    Some((_, cur)) if at < *cur => *cur = at,
                    Some(_) => {}
                    None => owed.push((version_id, at)),
                }
            }
        }
        // Write intents count only with proof of qualification
        // (see the doc above): the version's durable stamp, or
        // the version still current and tagged in the derived
        // publication indexes.
        {
            let mut stmt = conn.prepare(
                "SELECT version_id, entity_id, at, bus_qualified \
                 FROM pending_writes ORDER BY at",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                ))
            })?;
            let mut intents: Vec<(String, String, String, i64)> = Vec::new();
            for row in rows {
                intents.push(row?);
            }
            drop(stmt);
            for (version_id, _entity_id, at, stamped) in intents {
                // Stamp-only accounting (64a6 F4): the durable
                // `bus_qualified` stamp is the ONE proof this
                // count accepts. The former current+tagged
                // fallback also accepted a fresh v10 intent whose
                // qualification UPDATE was the write that faulted
                // (shadow + topic commit alongside the kept
                // intent), counting it until supersession dropped
                // it with neither stamp nor delivery changed.
                // Legacy unstamped intents are reconciled against
                // the authoritative records by heal /
                // `reconcile_pending_writes` — which stamps or
                // clears them — before any closeout reads this
                // count, and closeout's separate
                // `unresolved_published_intents` check refuses a
                // persistent stamp failure on its own authority.
                let qualified = stamped != 0;
                if !qualified {
                    continue;
                }
                match owed.iter_mut().find(|(v, _)| *v == version_id) {
                    Some((_, cur)) if at < *cur => *cur = at,
                    Some(_) => {}
                    None => owed.push((version_id, at)),
                }
            }
        }
        for (version_id, at) in owed {
            let unlanded: bool = conn.query_row(
                "SELECT NOT EXISTS(SELECT 1 FROM bus_outbox WHERE source_event_id = ?1)",
                params![source_event_id_for_version(&version_id)],
                |r| r.get(0),
            )?;
            if unlanded {
                count += 1;
                if oldest.as_deref().is_none_or(|cur| at.as_str() < cur) {
                    oldest = Some(at);
                }
            }
        }
        Ok((count, oldest))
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

    // ── N1 tests (plan §5/§9/§10 TDD list) ─────────────────────────
    fn n1_source() -> BrainName {
        BrainName::parse("alice/host1/space").unwrap()
    }
    fn n1_ev(seq: i64, id: &str) -> SourcedEvent {
        SourcedEvent {
            source: n1_source(),
            event: Event {
                seq,
                event_id: id.to_string(),
                source_event_id: None,
                class: EventClass::Chat,
                agent_id: None,
                recipient_agent_id: None,
                item_id: None,
                reply_to: None,
                body: "x".into(),
                tags: vec![],
                created_at: "2026-12-12T00:00:00Z".into(),
                archived_at: None,
            },
            incarnation: Some("inc1".into()),
        }
    }
    fn n1_spec(name: &str, filters: &[&str], durability: Durability) -> SubscriptionSpec {
        SubscriptionSpec::new(
            filters.iter().map(|s| s.to_string()).collect(),
            DeliveryMode::Group(name.into()),
            durability,
        )
        .unwrap()
    }
    fn n1_registry() -> GroupRegistry {
        let mut r = GroupRegistry::new();
        let spec = n1_spec("g", &["space"], Durability::Durable);
        r.join("alice", &spec, 1000, &Cursor::new()).unwrap();
        r.join("bob", &spec, 1000, &Cursor::new()).unwrap();
        r
    }

    #[test]
    fn n1_two_member_assignment_race_exactly_one_assignee() {
        let mut r = n1_registry();
        let ev = n1_ev(1, E1);
        let a = r.claim_assignment("g", &ev, "alice", 0, 100).unwrap();
        let b = r.claim_assignment("g", &ev, "bob", 0, 100).unwrap();
        assert!(
            a.is_some() && b.is_none(),
            "exactly one assignee: {a:?} {b:?}"
        );
        assert_eq!(a.unwrap().assignee, "alice");
        // Delivery/assignment alone never acks (frozen invariant 1).
        assert_eq!(r.checkpoint("g").unwrap().position(&n1_source()), 0);
    }

    #[test]
    fn n1_stale_generation_ack_refuses_loudly() {
        let mut r = n1_registry();
        let ev = n1_ev(1, E1);
        let a = r
            .claim_assignment("g", &ev, "alice", 0, 100)
            .unwrap()
            .unwrap();
        let mut stale = a.identity.clone();
        stale.generation = Some(999);
        let err = r.settle_ack("g", &ev, &stale, "alice", 0).unwrap_err();
        assert!(matches!(err, StoreError::StaleGeneration { .. }), "{err}");
        assert_eq!(r.checkpoint("g").unwrap().position(&n1_source()), 0);
        // Current generation settles; second ack is idempotent replay.
        let s = r.settle_ack("g", &ev, &a.identity, "bob", 0).unwrap();
        assert!(!s.idempotent_replay);
        assert_eq!(s.acked_by, "bob"); // acker is evidence, target is the group
        assert_eq!(s.checkpoint.position(&n1_source()), 1);
        let s2 = r.settle_ack("g", &ev, &a.identity, "alice", 0).unwrap();
        assert!(s2.idempotent_replay);
    }

    #[test]
    fn n1_settle_never_skips_group_owed_seq_without_proven_skip() {
        let mut r = n1_registry();
        let (e1, e2) = (n1_ev(1, E1), n1_ev(2, E2));
        // Claim e2 directly (e1 was never assigned to this group in
        // this scenario's claim order — expiry-free direct claim is
        // blocked by the one-outstanding rule, so claim e1 first,
        // let it expire, then claim e2 while e1 stays unsettled).
        let a1 = r
            .claim_assignment("g", &e1, "alice", 0, 10)
            .unwrap()
            .unwrap();
        assert_eq!(a1.identity.generation, Some(1));
        assert_eq!(r.expire(10).len(), 1);
        let a2 = r
            .claim_assignment("g", &e2, "bob", 10, 100)
            .unwrap()
            .unwrap();
        // No proven skip: e1 is group-owed and unsettled — refuse.
        let err = r
            .settle_ack("g", &e2, &a2.identity, "alice", 10)
            .unwrap_err();
        assert!(matches!(err, StoreError::AckGap { .. }), "{err}");
        assert_eq!(r.checkpoint("g").unwrap().position(&n1_source()), 0);
        assert!(r.outstanding("g").is_some(), "refusal settles nothing");
        // A skip set naming the owed slot under a WRONG source does
        // not cross it either.
        let mut wrong = SkipSlots::new();
        wrong.insert(
            BrainName::parse("other").unwrap(),
            [1].into_iter().collect(),
        );
        let err = r
            .settle_ack_skipping("g", &e2, &a2.identity, "alice", 10, &wrong)
            .unwrap_err();
        assert!(matches!(err, StoreError::AckGap { .. }), "{err}");
        // Caller-proven skip (slot proven not group-owed) crosses.
        let mut skip = SkipSlots::new();
        skip.insert(n1_source(), [1].into_iter().collect());
        let s = r
            .settle_ack_skipping("g", &e2, &a2.identity, "alice", 10, &skip)
            .unwrap();
        assert!(!s.idempotent_replay);
        assert_eq!(s.checkpoint.position(&n1_source()), 2);
        // The earned position is bound to the delivery incarnation.
        assert_eq!(s.checkpoint.incarnation(&n1_source()), Some("inc1"));
    }

    #[test]
    fn n1_settle_refuses_replacement_incarnation_at_same_seq() {
        let mut r = n1_registry();
        let e1 = n1_ev(1, E1);
        let a = r
            .claim_assignment("g", &e1, "alice", 0, 100)
            .unwrap()
            .unwrap();
        r.settle_ack("g", &e1, &a.identity, "alice", 0).unwrap();
        // Same seq in a replacement log is a new delivery, not settled.
        let mut e1b = n1_ev(1, E1);
        e1b.incarnation = Some("inc2".into());
        assert!(!r.is_settled("g", &e1b));
        let a2 = r
            .claim_assignment("g", &e1b, "alice", 0, 100)
            .unwrap()
            .expect("replacement event is claimable");
        let err = r
            .settle_ack("g", &e1b, &a2.identity, "alice", 0)
            .unwrap_err();
        assert!(matches!(err, StoreError::AckRefused(_)), "{err}");
        assert_eq!(r.checkpoint("g").unwrap().position(&n1_source()), 1);
    }

    #[test]
    fn cursor_lowered_to_never_raises_absent_sources() {
        let src = n1_source();
        let mut floor_pos = BTreeMap::new();
        floor_pos.insert(src.clone(), 50);
        let floor = Cursor::from_positions(floor_pos).unwrap();
        // Absent from base (position 0): stays absent, never raised.
        let lowered = Cursor::new().lowered_to(&floor);
        assert_eq!(lowered.position(&src), 0);
        assert!(lowered.positions().is_empty());
        // Present in base: lowers to the floor, bindings ride along.
        let mut base_pos = BTreeMap::new();
        base_pos.insert(src.clone(), 100);
        let base = Cursor::from_positions(base_pos)
            .unwrap()
            .with_recovery_position(&src, 100, "inc1");
        let lowered = base.lowered_to(&floor);
        assert_eq!(lowered.position(&src), 50);
        assert_eq!(lowered.incarnation(&src), Some("inc1"));
    }

    #[test]
    fn n1_unbound_legacy_checkpoint_settles_nothing() {
        let mut r = n1_registry();
        // A restored legacy checkpoint: position without incarnation
        // binding spends as zero.
        let mut pos = BTreeMap::new();
        pos.insert(n1_source(), 5);
        let legacy = Cursor::from_positions(pos).unwrap();
        let mut snap = r.snapshot("g").unwrap();
        snap.checkpoint = legacy;
        let mut r2 = GroupRegistry::new();
        r2.restore(snap);
        let ev = n1_ev(3, E3);
        assert!(!r2.is_settled("g", &ev));
        // Claim still works (the position is re-earned by ack).
        r2.join(
            "alice",
            &n1_spec("g", &["space"], Durability::Durable),
            1000,
            &Cursor::new(),
        )
        .unwrap();
        assert!(r2
            .claim_assignment("g", &ev, "alice", 0, 100)
            .unwrap()
            .is_some());
    }

    #[test]
    fn n1_retire_unbound_legacy_checkpoint_reearns_from_zero() {
        let mut r = n1_registry();
        let mut pos = BTreeMap::new();
        pos.insert(n1_source(), 5);
        let mut snap = r.snapshot("g").unwrap();
        snap.checkpoint = Cursor::from_positions(pos).unwrap();
        let mut r2 = GroupRegistry::new();
        r2.restore(snap);
        let spec = n1_spec("g", &["space"], Durability::Durable);
        r2.join("alice", &spec, 1000, &Cursor::new()).unwrap();
        // Settling the just-claimed e1 must re-earn from zero, not
        // bind the old unbound position 5 to the new incarnation.
        let e1 = n1_ev(1, E1);
        assert!(r2.retire_mismatched_source("g", &n1_source(), "inc1"));
        assert_eq!(r2.checkpoint("g").unwrap().position(&n1_source()), 0);
        let a = r2
            .claim_assignment("g", &e1, "alice", 0, 100)
            .unwrap()
            .unwrap();
        let s = r2.settle_ack("g", &e1, &a.identity, "alice", 0).unwrap();
        assert_eq!(s.checkpoint.position(&n1_source()), 1);
        assert_eq!(s.checkpoint.incarnation(&n1_source()), Some("inc1"));
    }

    #[test]
    fn n1_peek_deliverable_queued_behind_outstanding_stays_visible() {
        let mut r = n1_registry();
        let (e1, e2) = (n1_ev(1, E1), n1_ev(2, E2));
        assert!(r.peek_deliverable("g", &e1, "alice", 0));
        assert!(r.peek_deliverable("g", &e2, "alice", 0));
        let _a = r
            .claim_assignment("g", &e1, "alice", 0, 100)
            .unwrap()
            .unwrap();
        // After the claim, queued e2 remains visible to the first
        // live member (digest counts do not drop N -> 1).
        assert!(r.peek_deliverable("g", &e1, "alice", 0));
        assert!(r.peek_deliverable("g", &e2, "alice", 0));
        assert!(!r.peek_deliverable("g", &e2, "bob", 0));
    }

    #[test]
    fn n1_peek_deliverable_is_assignment_gated_and_read_only() {
        let mut r = n1_registry();
        let ev = n1_ev(1, E1);
        // Unassigned: deterministic first live member only.
        assert!(r.peek_deliverable("g", &ev, "alice", 0));
        assert!(!r.peek_deliverable("g", &ev, "bob", 0));
        // Peek created no assignment and consumed no generation.
        assert!(r.outstanding("g").is_none());
        let a = r
            .claim_assignment("g", &ev, "alice", 0, 100)
            .unwrap()
            .unwrap();
        assert_eq!(a.identity.generation, Some(1));
        assert!(r.peek_deliverable("g", &ev, "alice", 0));
        assert!(!r.peek_deliverable("g", &ev, "bob", 0));
        // Settled: nobody sees it any more.
        r.settle_ack("g", &ev, &a.identity, "alice", 0).unwrap();
        assert!(!r.peek_deliverable("g", &ev, "alice", 0));
        assert!(!r.peek_deliverable("g", &ev, "bob", 0));
        // Lease expiry frees the peek slot exactly like claim: the
        // first live member peeks deliverable again after expiry.
        let ev2 = n1_ev(2, E2);
        let a2 = r
            .claim_assignment("g", &ev2, "alice", 0, 10)
            .unwrap()
            .unwrap();
        assert_eq!(a2.assignee, "alice");
        // Holder disconnects, leaving bob first live: while her
        // lease lives bob peeks false; at expiry he peeks true.
        // (Without the lease check, bob would peek true at 9.)
        assert!(!r.disconnect("g", "alice"), "durable group survives");
        assert!(!r.peek_deliverable("g", &ev2, "bob", 9));
        assert!(
            r.peek_deliverable("g", &ev2, "bob", 10),
            "expired lease frees slot"
        );
    }

    #[test]
    fn n1_delivery_identity_serde_round_trips() {
        let ev = n1_ev(3, E3);
        let id =
            DeliveryIdentity::for_event(SettlementTarget::Group { name: "g".into() }, &ev, Some(7))
                .unwrap();
        // Pin the FULL persisted key layout (this JSON is the
        // durable `last_settled_json` row format): field names,
        // nesting and the Group variant tag must not drift.
        let pinned = r#"{"target":{"Group":{"name":"g"}},"source":"alice/host1/space","incarnation":"inc1","event_id":"E3","seq":3,"generation":7}"#;
        // E3 is the test's event-id constant; substitute its value.
        let pinned = pinned.replace("\"E3\"", &format!("\"{E3}\""));
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(json, pinned, "pinned key layout");
        let back: DeliveryIdentity = serde_json::from_str(&pinned).unwrap();
        assert_eq!(back, id);
        // Partial/old rows decode deterministically: a row written
        // without `generation` (pre-generation checkpoints) decodes
        // with generation None, never a fabricated generation.
        let partial = pinned.replace(r#","generation":7"#, "");
        let old: DeliveryIdentity = serde_json::from_str(&partial).unwrap();
        assert_eq!(old.generation, None);
        assert_eq!(old.event_id, id.event_id);
        assert_eq!(old.seq, 3);
    }

    #[test]
    fn n1_last_settled_survives_snapshot_restore_and_replays() {
        let mut r = n1_registry();
        let ev = n1_ev(1, E1);
        let a = r
            .claim_assignment("g", &ev, "alice", 0, 100)
            .unwrap()
            .unwrap();
        r.settle_ack("g", &ev, &a.identity, "alice", 0).unwrap();
        let snap = r.snapshot("g").unwrap();
        assert_eq!(snap.last_settled.as_ref(), Some(&a.identity));
        // Restart: snapshot/restore, members re-join, replay resolves
        // via the persisted shortcut (idempotent, no regression).
        let mut r2 = GroupRegistry::new();
        r2.restore(snap);
        assert_eq!(r2.last_settled("g").as_ref(), Some(&a.identity));
        let spec = n1_spec("g", &["space"], Durability::Durable);
        r2.join("alice", &spec, 1000, &Cursor::new()).unwrap();
        r2.join("bob", &spec, 1000, &Cursor::new()).unwrap();
        let replay = r2.settle_ack("g", &ev, &a.identity, "bob", 0).unwrap();
        assert!(replay.idempotent_replay);
        assert_eq!(replay.checkpoint.position(&n1_source()), 1);
        // Stale generation still refuses after restore: a fresh
        // event acked under a wrong generation settles nothing.
        let ev2 = n1_ev(2, E2);
        let a2 = r2
            .claim_assignment("g", &ev2, "alice", 0, 100)
            .unwrap()
            .unwrap();
        let mut wrong = a2.identity.clone();
        wrong.generation = Some(999);
        assert!(matches!(
            r2.settle_ack("g", &ev2, &wrong, "alice", 0).unwrap_err(),
            StoreError::StaleGeneration { .. }
        ));
    }

    #[test]
    fn n1_mixed_filter_and_durability_group_join_refuses() {
        let mut r = n1_registry();
        let mixed = n1_spec("g", &["other"], Durability::Durable);
        assert!(matches!(
            r.join("carol", &mixed, 1000, &Cursor::new()).unwrap_err(),
            StoreError::GroupScopeConflict { .. }
        ));
        let eph = n1_spec("g", &["space"], Durability::Ephemeral);
        assert!(matches!(
            r.join("carol", &eph, 1000, &Cursor::new()).unwrap_err(),
            StoreError::GroupScopeConflict { .. }
        ));
    }

    #[test]
    fn n1_broadcast_group_overlap_settles_independently_both_orders() {
        for group_first in [true, false] {
            let mut r = n1_registry();
            let ev = n1_ev(1, E1);
            let mut broadcast_cursor = Cursor::new();
            let b_id = DeliveryIdentity::for_event(
                SettlementTarget::Broadcast {
                    owner: "alice".into(),
                },
                &ev,
                None,
            )
            .unwrap();
            let a = r
                .claim_assignment("g", &ev, "alice", 0, 100)
                .unwrap()
                .unwrap();
            assert_ne!(b_id, a.identity);
            // Legacy ack over both live targets is ambiguous (A9).
            assert!(matches!(
                resolve_ack_target(&[b_id.clone(), a.identity.clone()], None).unwrap_err(),
                StoreError::AmbiguousAck(_)
            ));
            if group_first {
                r.settle_ack("g", &ev, &a.identity, "alice", 0).unwrap();
                assert_eq!(broadcast_cursor.position(&n1_source()), 0);
                broadcast_cursor = broadcast_cursor.advance(std::slice::from_ref(&ev)).unwrap();
            } else {
                broadcast_cursor = broadcast_cursor.advance(std::slice::from_ref(&ev)).unwrap();
                assert_eq!(r.checkpoint("g").unwrap().position(&n1_source()), 0);
                r.settle_ack("g", &ev, &a.identity, "alice", 0).unwrap();
            }
            assert_eq!(broadcast_cursor.position(&n1_source()), 1);
            assert_eq!(r.checkpoint("g").unwrap().position(&n1_source()), 1);
        }
    }

    #[test]
    fn n1_reassignment_and_stalled_first_member_blocks_next() {
        let mut r = n1_registry();
        let (e1, e2) = (n1_ev(1, E1), n1_ev(2, E2));
        let a1 = r
            .claim_assignment("g", &e1, "alice", 0, 10)
            .unwrap()
            .unwrap();
        // Consecutive event cannot assign while the first stalls (A10).
        assert!(r
            .claim_assignment("g", &e2, "alice", 0, 10)
            .unwrap()
            .is_none());
        assert!(r
            .claim_assignment("g", &e2, "bob", 0, 10)
            .unwrap()
            .is_none());
        // Lease expiry frees assignment, not settlement.
        assert_eq!(r.expire(10).len(), 1);
        assert_eq!(r.checkpoint("g").unwrap().position(&n1_source()), 0);
        // Reassignment passes to the other member, new generation.
        assert!(r
            .claim_assignment("g", &e1, "alice", 10, 100)
            .unwrap()
            .is_none());
        let a2 = r
            .claim_assignment("g", &e1, "bob", 10, 100)
            .unwrap()
            .unwrap();
        assert_eq!(a2.assignee, "bob");
        assert!(a2.identity.generation > a1.identity.generation);
        r.settle_ack("g", &e1, &a2.identity, "bob", 10).unwrap();
        // The member that lapsed does not get the next event back.
        assert!(r
            .claim_assignment("g", &e2, "alice", 10, 100)
            .unwrap()
            .is_none());
        assert!(r
            .claim_assignment("g", &e2, "bob", 10, 100)
            .unwrap()
            .is_some());
    }

    #[test]
    fn n1_lapsed_and_released_assignments_rotate_over_live_members() {
        let mut r = n1_registry();
        let spec = n1_spec("g", &["space"], Durability::Durable);
        r.join("carol", &spec, 1000, &Cursor::new()).unwrap();
        let ev = n1_ev(1, E1);
        let claim = |r: &mut GroupRegistry, who: &str, now: i64| {
            r.claim_assignment("g", &ev, who, now, now + 10)
                .unwrap()
                .map(|a| a.identity.generation.unwrap())
        };
        assert_eq!(claim(&mut r, "alice", 0), Some(1));
        // The claim itself frees the expired lease and passes over
        // its holder; exactly one member is the pick.
        assert!(r.peek_deliverable("g", &ev, "bob", 10));
        assert!(!r.peek_deliverable("g", &ev, "alice", 10));
        assert!(!r.peek_deliverable("g", &ev, "carol", 10));
        assert_eq!(claim(&mut r, "alice", 10), None);
        assert_eq!(claim(&mut r, "carol", 10), None);
        assert_eq!(claim(&mut r, "bob", 10), Some(2));
        assert_eq!(claim(&mut r, "carol", 20), Some(3));
        // A release passes the event on the same way, wrapping round.
        r.release("g", "carol", 3).unwrap();
        assert_eq!(claim(&mut r, "bob", 20), None);
        assert_eq!(claim(&mut r, "alice", 20), Some(4));
        // The only live member keeps being offered its own lapse.
        r.disconnect("g", "bob");
        r.disconnect("g", "carol");
        assert_eq!(claim(&mut r, "alice", 30), Some(5));
    }

    #[test]
    fn n1_crash_between_receipt_and_checkpoint_recovers() {
        let mut r = n1_registry();
        let ev = n1_ev(1, E1);
        let a = r
            .claim_assignment("g", &ev, "alice", 0, 100)
            .unwrap()
            .unwrap();
        let settled = r.settle_ack("g", &ev, &a.identity, "alice", 0).unwrap();
        // Receipt recorded, checkpoint publish crashed before landing:
        // durable checkpoint still at 0, journal carries the next one.
        let pending = PendingGroupSettlement {
            identity: a.identity.clone(),
            acked_by: "alice".into(),
            next_checkpoint: settled.checkpoint.clone(),
            receipt_recorded: true,
            checkpoint_published: false,
        };
        match recover_group_settlement(&pending, &Cursor::new()) {
            GroupRecovery::RepublishCheckpoint(c) => {
                assert_eq!(c.position(&n1_source()), 1)
            }
            other => panic!("expected republish, got {other:?}"),
        }
        // Once published, recovery is a no-op (never double-advances).
        assert_eq!(
            recover_group_settlement(&pending, &settled.checkpoint),
            GroupRecovery::AlreadySettled
        );
    }

    #[test]
    fn n1_ephemeral_dissolves_and_recreates_at_live_tail() {
        let mut pos = BTreeMap::new();
        pos.insert(n1_source(), 5);
        let tail = Cursor::from_positions(pos).unwrap();
        let spec = n1_spec("e", &["space"], Durability::Ephemeral);
        let mut r = GroupRegistry::new();
        let j = r.join("alice", &spec, 1000, &tail).unwrap();
        assert!(j.created && j.starts_at_live_tail);
        assert_eq!(j.checkpoint.position(&n1_source()), 5);
        assert!(r.disconnect("e", "alice"), "final disconnect dissolves");
        assert!(r.checkpoint("e").is_none());
        let mut pos9 = BTreeMap::new();
        pos9.insert(n1_source(), 9);
        let tail9 = Cursor::from_positions(pos9).unwrap();
        let j2 = r.join("bob", &spec, 1000, &tail9).unwrap();
        assert!(j2.created && j2.starts_at_live_tail);
        assert_eq!(j2.checkpoint.position(&n1_source()), 9);
    }

    #[test]
    fn n1_legacy_ack_compat_and_generation_exclusion() {
        let ev = n1_ev(1, E1);
        let b = DeliveryIdentity::for_event(
            SettlementTarget::Broadcast {
                owner: "sess1".into(),
            },
            &ev,
            None,
        )
        .unwrap();
        // Ordinary single-target session: legacy ack still valid.
        assert_eq!(resolve_ack_target(&[b], None).unwrap().event_id, E1);
        // Generation-sensitive delivery: legacy inference refused (A12).
        let mut r = n1_registry();
        let a = r
            .claim_assignment("g", &ev, "alice", 0, 100)
            .unwrap()
            .unwrap();
        let err = resolve_ack_target(std::slice::from_ref(&a.identity), None).unwrap_err();
        assert!(err.to_string().contains("target-aware"), "{err}");
        // Target-aware resolution finds it by its group target.
        let got = resolve_ack_target(
            std::slice::from_ref(&a.identity),
            Some(&SettlementTarget::Group { name: "g".into() }),
        )
        .unwrap();
        assert_eq!(got.generation, a.identity.generation);
    }

    #[test]
    fn n1_retention_reuses_frozen_window_and_overrun_is_loud() {
        let caps = BusCaps::default();
        assert_eq!((caps.live_days, caps.live_max_events), (90, 100_000));
        let r = n1_registry();
        let cp = r.checkpoint("g").unwrap();
        assert!(durable_checkpoint_holds(&cp, &n1_source(), 1));
        let over = retention_overrun(
            &SettlementTarget::Group { name: "g".into() },
            &cp,
            &n1_source(),
            200_000,
            &caps,
        );
        assert_eq!(over.unwrap().needed_seq, 1);
        assert!(retention_overrun(
            &SettlementTarget::Group { name: "g".into() },
            &cp,
            &n1_source(),
            10,
            &caps,
        )
        .is_none());
    }

    // The sweep applies those helpers: an owed, unpassed event stays
    // past the age half; the count half forces it out with one notice
    // per checkpoint position, which spends no publisher budget.
    #[test]
    fn n1_sweep_holds_unpassed_events_and_notifies_an_overrun_once() {
        let (_d, p) = partition();
        let now = Utc::now();
        let generous = BusCaps::default();
        for i in 1..=3u128 {
            let body = if i == 2 { "unowed" } else { "owed" };
            let mut ev = NewEvent::new(e4_id(i), EventClass::Chat, body);
            if i == 2 {
                ev.recipient_agent_id = Some("someone-else".into());
            }
            p.bus().append_with_caps(&ev, &generous, now).unwrap();
        }
        let holds = [RetentionHold {
            target: SettlementTarget::Broadcast {
                owner: "agent-a".into(),
            },
            cursor: Cursor::new(),
            agents: Vec::new(),
            owes: Box::new(|ev: &SourcedEvent| {
                !is_retention_notice(&ev.event) && ev.event.recipient_agent_id.is_none()
            }),
        }];
        let later = now + chrono::Duration::days(91);
        let report = p
            .bus()
            .archive_sweep_held(later, &generous, &holds)
            .unwrap();
        assert_eq!((report.moved, report.overruns.len()), (1, 0));
        assert!(p
            .bus()
            .get(&e4_id(1))
            .unwrap()
            .unwrap()
            .archived_at
            .is_none());
        assert!(p
            .bus()
            .get(&e4_id(2))
            .unwrap()
            .unwrap()
            .archived_at
            .is_some());

        let tight = BusCaps {
            live_max_events: 1,
            ..generous
        };
        let report = p.bus().archive_sweep_held(later, &tight, &holds).unwrap();
        assert_eq!(report.moved, 1);
        assert_eq!(report.overruns.len(), 1);
        assert_eq!(report.overruns[0].needed_seq, 1);
        let notice = p.bus().after(3, 10).unwrap().remove(0);
        assert!(is_retention_notice(&notice));
        assert_eq!(notice.class, EventClass::Blocker);
        assert_eq!(notice.recipient_agent_id.as_deref(), Some("agent-a"));
        assert!(notice.body.contains("seq 1 of space"), "{}", notice.body);
        assert!(notice.body.contains(&e4_id(1)), "{}", notice.body);

        // The next forced event, from the same stuck checkpoint, adds
        // no second notice.
        let report = p.bus().archive_sweep_held(later, &tight, &holds).unwrap();
        assert_eq!(report.moved, 1, "seq 3 makes way for the notice");
        assert!(report.overruns.is_empty());
        assert_eq!(p.bus().count().unwrap(), 1);

        // The notice is not ingest traffic: three appends fit a burst
        // of four beside it.
        let burst = BusCaps {
            burst: 4,
            ..generous
        };
        p.bus()
            .append_with_caps(&NewEvent::new(e4_id(4), EventClass::Chat, "m"), &burst, now)
            .unwrap();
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

    // M2 publish-link: a new blocker append lands its item_blockers
    // row in the same transaction; a threaded blocker reply opens
    // nothing; a blocker against a missing item strands no event.
    #[test]
    fn blocker_append_links_item_blockers_atomically() {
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
        let mut blocker = NewEvent::new(E1, EventClass::Blocker, "stuck");
        blocker.item_id = Some(item.id);
        p.bus().append(&blocker).unwrap();
        assert_eq!(
            p.ledger().unresolved_blockers(item.id).unwrap(),
            vec![E1.to_string()]
        );
        // A re-append (crash retry) returns the original and does
        // not duplicate the link.
        p.bus().append(&blocker).unwrap();
        assert_eq!(p.ledger().unresolved_blockers(item.id).unwrap().len(), 1);
        // A blocker-class reply threads but opens no new blocker.
        let mut reply = NewEvent::new(E2, EventClass::Blocker, "resolved");
        reply.item_id = Some(item.id);
        reply.reply_to = Some(E1.into());
        p.bus().append(&reply).unwrap();
        assert_eq!(
            p.ledger().unresolved_blockers(item.id).unwrap(),
            vec![E1.to_string()],
            "the reply is not itself an open blocker"
        );
        // Missing item: the whole append refuses, zero rows stranded.
        let mut orphan = NewEvent::new(E3, EventClass::Blocker, "nowhere");
        orphan.item_id = Some(999_999);
        assert!(p.bus().append(&orphan).is_err());
        assert!(p.bus().get(E3).unwrap().is_none(), "no stranded event");
    }

    // M2 pins: put-if-absent keeps the FIRST pre-minted entity; the
    // row round-trips and survives reopen (the crash-pairing seam).
    #[test]
    fn pin_put_if_absent_keeps_first_entity_and_survives_reopen() {
        let (dir, p) = partition();
        let path = dir.path().join("space");
        p.bus()
            .append(&NewEvent::new(E1, EventClass::Chat, "decided"))
            .unwrap();
        assert!(p.bus().get_pin(E1).unwrap().is_none());
        let first = p
            .bus()
            .put_pin_if_absent(
                E1,
                "space",
                "01ENT0000000000000000000A",
                Some("agent-a"),
                "2026-01-01T00:00:00Z",
            )
            .unwrap();
        let second = p
            .bus()
            .put_pin_if_absent(
                E1,
                "space",
                "01ENT0000000000000000000B",
                Some("agent-b"),
                "2026-01-02T00:00:00Z",
            )
            .unwrap();
        assert_eq!(first, second, "the first claim wins, whole row");
        assert_eq!(second.decision_entity, "01ENT0000000000000000000A");
        drop(p);
        let p = Partition::open(&path).unwrap();
        assert_eq!(p.bus().get_pin(E1).unwrap(), Some(first));
        assert!(p.bus().get_pin(E2).unwrap().is_none());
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
             DROP TABLE bus_event_tags; DROP TABLE bus_events_archive; DROP TABLE bus_events; DROP TABLE item_checklist; DROP TABLE item_blockers; DROP TABLE bus_pins; DROP TABLE pending_emissions; ALTER TABLE pending_writes DROP COLUMN bus_qualified; \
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
        assert_eq!(version, 11);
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
        assert_eq!(manifest_version, "11");
        let idx_count: i64 = p
            .conn()
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name IN (
                    'idx_bus_events_admitted',
                    'idx_bus_archive_admitted',
                    'idx_bus_events_created',
                    'idx_bus_acks_agent_state'
                )",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(idx_count, 4);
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

        // Archived `presented` settles through the validated API
        // only (no public raw Presented writer); twice is idempotent.
        let src = p.bus().canonical_source().unwrap();
        let mut pos = std::collections::BTreeMap::new();
        pos.insert(src, 8i64);
        let cursor = Cursor::from_positions(pos).unwrap();
        let mut sent = SentIds::new("sess-a", "agent-a");
        mark(&mut sent, &p, &[E1]);
        let cursor = p.bus().ack_presented(&cursor, &[E1], &sent).unwrap();
        p.bus().ack_presented(&cursor, &[E1], &sent).unwrap();
        p.bus().ack_read("agent-a", E1).unwrap();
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
             DROP TABLE bus_event_tags; DROP TABLE bus_events_archive; DROP TABLE bus_events; DROP TABLE item_checklist; DROP TABLE item_blockers; DROP TABLE bus_pins; DROP TABLE pending_emissions; ALTER TABLE pending_writes DROP COLUMN bus_qualified; \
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
             DROP TABLE bus_event_tags; DROP TABLE bus_events_archive; DROP TABLE bus_events; DROP TABLE item_checklist; DROP TABLE item_blockers; DROP TABLE bus_pins; DROP TABLE pending_emissions; ALTER TABLE pending_writes DROP COLUMN bus_qualified; \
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
             DROP TABLE bus_event_tags; DROP TABLE bus_events_archive; DROP TABLE bus_events; DROP TABLE item_checklist; DROP TABLE item_blockers; DROP TABLE bus_pins; DROP TABLE pending_emissions; ALTER TABLE pending_writes DROP COLUMN bus_qualified; \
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
                 DROP TABLE bus_event_tags; DROP TABLE bus_events_archive; DROP TABLE bus_events; DROP TABLE item_checklist; DROP TABLE item_blockers; DROP TABLE bus_pins; DROP TABLE pending_emissions; ALTER TABLE pending_writes DROP COLUMN bus_qualified; \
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
    fn ack_read_refuses_malformed_event_ids() {
        let (_d, p) = partition();
        p.bus()
            .append(&NewEvent::new(E1, EventClass::Chat, "x"))
            .unwrap();
        let err = p.bus().ack_read("agent-a", "not-a-ulid").unwrap_err();
        assert!(
            matches!(err, StoreError::InvalidId(_)),
            "malformed ack id refuses as InvalidId: {err}"
        );
        let n: i64 = p
            .conn()
            .query_row("SELECT COUNT(*) FROM bus_acks", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 0, "a refused ack writes nothing");
        p.bus().ack_read("agent-a", &E1.to_lowercase()).unwrap();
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

    // ---- E2 (item 25): cursor, matching, ack semantics ----

    fn named_partition(dir: &tempfile::TempDir, name: &str) -> Partition {
        let mut m = manifest();
        m.brain = BrainName::parse(name).unwrap();
        Partition::create(&dir.path().join(name), &m).unwrap()
    }

    fn ev_id(n: u32) -> String {
        format!("01M8D00000000000000000{n:04}")
    }

    fn append_n(p: &Partition, base: u32, n: u32) -> Vec<Event> {
        (0..n)
            .map(|i| {
                p.bus()
                    .append(&NewEvent::new(
                        ev_id(base + i),
                        EventClass::Chat,
                        format!("m{i}"),
                    ))
                    .unwrap()
            })
            .collect()
    }

    // Mark ids as sent to `sent`, resolved to their stored slots in `p`.
    fn mark(sent: &mut SentIds, p: &Partition, ids: &[&str]) {
        let events: Vec<SourcedEvent> = ids
            .iter()
            .map(|id| p.bus().sourced(id).unwrap().unwrap())
            .collect();
        sent.mark_sent_events(&events).unwrap();
    }

    fn sourced(source: &str, seq: i64, n: u32, tags: &[&str]) -> SourcedEvent {
        SourcedEvent {
            source: BrainName::parse(source).unwrap(),
            event: Event {
                seq,
                event_id: ev_id(n),
                source_event_id: None,
                class: EventClass::Chat,
                agent_id: None,
                recipient_agent_id: None,
                item_id: None,
                reply_to: None,
                body: "x".into(),
                tags: tags.iter().map(|t| t.to_string()).collect(),
                created_at: "2026-01-01T00:00:00Z".into(),
                archived_at: None,
            },
            incarnation: None,
        }
    }

    #[test]
    fn cursor_blob_v1_exact_shape_and_round_trip() {
        let mut pos = std::collections::BTreeMap::new();
        pos.insert(BrainName::parse("tester/testhost/braind").unwrap(), 2i64);
        pos.insert(BrainName::parse("tester/testhost/alpha").unwrap(), 1i64);
        let cursor = Cursor::from_positions(pos).unwrap();
        // Frozen blob v1: {"v":1,"pos":{"<canonical brain name>":<seq>}},
        // keys sorted so equal cursors encode byte-equal.
        assert_eq!(
            cursor.encode(),
            br#"{"v":1,"pos":{"tester/testhost/alpha":1,"tester/testhost/braind":2}}"#.to_vec()
        );
        let back = Cursor::decode(&cursor.encode()).unwrap();
        // The blob round-trips byte-identical, but a DECODED v1
        // position is legacy-unproven (b149 turn-5 F1): same
        // positions, same bytes, spendable only as zero until an
        // ack re-earns it against a bound incarnation — so the
        // cursors differ exactly in that provenance mark.
        assert_eq!(back.encode(), cursor.encode());
        assert_eq!(back.positions(), cursor.positions());
        assert_ne!(back, cursor);
        assert_eq!(
            back.position(&BrainName::parse("tester/testhost/alpha").unwrap()),
            1
        );
        assert_eq!(
            back.position(&BrainName::parse("tester/testhost/never-seen").unwrap()),
            0,
            "an unpositioned source reads from the beginning"
        );
        assert_eq!(Cursor::decode_opt(None).unwrap(), Cursor::new());
        assert_eq!(Cursor::decode_opt(Some(&cursor.encode())).unwrap(), back);
        // A negative position is not constructible either.
        let mut bad = std::collections::BTreeMap::new();
        bad.insert(BrainName::parse("tester/testhost/alpha").unwrap(), -1i64);
        assert!(matches!(
            Cursor::from_positions(bad),
            Err(StoreError::InvalidCursor(_))
        ));
    }

    // (e) corrupt / foreign-version blobs are loud, never a silent reset.
    #[test]
    fn cursor_decode_refuses_corrupt_and_foreign_blobs() {
        for blob in [
            &b""[..],
            b"not json",
            br#"{"v":99,"pos":{}}"#,
            br#"{"v":0,"pos":{}}"#,
            br#"{"pos":{}}"#,
            br#"{"v":1}"#,
            br#"{"v":1,"pos":{"Bad Name":1}}"#,
            br#"{"v":1,"pos":{"u/h/alpha":-1}}"#,
            br#"{"v":1,"pos":{"u/h/alpha":1.5}}"#,
            br#"{"v":1,"pos":{"u/h/alpha":"3"}}"#,
            br#"{"v":1,"pos":{},"extra":true}"#,
            br#"[{"v":1}]"#,
        ] {
            let err = Cursor::decode(blob).unwrap_err();
            assert!(
                matches!(err, StoreError::InvalidCursor(_)),
                "{blob:?} must refuse as InvalidCursor, got {err}"
            );
        }
    }

    // Review b149 F1: strict decode — top-level object only, duplicate
    // keys refused (never last-wins), canonical <user>/<host>/<path>
    // source shape on every construction path.
    #[test]
    fn cursor_decode_is_strict_object_unique_keys_canonical_sources() {
        for blob in [
            &br#"[1,{}]"#[..], // derived-struct seq form must not decode
            br#"{"v":1,"v":1,"pos":{}}"#,
            br#"{"v":1,"pos":{},"pos":{}}"#,
            br#"{"v":1,"pos":{"u/h/a":1,"u/h/a":99}}"#,
            br#"{"v":1,"pos":{"alpha":1}}"#, // local, not canonical
            br#"{"v":1,"pos":{"team/alpha":1}}"#, // 2 segments
            br#"{"v":1,"pos":{"u/h":1}}"#,   // bare origin, no path
        ] {
            let err = Cursor::decode(blob).unwrap_err();
            assert!(
                matches!(err, StoreError::InvalidCursor(_)),
                "{blob:?} must refuse as InvalidCursor, got {err}"
            );
        }
        // from_positions is a construction path too.
        let mut local = std::collections::BTreeMap::new();
        local.insert(BrainName::parse("alpha").unwrap(), 1i64);
        assert!(matches!(
            Cursor::from_positions(local),
            Err(StoreError::InvalidCursor(_))
        ));
        // advance must refuse a non-canonical source rather than key a
        // cursor position by it.
        let cursor = Cursor::new();
        assert!(matches!(
            cursor.advance(&[sourced("team/alpha", 1, 11, &[])]),
            Err(StoreError::InvalidCursor(_))
        ));
    }

    // Review b149 F7: i64::MAX positions neither panic nor wrap.
    #[test]
    fn advance_handles_i64_max_without_overflow() {
        let src = "tester/testhost/alpha";
        let mut pos = std::collections::BTreeMap::new();
        pos.insert(BrainName::parse(src).unwrap(), i64::MAX);
        let at_max = Cursor::from_positions(pos).unwrap();
        // Re-ack at MAX is idempotent, no successor computed.
        let again = at_max.advance(&[sourced(src, i64::MAX, 11, &[])]).unwrap();
        assert_eq!(again, at_max);
        // Advance from MAX-1 to MAX lands exactly on MAX.
        let mut pos = std::collections::BTreeMap::new();
        pos.insert(BrainName::parse(src).unwrap(), i64::MAX - 1);
        let before = Cursor::from_positions(pos).unwrap();
        let next = before.advance(&[sourced(src, i64::MAX, 11, &[])]).unwrap();
        assert_eq!(next.position(&BrainName::parse(src).unwrap()), i64::MAX);
    }

    // (d) exact vs trailing-slash matching, source OR tag, spelling kept.
    #[test]
    fn subscription_matching_is_source_or_tag_with_exact_spelling() {
        // The 737_sim/overhead case: source matches nothing 737_sim,
        // the TAG carries it.
        let ev = sourced("space", 1, 1, &["737_sim/overhead"]);
        let spec = |s: &str| NameSpec::parse(s).unwrap();
        assert!(ev.matches(&spec("space")), "source exact");
        assert!(
            !ev.matches(&spec("737_sim")),
            "exact never covers a child tag"
        );
        assert!(
            ev.matches(&spec("737_sim/")),
            "prefix covers the tag subtree"
        );
        assert!(ev.matches(&spec("737_sim/overhead")), "tag exact");
        assert!(!ev.matches(&spec("737_sim/over")), "no partial segment");
        assert!(!ev.matches(&spec("737_simx/")), "segment-aware prefix");
        assert!(!ev.matches(&spec("other/")));
        assert!(ev.matches_any(&[spec("other/"), spec("737_sim/overhead")]));

        // Source-side subtree: an event from team/space under `team/`.
        let ev = sourced("team/space", 1, 2, &[]);
        assert!(ev.matches(&spec("team/")));
        assert!(!ev.matches(&spec("team")), "bare brain is exact");
        assert!(ev.matches(&spec("team/space")));

        // The free function is the same rule over raw parts.
        assert!(matches(
            &spec("737_sim/"),
            &BrainName::parse("space").unwrap(),
            &["737_sim/overhead".to_string()]
        ));
        assert!(!matches(
            &spec("737_sim"),
            &BrainName::parse("space").unwrap(),
            &["737_sim/overhead".to_string()]
        ));
    }

    #[test]
    fn merge_pages_sorts_by_source_seq_and_dedupes_by_event_id() {
        let a = vec![
            sourced("team/alpha", 2, 12, &[]),
            sourced("team/alpha", 1, 11, &[]),
        ];
        let b = vec![
            sourced("team/beta", 1, 21, &[]),
            sourced("team/alpha", 1, 11, &[]), // overlap: same logical event
        ];
        let merged = merge_pages(vec![a, b]).unwrap();
        let keys: Vec<(String, i64)> = merged
            .iter()
            .map(|e| (e.source.as_str().to_string(), e.event.seq))
            .collect();
        assert_eq!(
            keys,
            [
                ("team/alpha".to_string(), 1),
                ("team/alpha".to_string(), 2),
                ("team/beta".to_string(), 1),
            ],
            "per-source total order only; overlap appears once"
        );
    }

    // (a) two spaces interleaved under one spanning prefix: paging +
    // acking through the cursor delivers each logical event once, in
    // per-source order, with no skip at page splits.
    #[test]
    fn two_source_interleave_pages_without_skip_or_dup() {
        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();
        let alpha = named_partition(&dir_a, "team/alpha");
        let beta = named_partition(&dir_b, "team/beta");
        // Interleaved publication: a1 b1 a2 b2 … (per-source seqs are
        // independent; only per-source order is meaningful).
        let mut want_a = Vec::new();
        let mut want_b = Vec::new();
        for i in 0..5u32 {
            want_a.push(
                alpha
                    .bus()
                    .append(&NewEvent::new(ev_id(100 + i), EventClass::Chat, "a"))
                    .unwrap()
                    .event_id,
            );
            if i < 3 {
                want_b.push(
                    beta.bus()
                        .append(&NewEvent::new(ev_id(200 + i), EventClass::Chat, "b"))
                        .unwrap()
                        .event_id,
                );
            }
        }
        // The session's stored subscription keeps the LOCAL spelling;
        // page_after sources are canonical. Matching reads the source
        // in this host's spelling (review b149 F4).
        let sub = NameSpec::parse("team/").unwrap();
        let host = HostOrigin::new("tester", "testhost").unwrap();
        let mut cursor = Cursor::new();
        // The pump's sent evidence for this session (T3a mark_sent).
        let mut sent = SentIds::new("sess-a", "agent-a");
        let mut got_a: Vec<String> = Vec::new();
        let mut got_b: Vec<String> = Vec::new();
        loop {
            let page = merge_pages(vec![
                alpha.bus().page_after(&cursor, 2).unwrap(),
                beta.bus().page_after(&cursor, 2).unwrap(),
                // Overlap: the same page seen through a tag query must
                // not double-deliver.
                alpha.bus().page_after(&cursor, 2).unwrap(),
            ])
            .unwrap();
            let page: Vec<SourcedEvent> = page
                .into_iter()
                .filter(|e| e.matches_on_host(&sub, &host))
                .collect();
            if page.is_empty() {
                break;
            }
            // Delivery: the pump wrote this page to the session.
            sent.mark_sent_events(&page).unwrap();
            // Paging alone never advances: only the acks below move it.
            let before = cursor.encode();
            for (p, got) in [(&alpha, &mut got_a), (&beta, &mut got_b)] {
                let src = p.bus().canonical_source().unwrap();
                let ids: Vec<&str> = page
                    .iter()
                    .filter(|e| e.source == src)
                    .map(|e| e.event.event_id.as_str())
                    .collect();
                got.extend(ids.iter().map(|s| s.to_string()));
                if !ids.is_empty() {
                    cursor = p.bus().ack_presented(&cursor, &ids, &sent).unwrap();
                }
            }
            assert_ne!(cursor.encode(), before, "the ack moved the cursor");
        }
        assert_eq!(got_a, want_a, "alpha: each once, in order, no skip");
        assert_eq!(got_b, want_b, "beta: each once, in order, no skip");
        assert_eq!(
            cursor.position(&alpha.bus().canonical_source().unwrap()),
            alpha.bus().head_seq().unwrap()
        );
        assert_eq!(
            cursor.position(&beta.bus().canonical_source().unwrap()),
            beta.bus().head_seq().unwrap()
        );
    }

    // (b) ack advances only the acked source, only contiguously.
    #[test]
    fn ack_advances_contiguously_and_redelivery_follows_the_blob() {
        let (_d, p) = partition();
        let events = append_n(&p, 300, 5);
        let ids: Vec<&str> = events.iter().map(|e| e.event_id.as_str()).collect();
        let src = p.bus().canonical_source().unwrap();
        // A foreign source's position rides along untouched.
        let mut pos = std::collections::BTreeMap::new();
        pos.insert(BrainName::parse("tester/testhost/other").unwrap(), 7i64);
        let cursor = Cursor::from_positions(pos).unwrap();
        // The pump sent the whole log to this session before any ack.
        let mut sent = SentIds::new("sess-a", "agent-a");
        mark(&mut sent, &p, &ids);

        let cursor = p
            .bus()
            .ack_presented(&cursor, &[ids[0], ids[1]], &sent)
            .unwrap();
        assert_eq!(cursor.position(&src), events[1].seq);
        assert_eq!(
            cursor.position(&BrainName::parse("tester/testhost/other").unwrap()),
            7,
            "only the acked source advances"
        );
        // Crash-before-presentation: whatever arrives later replays
        // from the last ACKED blob, byte for byte.
        let blob = cursor.encode();
        let cursor = Cursor::decode(&blob).unwrap();

        // Acking seq 5 while 3-4 are unacked refuses; nothing moves,
        // and no 'presented' row lands for the refused batch.
        let err = p
            .bus()
            .ack_presented(&cursor, &[ids[4]], &sent)
            .unwrap_err();
        assert!(
            matches!(
                err,
                StoreError::AckGap { expected, found, .. }
                    if expected == events[2].seq && found == events[4].seq
            ),
            "{err}"
        );
        assert_eq!(cursor.position(&src), events[1].seq);
        assert!(
            p.bus().acks(ids[4], "agent-a").unwrap().is_empty(),
            "a refused ack writes nothing"
        );

        // Redelivery after encode/decode returns exactly 3, 4, 5.
        let page = p.bus().page_after(&cursor, 10).unwrap();
        let seqs: Vec<i64> = page.iter().map(|e| e.event.seq).collect();
        assert_eq!(seqs, [events[2].seq, events[3].seq, events[4].seq]);
        assert!(page.iter().all(|e| e.source == src));

        // Out-of-order ids in one batch ack as the contiguous run.
        let cursor = p
            .bus()
            .ack_presented(&cursor, &[ids[4], ids[2], ids[3]], &sent)
            .unwrap();
        assert_eq!(cursor.position(&src), events[4].seq);
        for id in &ids {
            assert_eq!(
                p.bus().acks(id, "agent-a").unwrap(),
                [AckState::Presented],
                "presented rows write in the ack step"
            );
        }
        // Re-acking an already-acked batch is idempotent (the ack's
        // own crash-retry): same cursor, still one presented row.
        let again = p
            .bus()
            .ack_presented(&cursor, &[ids[2], ids[3], ids[4]], &sent)
            .unwrap();
        assert_eq!(again, cursor);
        assert_eq!(
            p.bus().acks(ids[4], "agent-a").unwrap(),
            [AckState::Presented]
        );
        assert!(p.bus().page_after(&cursor, 10).unwrap().is_empty());
    }

    // (c) unknown / foreign acks refuse; read-ack never moves a cursor.
    #[test]
    fn unknown_and_foreign_acks_refuse_and_read_never_advances() {
        let (_d, p) = partition();
        let other_dir = tempfile::tempdir().unwrap();
        let other = named_partition(&other_dir, "elsewhere");
        let mine = append_n(&p, 400, 2);
        let foreign = append_n(&other, 500, 1);
        let cursor = Cursor::new();
        let mut sent = SentIds::new("sess-a", "agent-a");
        mark(
            &mut sent,
            &p,
            &[mine[0].event_id.as_str(), mine[1].event_id.as_str()],
        );

        // A well-formed id this source never stored.
        let err = p
            .bus()
            .ack_presented(&cursor, &[&ev_id(999)], &sent)
            .unwrap_err();
        assert!(
            matches!(err, StoreError::EventNotFound(ref id) if id == &ev_id(999)),
            "{err}"
        );
        // Another source's event is foreign here.
        let err = p
            .bus()
            .ack_presented(&cursor, &[foreign[0].event_id.as_str()], &sent)
            .unwrap_err();
        assert!(matches!(err, StoreError::EventNotFound(_)), "{err}");
        // One unknown id poisons the whole batch: nothing advances.
        let err = p
            .bus()
            .ack_presented(&cursor, &[mine[0].event_id.as_str(), &ev_id(999)], &sent)
            .unwrap_err();
        assert!(matches!(err, StoreError::EventNotFound(_)), "{err}");
        assert_eq!(cursor, Cursor::new());
        assert!(p
            .bus()
            .acks(&mine[0].event_id, "agent-a")
            .unwrap()
            .is_empty());

        // Read-ack: a SEPARATE 'read' row; the event still redelivers
        // (the cursor never moved) and only a presented-ack settles it.
        p.bus().ack_read("agent-a", &mine[0].event_id).unwrap();
        assert_eq!(
            p.bus().acks(&mine[0].event_id, "agent-a").unwrap(),
            [AckState::Read]
        );
        let page = p.bus().page_after(&cursor, 10).unwrap();
        assert_eq!(page.len(), 2, "read does not consume delivery");
        let err = p.bus().ack_read("agent-a", &ev_id(999)).unwrap_err();
        assert!(matches!(err, StoreError::EventNotFound(_)), "{err}");
    }

    // Pure advance is the single semantics owner: a multi-source batch
    // validates whole-or-nothing before any store write exists.
    #[test]
    fn pure_advance_validates_a_multi_source_batch_atomically() {
        let alpha = "tester/testhost/team/alpha";
        let beta = "tester/testhost/team/beta";
        let cursor = Cursor::new();
        let batch = vec![
            sourced(alpha, 1, 11, &[]),
            sourced(beta, 2, 22, &[]), // beta skips its seq 1
        ];
        let err = cursor.advance(&batch).unwrap_err();
        assert!(matches!(err, StoreError::AckGap { .. }), "{err}");
        assert_eq!(cursor, Cursor::new(), "the input cursor is untouched");

        let batch = vec![
            sourced(beta, 1, 21, &[]),
            sourced(alpha, 1, 11, &[]),
            sourced(beta, 2, 22, &[]),
            sourced(beta, 1, 21, &[]), // a repeat of one id dedupes
        ];
        let next = cursor.advance(&batch).unwrap();
        assert_eq!(next.position(&BrainName::parse(alpha).unwrap()), 1);
        assert_eq!(next.position(&BrainName::parse(beta).unwrap()), 2);
        assert_eq!(cursor, Cursor::new(), "advance is pure");
        // The same id at two positions is a crossed identity, not a run.
        let crossed = vec![sourced(alpha, 1, 11, &[]), sourced(alpha, 2, 11, &[])];
        assert!(cursor.advance(&crossed).is_err());
    }

    // Review b149 F4: stored local subscriptions match REAL page_after
    // canonical sources on this host; imported sources and stored
    // tags keep their literal spelling.
    #[test]
    fn local_subscriptions_match_real_page_after_sources_on_host() {
        let dir = tempfile::tempdir().unwrap();
        let alpha = named_partition(&dir, "team/alpha");
        let mut tagged = NewEvent::new(ev_id(601), EventClass::Chat, "t");
        tagged.tags = vec!["737_sim/overhead".into()];
        alpha.bus().append(&tagged).unwrap();
        let page = alpha.bus().page_after(&Cursor::new(), 10).unwrap();
        assert_eq!(page.len(), 1);
        let ev = &page[0];
        assert_eq!(ev.source.as_str(), "tester/testhost/team/alpha");
        let host = HostOrigin::new("tester", "testhost").unwrap();
        let spec = |s: &str| NameSpec::parse(s).unwrap();
        // Local spellings, exact and prefix.
        assert!(ev.matches_on_host(&spec("team/alpha"), &host));
        assert!(ev.matches_on_host(&spec("team/"), &host));
        assert!(!ev.matches_on_host(&spec("team"), &host), "bare is exact");
        assert!(!ev.matches_on_host(&spec("team/alph"), &host));
        // Canonical spellings keep working.
        assert!(ev.matches_on_host(&spec("tester/testhost/team/alpha"), &host));
        assert!(ev.matches_on_host(&spec("tester/testhost/team/"), &host));
        // Stored tags use the original spec only, never qualified.
        assert!(ev.matches_on_host(&spec("737_sim/"), &host));
        assert!(ev.matches_on_host(&spec("737_sim/overhead"), &host));
        assert!(!ev.matches_on_host(&spec("tester/testhost/737_sim/"), &host));
        // An imported source under another origin is NOT local here.
        let imported = sourced("someone/elsewhere/team/alpha", 1, 602, &[]);
        assert!(!imported.matches_on_host(&spec("team/alpha"), &host));
        assert!(!imported.matches_on_host(&spec("team/"), &host));
        assert!(imported.matches_on_host(&spec("someone/elsewhere/team/alpha"), &host));
        // The free function agrees.
        assert!(matches_on_host(
            &spec("team/"),
            &ev.source,
            &ev.event.tags,
            &host
        ));
    }

    // Review b149 F3: same partition, different session — an event
    // stored here but never SENT to the acking session refuses with
    // no rows and no cursor movement.
    #[test]
    fn ack_requires_this_sessions_sent_evidence() {
        let (_d, p) = partition();
        let events = append_n(&p, 700, 2);
        let ids: Vec<&str> = events.iter().map(|e| e.event_id.as_str()).collect();
        let cursor = Cursor::new();
        // Sent only to sess-b / agent-b.
        let mut sent_b = SentIds::new("sess-b", "agent-b");
        mark(&mut sent_b, &p, &ids);
        let mut sent_a = SentIds::new("sess-a", "agent-a");
        assert!(sent_a.is_empty() && sent_b.len() == 2);

        // Turn-2: B's populated evidence settles ONLY for B — the
        // settled agent is derived from the binding, so there is no
        // call that writes A's rows from B's evidence (the returned
        // cursor is likewise rejected for A's checkpoint by
        // check_checkpoint_target / ack_cursor_validated).
        let for_b = cursor
            .validate_ack(&[p.bus().sourced(ids[0]).unwrap().unwrap()], &sent_b)
            .unwrap();
        assert_eq!(for_b.agent_id(), "agent-b");
        assert!(for_b
            .check_checkpoint_target("sess-a", Some("agent-a"))
            .is_err());
        assert!(for_b
            .check_checkpoint_target("sess-b", Some("agent-a"))
            .is_err());
        for_b
            .check_checkpoint_target("sess-b", Some("agent-b"))
            .unwrap();

        let err = p
            .bus()
            .ack_presented(&cursor, &[ids[0]], &sent_a)
            .unwrap_err();
        assert!(
            matches!(err, StoreError::UnsentEvent(ref id) if id == ids[0]),
            "{err}"
        );
        assert_eq!(cursor, Cursor::new(), "nothing advanced");
        assert!(p.bus().acks(ids[0], "agent-a").unwrap().is_empty());

        // One unsent id refuses the whole batch (no partial rows).
        mark(&mut sent_a, &p, &[ids[0]]);
        let err = p.bus().ack_presented(&cursor, &ids, &sent_a).unwrap_err();
        assert!(matches!(err, StoreError::UnsentEvent(_)), "{err}");
        assert!(p.bus().acks(ids[0], "agent-a").unwrap().is_empty());

        // Once sent to THIS session, the same ack settles — for A only.
        mark(&mut sent_a, &p, &[ids[1]]);
        let next = p.bus().ack_presented(&cursor, &ids, &sent_a).unwrap();
        assert!(p.bus().acks(ids[0], "agent-b").unwrap().is_empty());
        assert_eq!(next.position(&p.bus().canonical_source().unwrap()), 2);
    }

    // Review b149 F5+F6: whole-batch validation precedes ANY source's
    // settlement (A1 + gapped B writes nothing anywhere), settlement
    // takes only the token's lists, and one id in two partitions
    // surfaces at merge before delivery.
    #[test]
    fn validated_ack_settles_token_only_and_merge_surfaces_id_conflicts() {
        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();
        let alpha = named_partition(&dir_a, "team/alpha");
        let beta = named_partition(&dir_b, "team/beta");
        let a = append_n(&alpha, 800, 1);
        let b = append_n(&beta, 900, 2);
        let src_a = alpha.bus().canonical_source().unwrap();
        let src_b = beta.bus().canonical_source().unwrap();
        let a1 = alpha.bus().sourced(&a[0].event_id).unwrap().unwrap();
        let b1 = beta.bus().sourced(&b[0].event_id).unwrap().unwrap();
        let b2 = beta.bus().sourced(&b[1].event_id).unwrap().unwrap();
        let mut sent = SentIds::new("sess-a", "agent-a");
        sent.mark_sent_events(&[a1.clone(), b1.clone(), b2.clone()])
            .unwrap();
        let cursor = Cursor::new();

        // A1 is fine alone; with gapped B2 the WHOLE batch refuses and
        // neither partition gains a presented row.
        let err = cursor
            .validate_ack(&[a1.clone(), b2.clone()], &sent)
            .unwrap_err();
        assert!(matches!(err, StoreError::AckGap { .. }), "{err}");
        assert!(alpha
            .bus()
            .acks(&a[0].event_id, "agent-a")
            .unwrap()
            .is_empty());
        assert!(beta
            .bus()
            .acks(&b[1].event_id, "agent-a")
            .unwrap()
            .is_empty());

        // The valid whole batch settles per source from the token
        // only; re-settling (crash before the checkpoint persisted)
        // is idempotent.
        let validated = cursor.validate_ack(&[a1, b1, b2], &sent).unwrap();
        assert_eq!(validated.session_id(), "sess-a");
        assert_eq!(validated.agent_id(), "agent-a");
        assert_eq!(validated.slots_for(&src_a), [(1, a[0].event_id.clone())]);
        assert_eq!(
            validated.slots_for(&src_b),
            [(1, b[0].event_id.clone()), (2, b[1].event_id.clone())]
        );
        assert_eq!(validated.sources().count(), 2);
        // Pre-flight every source before any source writes.
        alpha.bus().verify_presented(&validated).unwrap();
        beta.bus().verify_presented(&validated).unwrap();
        for _ in 0..2 {
            alpha.bus().record_presented(&validated).unwrap();
            beta.bus().record_presented(&validated).unwrap();
        }
        assert_eq!(
            alpha.bus().acks(&a[0].event_id, "agent-a").unwrap(),
            [AckState::Presented]
        );
        assert_eq!(
            beta.bus().acks(&b[1].event_id, "agent-a").unwrap(),
            [AckState::Presented]
        );
        assert!(alpha
            .bus()
            .acks(&b[0].event_id, "agent-a")
            .unwrap()
            .is_empty());
        let next = validated.next_cursor();
        assert_eq!(next.position(&src_a), 1);
        assert_eq!(next.position(&src_b), 2);

        // The same ULID appended in two partitions is NOT one logical
        // event: merge surfaces it before delivery instead of keeping
        // one copy and redelivering the other after the ack.
        let dir_c = tempfile::tempdir().unwrap();
        let dir_d = tempfile::tempdir().unwrap();
        let one = named_partition(&dir_c, "team/one");
        let two = named_partition(&dir_d, "team/two");
        let dup = ev_id(950);
        one.bus()
            .append(&NewEvent::new(dup.clone(), EventClass::Chat, "1"))
            .unwrap();
        two.bus()
            .append(&NewEvent::new(dup, EventClass::Chat, "2"))
            .unwrap();
        let err = merge_pages(vec![
            one.bus().page_after(&Cursor::new(), 10).unwrap(),
            two.bus().page_after(&Cursor::new(), 10).unwrap(),
        ])
        .unwrap_err();
        assert!(
            matches!(err, StoreError::ConflictingEventPosition(_)),
            "{err}"
        );
    }

    // Turn-2: a fabricated seq (X acked at seq 1 while stored/sent at
    // seq 2, skipping Y) refuses at validate — before any source
    // writes — and settlement re-resolution catches the same lie
    // even when it was also marked sent.
    #[test]
    fn fabricated_seq_refused_before_any_source_writes() {
        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();
        let alpha = named_partition(&dir_a, "team/alpha");
        let beta = named_partition(&dir_b, "team/beta");
        let a = append_n(&alpha, 1000, 2); // Y at seq 1, X at seq 2
        let b = append_n(&beta, 1100, 1);
        let y = alpha.bus().sourced(&a[0].event_id).unwrap().unwrap();
        let x = alpha.bus().sourced(&a[1].event_id).unwrap().unwrap();
        let b1 = beta.bus().sourced(&b[0].event_id).unwrap().unwrap();
        let mut sent = SentIds::new("sess-a", "agent-a");
        sent.mark_sent_events(&[y.clone(), x.clone(), b1.clone()])
            .unwrap();
        let cursor = Cursor::new();

        let mut fake_x = x.clone();
        fake_x.event.seq = 1;
        let err = cursor
            .validate_ack(&[fake_x.clone(), b1.clone()], &sent)
            .unwrap_err();
        assert!(
            matches!(err, StoreError::ConflictingEventPosition(_)),
            "{err}"
        );
        assert!(alpha
            .bus()
            .acks(&a[1].event_id, "agent-a")
            .unwrap()
            .is_empty());
        assert!(beta
            .bus()
            .acks(&b[0].event_id, "agent-a")
            .unwrap()
            .is_empty());

        // Even with the fabrication marked sent, the token's slot is
        // re-resolved at settlement: stored seq 2 != validated seq 1.
        let mut lied = SentIds::new("sess-a", "agent-a");
        lied.mark_sent_events(&[fake_x.clone()]).unwrap();
        let token = cursor.validate_ack(&[fake_x], &lied).unwrap();
        let err = alpha.bus().verify_presented(&token).unwrap_err();
        assert!(
            matches!(err, StoreError::ConflictingEventPosition(_)),
            "{err}"
        );
        let err = alpha.bus().record_presented(&token).unwrap_err();
        assert!(
            matches!(err, StoreError::ConflictingEventPosition(_)),
            "{err}"
        );
        assert!(alpha
            .bus()
            .acks(&a[1].event_id, "agent-a")
            .unwrap()
            .is_empty());
        assert!(alpha
            .bus()
            .acks(&a[0].event_id, "agent-a")
            .unwrap()
            .is_empty());
    }

    // Turn-2: the staggered-pages conflict — A=[X], B=[Y,X] with a
    // per-source limit of 1. Neither page alone conflicts, but X must
    // not redeliver from B after A's copy acked, including after a
    // checkpoint restore with a fresh, re-seeded SentIds; nor may
    // B's X ack on A's sent evidence.
    #[test]
    fn cross_page_conflicting_id_refused_across_checkpoint_restore() {
        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();
        let alpha = named_partition(&dir_a, "team/alpha");
        let beta = named_partition(&dir_b, "team/beta");
        let dup = ev_id(1200);
        alpha
            .bus()
            .append(&NewEvent::new(dup.clone(), EventClass::Chat, "a-x"))
            .unwrap();
        beta.bus()
            .append(&NewEvent::new(ev_id(1201), EventClass::Chat, "b-y"))
            .unwrap();
        beta.bus()
            .append(&NewEvent::new(dup.clone(), EventClass::Chat, "b-x"))
            .unwrap();

        let cursor = Cursor::new();
        let mut sent = SentIds::new("sess-a", "agent-a");
        let page1 = merge_pages_for_delivery(
            vec![
                alpha.bus().page_after(&cursor, 1).unwrap(),
                beta.bus().page_after(&cursor, 1).unwrap(),
            ],
            &sent,
        )
        .unwrap();
        assert_eq!(page1.len(), 2);
        // The page is handed off: only now do its slots become sent.
        sent.mark_sent_events(&page1).unwrap();
        let ids: Vec<&str> = page1.iter().map(|e| e.event.event_id.as_str()).collect();
        // The checkpoint this test persists must be incarnation-
        // bound — the daemon's ack path reconciles per touched
        // source before validating, and an unbound (v1) blob
        // would restore legacy-unproven and spend as zero
        // (b149 turn-5 F1), which is a different scenario than
        // the cross-page conflict under test here.
        let reconciled = beta
            .bus()
            .reconciled_cursor(&alpha.bus().reconciled_cursor(&cursor).unwrap())
            .unwrap();
        let validated = cursor
            .validate_ack_reconciled(&reconciled, &page1, &sent)
            .unwrap();
        alpha.bus().verify_presented(&validated).unwrap();
        beta.bus().verify_presented(&validated).unwrap();
        alpha.bus().record_presented(&validated).unwrap();
        beta.bus().record_presented(&validated).unwrap();
        assert!(ids.contains(&dup.as_str()));

        // Restart: restore the checkpoint blob, fresh volatile
        // evidence re-seeded from the durable presented rows.
        let restored = Cursor::decode(&validated.next_cursor().encode()).unwrap();
        let mut sent2 = SentIds::new("sess-a", "agent-a");
        alpha
            .bus()
            .seed_sent_presented(&restored, &mut sent2)
            .unwrap();
        beta.bus()
            .seed_sent_presented(&restored, &mut sent2)
            .unwrap();

        // B's second page is exactly the conflicting X: delivery
        // refuses before the session ever sees it twice.
        let err = merge_pages_for_delivery(
            vec![
                alpha.bus().page_after(&restored, 1).unwrap(),
                beta.bus().page_after(&restored, 1).unwrap(),
            ],
            &sent2,
        )
        .unwrap_err();
        assert!(
            matches!(err, StoreError::ConflictingEventPosition(_)),
            "{err}"
        );

        // And B's X cannot ack on A's evidence either.
        let bx = beta.bus().sourced(&dup).unwrap().unwrap();
        let err = restored.validate_ack(&[bx], &sent2).unwrap_err();
        assert!(
            matches!(err, StoreError::ConflictingEventPosition(_)),
            "{err}"
        );
        assert!(beta.bus().acks(&dup, "agent-a").unwrap().is_empty());
        assert_eq!(
            alpha.bus().acks(&dup, "agent-a").unwrap(),
            [AckState::Presented]
        );
    }

    // Turn-2: a committed ack whose success reply was lost retries
    // after restart with an EMPTY SentIds — the durable presented
    // row plus the restored checkpoint prove it — while a NEW id in
    // the same batch still requires sent evidence.
    #[test]
    fn committed_ack_retries_after_restart_with_empty_sent() {
        let (_d, p) = partition();
        let events = append_n(&p, 1300, 3);
        let ids: Vec<&str> = events.iter().map(|e| e.event_id.as_str()).collect();
        let src = p.bus().canonical_source().unwrap();
        let mut sent = SentIds::new("sess-a", "agent-a");
        mark(&mut sent, &p, &ids);
        let committed = p
            .bus()
            .ack_presented(&Cursor::new(), &[ids[0], ids[1]], &sent)
            .unwrap();
        assert_eq!(committed.position(&src), 2);

        // Restart: checkpoint restored from its blob, evidence gone.
        let restored = Cursor::decode(&committed.encode()).unwrap();
        let mut empty = SentIds::new("sess-a", "agent-a");
        assert!(empty.is_empty());
        let again = p
            .bus()
            .ack_presented(&restored, &[ids[0], ids[1]], &empty)
            .unwrap();
        assert_eq!(again, restored, "committed retry is idempotent");

        // A new id riding the same batch still refuses without
        // evidence, and writes nothing for it.
        let err = p
            .bus()
            .ack_presented(&restored, &[ids[1], ids[2]], &empty)
            .unwrap_err();
        assert!(
            matches!(err, StoreError::UnsentEvent(ref id) if id == ids[2]),
            "{err}"
        );
        assert!(p.bus().acks(ids[2], "agent-a").unwrap().is_empty());

        // Once the new id is actually sent, the mixed batch settles.
        mark(&mut empty, &p, &[ids[2]]);
        let next = p
            .bus()
            .ack_presented(&restored, &[ids[1], ids[2]], &empty)
            .unwrap();
        assert_eq!(next.position(&src), 3);
        assert_eq!(
            p.bus().acks(ids[2], "agent-a").unwrap(),
            [AckState::Presented]
        );

        // A different agent cannot borrow the durable row: no
        // presented row under ITS name, so its "retry" refuses.
        let other_agent = SentIds::new("sess-b", "agent-b");
        let err = p
            .bus()
            .ack_presented(&restored, &[ids[0]], &other_agent)
            .unwrap_err();
        assert!(matches!(err, StoreError::AckRefused(_)), "{err}");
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

    // (9605 turn-3 F2) a qualified emission whose outbox insert has
    // not landed yet is still owed work: the backlog count, the
    // oldest age, and the D3 closeout probe must all see the
    // durable `pending_emissions` obligation — a bundle must never
    // close over (and delete) the only evidence of a completion it
    // still owes. Each logical event counts ONCE: an obligation
    // whose outbox row has landed is that row's count, not a second.
    #[test]
    fn pending_emission_obligation_counts_in_backlog_and_closeout() {
        let (_d, p) = partition();
        let at = "2026-01-01T00:00:00+00:00";
        {
            let conn = p.conn();
            conn.execute(
                "INSERT INTO pending_emissions (version_id, entity_id, at) \
                 VALUES ('v1', 'e1', ?1)",
                params![at],
            )
            .unwrap();
        }
        assert_eq!(
            p.bus().outbox_backlog().unwrap(),
            (1, Some(at.to_string())),
            "the owed emission is unpublished bundle-local work"
        );
        let probe = p.bus().closeout_probe().unwrap();
        assert_eq!(probe.unpublished_outbox, 1, "{probe:?}");
        assert!(probe.blocks(), "closeout must refuse: {probe:?}");

        // The obligation's own outbox row lands (heal inserts it
        // under ULID(version) and clears the obligation in the same
        // transaction; simulate the row landing first): still one
        // logical event owed, never two.
        let sid = source_event_id_for_version("v1");
        {
            let conn = p.conn();
            conn.execute(
                "INSERT INTO bus_outbox \
                 (source_event_id, target_brain, class, payload_json, created_at) \
                 VALUES (?1, 'space', 'completion', '{}', ?2)",
                params![sid, at],
            )
            .unwrap();
        }
        assert_eq!(p.bus().outbox_backlog().unwrap().0, 1, "counted once");

        // Heal + drain complete: obligation cleared, row published.
        {
            let conn = p.conn();
            conn.execute("DELETE FROM pending_emissions WHERE version_id = 'v1'", [])
                .unwrap();
        }
        assert!(p.bus().mark_published(&sid, E1).unwrap());
        assert_eq!(p.bus().outbox_backlog().unwrap(), (0, None));
        assert!(
            !p.bus().closeout_probe().unwrap().blocks(),
            "nothing owed, closeout may proceed"
        );
    }

    // (9605 turn-4 F1, qualified per turn-5 F2) the obligation row
    // is not the only durable evidence: when the
    // pending_emissions INSERT itself faults, the tagged learn
    // still succeeds and leaves ONLY its `pending_writes` intent —
    // heal recovers the completion from that intent against the
    // authoritative version metadata (turn-3 F1). The backlog and
    // the closeout probe must see that intent too, or an
    // already-open bundle (which closeout does not heal) deletes
    // state.sqlite over an owed completion. The intent counts
    // because its durable `bus_qualified` stamp landed in the
    // `finish_publish` transaction whose obligation insert
    // faulted — the one proof stamp-only accounting accepts
    // (64a6 F4); shadow/topic metadata alone proves nothing,
    // since it commits identically when the stamp write itself
    // faulted. One logical event
    // counts ONCE across intent, obligation, and outbox row, aged
    // by its earliest durable stamp.
    #[test]
    fn pending_write_only_counts_in_backlog_and_closeout() {
        let (_d, p) = partition();
        let at = "2026-01-01T10:00:00+00:00";
        {
            let conn = p.conn();
            // The intent carries its durable qualification stamp:
            // `finish_publish` stamps it BEFORE the obligation
            // insert it here simulates faulting, and the stamp
            // commits with the publication (64a6 F4 — an
            // UNSTAMPED copy of this setup counts nowhere; see
            // `unstamped_intent_after_failed_qualification_write_counts_nowhere`).
            conn.execute(
                "INSERT INTO pending_writes (version_id, entity_id, at, bus_qualified) \
                 VALUES ('v1', 'e1', ?1, 1)",
                params![at],
            )
            .unwrap();
            // Authoritative publication metadata: v1 published and
            // became e1's current version, tagged `test/topic`.
            conn.execute(
                "INSERT INTO shadow (entity_id, current_version_id, current_rev, tombstoned) \
                 VALUES ('e1', 'v1', 1, 0)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO topic_index (topic, entity_id) VALUES ('test/topic', 'e1')",
                [],
            )
            .unwrap();
        }
        assert_eq!(
            p.bus().outbox_backlog().unwrap(),
            (1, Some(at.to_string())),
            "a completion recoverable only from its write intent is still owed"
        );
        let probe = p.bus().closeout_probe().unwrap();
        assert_eq!(probe.unpublished_outbox, 1, "{probe:?}");
        assert!(probe.blocks(), "closeout must refuse: {probe:?}");

        // The same version's obligation row lands later: still one
        // logical event, aged by the earliest durable stamp.
        {
            let conn = p.conn();
            conn.execute(
                "INSERT INTO pending_emissions (version_id, entity_id, at) \
                 VALUES ('v1', 'e1', '2026-01-01T11:00:00+00:00')",
                [],
            )
            .unwrap();
        }
        assert_eq!(
            p.bus().outbox_backlog().unwrap(),
            (1, Some(at.to_string())),
            "intent + obligation are one logical event"
        );

        // Heal's outbox row lands under ULID(version): still once.
        let sid = source_event_id_for_version("v1");
        {
            let conn = p.conn();
            conn.execute(
                "INSERT INTO bus_outbox \
                 (source_event_id, target_brain, class, payload_json, created_at) \
                 VALUES (?1, 'space', 'completion', '{}', ?2)",
                params![sid, at],
            )
            .unwrap();
        }
        assert_eq!(p.bus().outbox_backlog().unwrap().0, 1, "counted once");

        // Heal + drain complete: intent and obligation cleared,
        // the row published — nothing owed.
        {
            let conn = p.conn();
            conn.execute("DELETE FROM pending_emissions WHERE version_id = 'v1'", [])
                .unwrap();
            conn.execute("DELETE FROM pending_writes WHERE version_id = 'v1'", [])
                .unwrap();
        }
        assert!(p.bus().mark_published(&sid, E1).unwrap());
        assert_eq!(p.bus().outbox_backlog().unwrap(), (0, None));
        assert!(!p.bus().closeout_probe().unwrap().blocks());
    }

    // (9605 turn-5 F2) a write intent ALONE is not an owed bus
    // event: every learn records `pending_writes` before its
    // appends, so a bare intent is just as likely an in-flight
    // untagged learn or a never-published orphan (heal clears
    // those by deleting their chunks) as a qualified completion.
    // Counting every intent made a concurrent drain report an
    // ordinary untagged learn as undelivered traffic and let an
    // interrupted write block deletion of an otherwise clear
    // bundle until heal ran — both outside the E3 closed emit
    // list. Only intents the publication metadata PROVES owe an
    // event count: published, current (or durably stamped
    // qualified by `finish_publish` before its obligation insert,
    // which survives later supersession), non-tombstone, tagged.
    #[test]
    fn unqualified_write_intents_do_not_count_in_backlog() {
        let (_d, p) = partition();
        let at = "2026-01-01T10:00:00+00:00";
        let intent = |version: &str, entity: &str| {
            let conn = p.conn();
            conn.execute(
                "INSERT INTO pending_writes (version_id, entity_id, at) \
                 VALUES (?1, ?2, ?3)",
                params![version, entity, at],
            )
            .unwrap();
        };
        // Never published: no shadow row names this version.
        intent("v-orphan", "e-orphan");
        assert_eq!(
            p.bus().outbox_backlog().unwrap(),
            (0, None),
            "a never-published intent owes no bus event"
        );
        assert!(!p.bus().closeout_probe().unwrap().blocks());

        // Published and current, but UNTAGGED (no topic parses as a
        // tag in the one namespace): ordinary learns emit nothing.
        intent("v-plain", "e-plain");
        {
            let conn = p.conn();
            conn.execute(
                "INSERT INTO shadow (entity_id, current_version_id, current_rev, tombstoned) \
                 VALUES ('e-plain', 'v-plain', 1, 0)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO topic_index (topic, entity_id) VALUES ('Not A Path', 'e-plain')",
                [],
            )
            .unwrap();
        }
        assert_eq!(
            p.bus().outbox_backlog().unwrap(),
            (0, None),
            "an untagged published version owes no bus event"
        );

        // Tagged but TOMBSTONED: tombstones never emit.
        intent("v-tomb", "e-tomb");
        {
            let conn = p.conn();
            conn.execute(
                "INSERT INTO shadow (entity_id, current_version_id, current_rev, tombstoned) \
                 VALUES ('e-tomb', 'v-tomb', 1, 1)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO topic_index (topic, entity_id) VALUES ('test/topic', 'e-tomb')",
                [],
            )
            .unwrap();
        }
        assert_eq!(p.bus().outbox_backlog().unwrap(), (0, None));

        // In-flight shape: the intent names a NEWER version than
        // the one currently published — nothing is owed yet.
        intent("v-next", "e-plain");
        assert_eq!(p.bus().outbox_backlog().unwrap(), (0, None));

        // Apparent-qualified control: tagged, published, current —
        // but UNSTAMPED, so under stamp-only accounting it counts
        // nothing until its stamp durably lands (64a6 F4).
        intent("v-owed", "e-owed");
        {
            let conn = p.conn();
            conn.execute(
                "INSERT INTO shadow (entity_id, current_version_id, current_rev, tombstoned) \
                 VALUES ('e-owed', 'v-owed', 1, 0)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO topic_index (topic, entity_id) VALUES ('test/topic', 'e-owed')",
                [],
            )
            .unwrap();
        }
        assert_eq!(
            p.bus().outbox_backlog().unwrap(),
            (0, None),
            "current + tagged is NOT proof: only the durable stamp counts (64a6 F4)"
        );

        // Superseded control: v-owed is replaced as current before
        // heal runs. Its intent carries the durable qualification
        // stamp `finish_publish` writes before attempting the
        // obligation insert, so it stays owed (the turn-3 F1
        // marker-failure + supersession shape).
        {
            let conn = p.conn();
            conn.execute(
                "UPDATE pending_writes SET bus_qualified = 1 WHERE version_id = 'v-owed'",
                [],
            )
            .unwrap();
            conn.execute(
                "UPDATE shadow SET current_version_id = 'v-owed-2', current_rev = 2 \
                 WHERE entity_id = 'e-owed'",
                [],
            )
            .unwrap();
        }
        assert_eq!(
            p.bus().outbox_backlog().unwrap(),
            (1, Some(at.to_string())),
            "a durably qualified intent stays owed after supersession"
        );
        let probe = p.bus().closeout_probe().unwrap();
        assert_eq!(probe.unpublished_outbox, 1, "{probe:?}");
        assert!(probe.blocks(), "closeout must refuse: {probe:?}");
    }

    // (64a6 turn-1 F4) a v10 intent whose qualification UPDATE is
    // the write that faulted: shadow + topic committed alongside
    // the kept intent, but the stamp never landed. Stamp-only
    // accounting counts it NOWHERE — not while current, and the
    // count must not change when it is superseded either (its
    // stamp and delivery state did not change). Closeout's
    // separate authoritative check, not this count, preserves
    // the completion for recovery.
    #[test]
    fn unstamped_intent_after_failed_qualification_write_counts_nowhere() {
        let (_d, p) = partition();
        let at = "2026-01-01T10:00:00+00:00";
        {
            let conn = p.conn();
            conn.execute(
                "INSERT INTO pending_writes (version_id, entity_id, at, bus_qualified) \
                 VALUES ('v-faulted', 'e-faulted', ?1, 0)",
                params![at],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO shadow (entity_id, current_version_id, current_rev, tombstoned) \
                 VALUES ('e-faulted', 'v-faulted', 1, 0)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO topic_index (topic, entity_id) VALUES ('test/topic', 'e-faulted')",
                [],
            )
            .unwrap();
        }
        assert_eq!(
            p.bus().outbox_backlog().unwrap(),
            (0, None),
            "an intent whose qualification write failed is unqualified in every count"
        );
        assert!(!p.bus().closeout_probe().unwrap().blocks());
        // Supersession changes neither stamp nor delivery: no change.
        {
            let conn = p.conn();
            conn.execute(
                "UPDATE shadow SET current_version_id = 'v-faulted-2', current_rev = 2 \
                 WHERE entity_id = 'e-faulted'",
                [],
            )
            .unwrap();
        }
        assert_eq!(p.bus().outbox_backlog().unwrap(), (0, None));
        // Once the stamp durably lands (a later heal), it counts —
        // superseded or not.
        {
            let conn = p.conn();
            conn.execute(
                "UPDATE pending_writes SET bus_qualified = 1 WHERE version_id = 'v-faulted'",
                [],
            )
            .unwrap();
        }
        assert_eq!(
            p.bus().outbox_backlog().unwrap(),
            (1, Some(at.to_string())),
            "the durable stamp is the one proof this count accepts"
        );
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

    // (9605 turn-2, unbounded metadata) a valid ledger write whose
    // actor stamp is enormous (an unrestricted registration label)
    // must still land AND queue its emit: the generated completion
    // body is bounded independently of the accepted actor — the
    // item reference and the writer's agent_id survive, the label
    // bulk does not (the full stamp stays in item_events).
    #[test]
    fn huge_actor_stamp_neither_blocks_the_write_nor_the_emit() {
        let (_d, p) = partition();
        let agent_id = "01M8E3000000000000000AGENT";
        let actor = serde_json::json!({
            "host": "h", "user": "u", "session": "s", "actor": "agent",
            "agent": { "agent_id": agent_id, "persona": "x".repeat(EVENT_BODY_MAX) }
        })
        .to_string();
        let mut e = emit(S1, "space");
        e.data = serde_json::json!({
            "transition": "delegation_created", "actor": actor, "title": "t"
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
                &actor,
            )
            .expect("a large accepted actor label must not refuse the source write");
        assert_eq!(p.ledger().count().unwrap(), 1);
        let rows = p.bus().drain_outbox(10).unwrap();
        assert_eq!(rows.len(), 1, "the emit queued with the write");
        let payload: serde_json::Value = serde_json::from_str(&rows[0].payload_json).unwrap();
        assert_eq!(
            payload["data"]["item_ref"],
            format!("space:items:{}", item.id),
            "the required reference survives bounding"
        );
        let encoded = encode_outbox_body(payload["body"].as_str().unwrap(), &payload["data"]);
        assert!(
            encoded.len() <= EVENT_BODY_MAX,
            "encoded target body {} exceeds the cap",
            encoded.len()
        );
        let data = parse_outbox_data(&encoded).expect("bounded footer still decodes");
        let bounded_actor: serde_json::Value =
            serde_json::from_str(data["actor"].as_str().expect("actor rides as its stamp"))
                .expect("bounded actor keeps the stamp's JSON shape");
        assert_eq!(
            bounded_actor["agent"]["agent_id"], agent_id,
            "writer identity survives bounding"
        );
        assert!(
            bounded_actor["agent"].get("persona").is_none(),
            "label bulk is dropped, reachable via the item instead: {bounded_actor}"
        );
    }

    // (9605 turn-3 F4) bounding must preserve COMPLETE typed
    // references and the registered writer even when an ACCEPTED
    // session id alone busts the body cap: oversized fields inside
    // the actor object shrink BEFORE the stamp is serialized (so
    // the stamp stays parseable JSON and the envelope agent_id
    // extraction works), and the generic shrink never cuts a
    // required reference — a valid brain name can exceed the old
    // 256-char cut and lose its item suffix.
    #[test]
    fn oversized_session_and_long_refs_survive_bounding() {
        let agent_id = "01M8E3000000000000000AGENT";
        let actor = serde_json::json!({
            "host": "h", "user": "u", "session": "s".repeat(70_000), "actor": "agent",
            "agent": { "agent_id": agent_id }
        })
        .to_string();
        let long_brain: String = (0..5)
            .map(|i| format!("seg{i}-{}", "x".repeat(56)))
            .collect::<Vec<_>>()
            .join("/");
        assert!(
            BrainName::parse(&long_brain).is_ok() && long_brain.len() > 256,
            "a valid five-segment name past the old cut: {} chars",
            long_brain.len()
        );
        let item_ref = format!("{long_brain}:items:7");
        let record_ref = format!("{long_brain}:01M8E300000000000000ENTITY");
        let data = serde_json::json!({
            "transition": "status_done", "actor": actor.clone(), "title": "t",
            "item_ref": item_ref, "record_ref": record_ref,
            "note": "n".repeat(70_000)
        });
        let encoded = encode_outbox_body("plan item done", &data);
        assert!(encoded.len() <= EVENT_BODY_MAX, "{}", encoded.len());
        let bounded = parse_outbox_data(&encoded).expect("bounded footer decodes");
        assert_eq!(
            bounded["item_ref"], item_ref,
            "the complete source reference survives bounding"
        );
        assert_eq!(bounded["record_ref"], record_ref);
        let stamp: serde_json::Value = serde_json::from_str(
            bounded["actor"]
                .as_str()
                .expect("actor rides as its stamp string"),
        )
        .expect("the bounded actor stamp stays valid JSON");
        assert_eq!(
            stamp["agent"]["agent_id"], agent_id,
            "the registered writer survives bounding"
        );

        // The same stamp through the stored-payload path: the ledger
        // write lands, the emit queues, and the payload the
        // publisher parses for the envelope agent_id is intact.
        let (_d, p) = partition();
        let mut e = emit(S1, "space");
        e.data = serde_json::json!({
            "transition": "delegation_created", "actor": actor, "title": "t"
        });
        p.ledger()
            .add(
                &NewItem {
                    item_type: "delegation".into(),
                    title: "hand off the thing".into(),
                    emit: Some(e),
                    ..Default::default()
                },
                &actor,
            )
            .expect("a long accepted session must not refuse the source write");
        let rows = p.bus().drain_outbox(10).unwrap();
        assert_eq!(rows.len(), 1, "the emit queued with the write");
        let payload: serde_json::Value = serde_json::from_str(&rows[0].payload_json).unwrap();
        let stamp: serde_json::Value = serde_json::from_str(
            payload["data"]["actor"]
                .as_str()
                .expect("actor rides as its stamp string"),
        )
        .expect("the stored actor stamp stays valid JSON");
        assert_eq!(stamp["agent"]["agent_id"], agent_id);
    }

    // (9605 turn-2 F3) the footer marker inside the DATA itself (a
    // title or actor spelling it literally) must not break the
    // decoder: the footer is the body's final framed line, so the
    // whole metadata object round-trips.
    #[test]
    fn footer_marker_inside_title_and_actor_still_round_trips() {
        let data = serde_json::json!({
            "item_ref": "a/b:items:7",
            "title": "literal braind-outbox-data: example",
            "actor": "someone braind-outbox-data: someone-else"
        });
        let body = encode_outbox_body(
            "plan item done — braind-outbox-data: not a footer mid-body",
            &data,
        );
        assert_eq!(parse_outbox_data(&body), Some(data));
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

    // ── E4 (item 34): rate caps, archive window, resync ─────────────────

    fn e4_t0() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-06-01T00:00:00+00:00")
            .unwrap()
            .with_timezone(&Utc)
    }

    fn e4_id(n: u128) -> String {
        ulid::Ulid::from(n).to_string()
    }

    // (a) the 301st event inside the burst minute refuses with the named
    // capacity error; state writes in the same partition are untouched;
    // the window slides (an event at t+61s lands) and the sustained
    // 60/min average over 10 minutes still caps a second burst.
    #[test]
    fn e4_burst_and_sustained_caps_refuse_without_touching_ledger() {
        let caps = BusCaps::default();
        assert_eq!(
            (
                caps.rate_per_min,
                caps.burst,
                caps.live_max_events,
                caps.live_days,
                caps.max_body_bytes
            ),
            (60, 300, 100_000, 90, EVENT_BODY_MAX),
            "frozen E4 defaults"
        );
        let (_d, p) = partition();
        let t0 = e4_t0();
        for i in 0..300u128 {
            p.bus()
                .append_with_caps(
                    &NewEvent::new(e4_id(i + 1), EventClass::Chat, "m"),
                    &caps,
                    t0,
                )
                .unwrap();
        }
        let err = p
            .bus()
            .append_with_caps(
                &NewEvent::new(e4_id(301), EventClass::Chat, "one too many"),
                &caps,
                t0,
            )
            .unwrap_err();
        assert!(
            matches!(err, StoreError::BusRateLimited { .. }),
            "301st in the burst minute: {err}"
        );
        assert_eq!(
            p.bus().count().unwrap(),
            300,
            "the refused append wrote nothing"
        );
        // State writes win: the ledger in the same partition is unaffected.
        let item = p
            .ledger()
            .add(
                &NewItem {
                    item_type: "task".into(),
                    title: "still works".into(),
                    ..Default::default()
                },
                "test",
            )
            .unwrap();
        assert_eq!(p.ledger().get(item.id).unwrap().item.id, item.id);
        // The burst window slides: at t+61s a new event lands.
        let t61 = t0 + chrono::Duration::seconds(61);
        p.bus()
            .append_with_caps(
                &NewEvent::new(e4_id(302), EventClass::Chat, "m"),
                &caps,
                t61,
            )
            .unwrap();
        // Sustained: fill the 10-minute average (60/min * 10 = 600).
        for i in 0..299u128 {
            p.bus()
                .append_with_caps(
                    &NewEvent::new(e4_id(303 + i), EventClass::Chat, "m"),
                    &caps,
                    t61,
                )
                .unwrap();
        }
        // At t+122s the last-60s window is empty, but 600 events sit in
        // the last 10 minutes: the sustained cap refuses.
        let err = p
            .bus()
            .append_with_caps(
                &NewEvent::new(e4_id(10_001), EventClass::Chat, "sustained"),
                &caps,
                t0 + chrono::Duration::seconds(122),
            )
            .unwrap_err();
        assert!(matches!(err, StoreError::BusRateLimited { .. }), "{err}");
        // Once the first burst leaves the 10-minute window, ingest resumes.
        p.bus()
            .append_with_caps(
                &NewEvent::new(e4_id(10_002), EventClass::Chat, "resumed"),
                &caps,
                t0 + chrono::Duration::seconds(601),
            )
            .unwrap();

        // The sustained-rate shape: 60 events over a minute, the 61st at
        // t+61s succeeds under the injected clock.
        let (_d2, p2) = partition();
        for i in 0..60u128 {
            p2.bus()
                .append_with_caps(
                    &NewEvent::new(e4_id(i + 1), EventClass::Chat, "m"),
                    &caps,
                    t0 + chrono::Duration::seconds(i as i64),
                )
                .unwrap();
        }
        p2.bus()
            .append_with_caps(&NewEvent::new(e4_id(61), EventClass::Chat, "m"), &caps, t61)
            .unwrap();
        // A duplicate (idempotent re-append) returns the original even
        // though a fresh event at the same instant could be refused.
        let again = p
            .bus()
            .append_with_caps(&NewEvent::new(e4_id(1), EventClass::Chat, "dup"), &caps, t0)
            .unwrap();
        assert_eq!(again.event_id, e4_id(1));
    }

    // (9605 turn-3 F3) delayed deliveries are charged to the
    // ADMISSION window, never their source timestamp: two events
    // carrying a two-hour-old `created_at` under burst=1 (the
    // publisher's shape — source time on the event, delivery time
    // as the admission clock). The first publishes, keeping its
    // source time and dedupe key; the second is refused inside the
    // same admission minute; a duplicate retry of the first
    // consumes no budget; sweeping the first into the archive
    // hands no budget back; the second lands once the window slides.
    // The age half of the live window runs on admission time: an
    // event delivered late gets the full window from the moment it
    // lands in this log, whatever its source timestamp says.
    #[test]
    fn archive_sweep_ages_by_admission_time_not_source_time() {
        let (_d, p) = partition();
        let now = e4_t0();
        let caps = BusCaps::default();
        let mut late = NewEvent::new(e4_id(43), EventClass::Completion, "delivered late");
        late.created_at = Some((now - chrono::Duration::days(91)).to_rfc3339());
        p.bus().append_with_caps(&late, &caps, now).unwrap();
        assert_eq!(p.bus().archive_sweep(now, &caps).unwrap(), 0);
        assert_eq!(p.bus().count().unwrap(), 1);
        let later = now + chrono::Duration::days(91);
        assert_eq!(p.bus().archive_sweep(later, &caps).unwrap(), 1);
    }

    #[test]
    fn delayed_deliveries_consume_admission_budget() {
        let caps = BusCaps {
            burst: 1,
            rate_per_min: 1_000_000,
            ..Default::default()
        };
        let (_d, p) = partition();
        let now = e4_t0();
        let old = (now - chrono::Duration::hours(2)).to_rfc3339();
        let mut first = NewEvent::new(e4_id(41), EventClass::Completion, "old one");
        first.created_at = Some(old.clone());
        first.source_event_id = Some(e4_id(41));
        let stored = p.bus().append_with_caps(&first, &caps, now).unwrap();
        assert_eq!(stored.created_at, old, "the source timestamp is preserved");

        // A duplicate retry returns the original and consumes nothing.
        let again = p.bus().append_with_caps(&first, &caps, now).unwrap();
        assert_eq!(again.event_id, stored.event_id);
        assert_eq!(p.bus().count().unwrap(), 1);

        let mut second = NewEvent::new(e4_id(42), EventClass::Completion, "old two");
        second.created_at = Some(old.clone());
        second.source_event_id = Some(e4_id(42));
        let err = p.bus().append_with_caps(&second, &caps, now).unwrap_err();
        assert!(
            matches!(err, StoreError::BusRateLimited { .. }),
            "the first delayed delivery consumed the burst budget: {err}"
        );
        assert_eq!(p.bus().count().unwrap(), 1, "the refusal wrote nothing");

        // Archiving the admitted event must not refund its budget.
        let sweep_caps = BusCaps {
            live_days: 0,
            ..caps
        };
        let just_after = now + chrono::Duration::seconds(1);
        assert_eq!(p.bus().archive_sweep(just_after, &sweep_caps).unwrap(), 1);
        let err = p.bus().append_with_caps(&second, &caps, now).unwrap_err();
        assert!(
            matches!(err, StoreError::BusRateLimited { .. }),
            "the sweep hands no admission budget back: {err}"
        );

        // Once the admission window slides, the queued delivery lands.
        let landed = p
            .bus()
            .append_with_caps(&second, &caps, now + chrono::Duration::seconds(61))
            .unwrap();
        assert_eq!(landed.created_at, old, "still its source timestamp");
    }

    // (9605 turn-4 F2) clock-sampling order must not defeat the
    // cap: the publisher samples its admission clock BEFORE the
    // target append transaction, so a later-sampled writer can
    // commit first. The earlier-sampled writer's `<= now` window
    // then excludes the already-committed row and both spend the
    // last burst slot. The append transaction must settle its
    // effective admission time against what is already committed
    // (SQLite serializes the inserts; the stamps must be
    // consistent with that order) and stamp the row with it.
    #[test]
    fn reversed_clock_sampling_cannot_double_spend_burst() {
        let caps = BusCaps {
            burst: 1,
            rate_per_min: 1_000_000,
            ..Default::default()
        };
        let (_d, p) = partition();
        let later = e4_t0() + chrono::Duration::milliseconds(2);
        let earlier = e4_t0() + chrono::Duration::milliseconds(1);
        // The later-sampled writer commits first and takes the slot.
        p.bus()
            .append_with_caps(
                &NewEvent::new(e4_id(51), EventClass::Completion, "first in"),
                &caps,
                later,
            )
            .unwrap();
        // The earlier-sampled writer arrives second: the committed
        // row is inside its effective window, so it is refused.
        let second = NewEvent::new(e4_id(52), EventClass::Completion, "second in");
        let err = p
            .bus()
            .append_with_caps(&second, &caps, earlier)
            .unwrap_err();
        assert!(
            matches!(err, StoreError::BusRateLimited { .. }),
            "the last burst slot was already spent in commit order: {err}"
        );
        assert_eq!(p.bus().count().unwrap(), 1, "the refusal wrote nothing");
        // A duplicate of the committed event still dedupes at the
        // earlier clock — a crash retry is not new traffic.
        let again = p
            .bus()
            .append_with_caps(
                &NewEvent::new(e4_id(51), EventClass::Completion, "dup"),
                &caps,
                earlier,
            )
            .unwrap();
        assert_eq!(again.event_id, e4_id(51));
        // Once the window slides past the COMMITTED stamp, the
        // queued writer lands.
        p.bus()
            .append_with_caps(&second, &caps, later + chrono::Duration::seconds(61))
            .unwrap();

        // With a slot to spare, the earlier-sampled writer is
        // admitted — stamped no earlier than the row committed
        // before it, so admission order stays the commit order.
        let caps2 = BusCaps { burst: 2, ..caps };
        let (_d2, p2) = partition();
        p2.bus()
            .append_with_caps(
                &NewEvent::new(e4_id(51), EventClass::Chat, "a"),
                &caps2,
                later,
            )
            .unwrap();
        p2.bus()
            .append_with_caps(
                &NewEvent::new(e4_id(52), EventClass::Chat, "b"),
                &caps2,
                earlier,
            )
            .unwrap();
        let admitted: String = {
            let conn = p2.conn();
            conn.query_row(
                "SELECT admitted_at FROM bus_events WHERE event_id = ?1",
                params![e4_id(52)],
                |r| r.get(0),
            )
            .unwrap()
        };
        assert_eq!(
            admitted,
            later.to_rfc3339(),
            "admission stamps are monotonic in commit order"
        );
    }

    // (9605 turn-5 F1) a future-dated HISTORICAL or LEGACY row must
    // never freeze the live admission clock: settle used to take
    // MAX(COALESCE(admitted_at, created_at)) over live+archive, so
    // one event dated tomorrow (or 9999) raised every later live
    // append's effective clock to that future instant — the burst
    // window at that instant was already spent by the future row
    // itself, refusing live deliveries until wall time caught up,
    // and with a spare slot the live event was itself stamped in
    // the future. Legacy source timestamps (pre-v9 rows recorded
    // no admission) and far-future admission stamps poisoned by an
    // older build must not advance the live clock at all.
    #[test]
    fn future_dated_legacy_rows_cannot_freeze_live_admission() {
        let caps = BusCaps {
            burst: 1,
            rate_per_min: 1_000_000,
            ..Default::default()
        };
        let t0 = e4_t0();
        // Pre-v9 shape: no admitted_at, created_at tomorrow (live)
        // and year 9999 (archived).
        let (_d, p) = partition();
        {
            let conn = p.conn();
            conn.execute(
                "INSERT INTO bus_events (event_id, class, body, created_at) \
                 VALUES (?1, 'chat', 'future legacy', ?2)",
                params![e4_id(61), (t0 + chrono::Duration::days(1)).to_rfc3339()],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO bus_events_archive \
                 (seq, event_id, class, body, created_at, archived_at) \
                 VALUES (1000, ?1, 'chat', 'future archived', \
                         '9999-01-01T00:00:00+00:00', ?2)",
                params![e4_id(62), t0.to_rfc3339()],
            )
            .unwrap();
        }
        // The future rows survive untouched (deferred per-event to
        // their own windows, never dropped to unblock the queue).
        assert_eq!(p.bus().count().unwrap(), 1);
        // The first live delivery lands immediately, stamped at the
        // live clock — not tomorrow, not 9999.
        let first = p
            .bus()
            .append_with_caps(
                &NewEvent::new(e4_id(63), EventClass::Completion, "live one"),
                &caps,
                t0,
            )
            .unwrap();
        assert_eq!(
            first.created_at,
            t0.to_rfc3339(),
            "a timestamp-less live event takes the live clock, never a stored future stamp"
        );
        let admitted: String = {
            let conn = p.conn();
            conn.query_row(
                "SELECT admitted_at FROM bus_events WHERE event_id = ?1",
                params![e4_id(63)],
                |r| r.get(0),
            )
            .unwrap()
        };
        assert_eq!(admitted, t0.to_rfc3339());
        // Across burst-window boundaries (61s, then an hour) live
        // deliveries keep landing — nothing waits for the future.
        for (n, at) in [
            (64u128, t0 + chrono::Duration::seconds(61)),
            (65, t0 + chrono::Duration::seconds(3600)),
        ] {
            let ev = p
                .bus()
                .append_with_caps(
                    &NewEvent::new(e4_id(n), EventClass::Completion, "live"),
                    &caps,
                    at,
                )
                .unwrap();
            assert_eq!(ev.created_at, at.to_rfc3339());
        }

        // An admission stamp poisoned by an older build (admitted_at
        // itself tomorrow) must not advance the clock either.
        let (_d2, p2) = partition();
        {
            let conn = p2.conn();
            conn.execute(
                "INSERT INTO bus_events (event_id, class, body, created_at, admitted_at) \
                 VALUES (?1, 'chat', 'poisoned admission', ?2, ?2)",
                params![e4_id(66), (t0 + chrono::Duration::days(1)).to_rfc3339()],
            )
            .unwrap();
        }
        let ev = p2
            .bus()
            .append_with_caps(
                &NewEvent::new(e4_id(67), EventClass::Completion, "live"),
                &caps,
                t0,
            )
            .unwrap();
        assert_eq!(
            ev.created_at,
            t0.to_rfc3339(),
            "a far-future stored admission never becomes the live clock"
        );
    }

    // (9605 turn-7 F2a) a NEAR-future stored admission (an older
    // build stamped one five minutes ahead) must not stall a
    // healthy target: the settle used to adopt any committed
    // stamp within 600s as this append's clock, so the future
    // row sat inside its own adopted burst window and every
    // retry — even 61s later — was refused until wall time
    // passed the future stamp. A future admission counts only
    // in ITS OWN window, when the live clock reaches it.
    #[test]
    fn near_future_admission_never_stalls_live_retries() {
        let caps = BusCaps {
            burst: 1,
            rate_per_min: 1_000_000,
            ..Default::default()
        };
        let t0 = e4_t0();
        let future = t0 + chrono::Duration::seconds(300);
        let (_d, p) = partition();
        {
            let conn = p.conn();
            conn.execute(
                "INSERT INTO bus_events (event_id, class, body, created_at, admitted_at) \
                 VALUES (?1, 'chat', 'older-build admission', ?2, ?2)",
                params![e4_id(81), future.to_rfc3339()],
            )
            .unwrap();
        }
        // The first live delivery lands immediately, stamped at
        // the live clock — never adopted into the future window.
        let first = p
            .bus()
            .append_with_caps(
                &NewEvent::new(e4_id(82), EventClass::Completion, "live one"),
                &caps,
                t0,
            )
            .unwrap();
        assert_eq!(first.created_at, t0.to_rfc3339());
        // A retry 61s later lands too: the burst window has slid
        // past the live admission, and the future row is not in it.
        let second_at = t0 + chrono::Duration::seconds(61);
        let second = p
            .bus()
            .append_with_caps(
                &NewEvent::new(e4_id(83), EventClass::Completion, "live two"),
                &caps,
                second_at,
            )
            .unwrap();
        assert_eq!(second.created_at, second_at.to_rfc3339());
        // When the live clock reaches the future row's own
        // window, that row's admission spends it like any other.
        let err = p
            .bus()
            .append_with_caps(
                &NewEvent::new(e4_id(84), EventClass::Completion, "too soon"),
                &caps,
                future,
            )
            .unwrap_err();
        assert!(
            matches!(err, StoreError::BusRateLimited { .. }),
            "the future admission counts in its own window: {err}"
        );
        p.bus()
            .append_with_caps(
                &NewEvent::new(e4_id(84), EventClass::Completion, "after"),
                &caps,
                future + chrono::Duration::seconds(61),
            )
            .unwrap();
    }

    // (9605 turn-7 F2b) a FAR-future outlier must not shadow a
    // concurrent admission beneath it: the settle read the
    // global MAX(admitted_at) and discarded it whole when it
    // lay beyond the horizon, so with a day-ahead row present
    // the reversed-sampling pair (.002 commits first, .001
    // second) both spent the one burst slot. The settle must
    // be bounded IN the query, so the concurrent stamp just
    // ahead of the caller's clock is the one found.
    #[test]
    fn far_future_outlier_never_shadows_concurrent_admission() {
        let caps = BusCaps {
            burst: 1,
            rate_per_min: 1_000_000,
            ..Default::default()
        };
        let t0 = e4_t0();
        let later = t0 + chrono::Duration::milliseconds(2);
        let earlier = t0 + chrono::Duration::milliseconds(1);
        let (_d, p) = partition();
        {
            let conn = p.conn();
            conn.execute(
                "INSERT INTO bus_events_archive \
                 (seq, event_id, class, body, created_at, archived_at, admitted_at) \
                 VALUES (1000, ?1, 'chat', 'day-ahead outlier', ?2, ?3, ?2)",
                params![
                    e4_id(91),
                    (t0 + chrono::Duration::days(1)).to_rfc3339(),
                    t0.to_rfc3339()
                ],
            )
            .unwrap();
        }
        // The later-sampled writer commits first and takes the slot.
        p.bus()
            .append_with_caps(
                &NewEvent::new(e4_id(92), EventClass::Completion, "first in"),
                &caps,
                later,
            )
            .unwrap();
        // The earlier-sampled writer must still see it, outlier
        // or not: the last burst slot was already spent.
        let err = p
            .bus()
            .append_with_caps(
                &NewEvent::new(e4_id(93), EventClass::Completion, "second in"),
                &caps,
                earlier,
            )
            .unwrap_err();
        assert!(
            matches!(err, StoreError::BusRateLimited { .. }),
            "the outlier shadowed the concurrent admission: {err}"
        );
        assert_eq!(p.bus().count().unwrap(), 1, "the refusal wrote nothing");
    }

    // (9605 turn-7 F2) the production form samples its clock
    // inside the append transaction: a timestamp-less event is
    // stamped with the wall time of its own transaction — not
    // a caller's earlier sample, and never a stored future
    // admission, which stays in its own window and does not
    // refuse this delivery.
    #[test]
    fn production_append_samples_clock_inside_transaction() {
        let caps = BusCaps {
            burst: 1,
            rate_per_min: 1_000_000,
            ..Default::default()
        };
        let (_d, p) = partition();
        {
            let conn = p.conn();
            conn.execute(
                "INSERT INTO bus_events (event_id, class, body, created_at, admitted_at) \
                 VALUES (?1, 'chat', 'future poison', ?2, ?2)",
                params![
                    e4_id(95),
                    (Utc::now() + chrono::Duration::seconds(300)).to_rfc3339()
                ],
            )
            .unwrap();
        }
        let before = Utc::now();
        let ev = p
            .bus()
            .append_with_caps_now(
                &NewEvent::new(e4_id(96), EventClass::Completion, "live"),
                &caps,
            )
            .unwrap();
        let after = Utc::now();
        let stamped = DateTime::parse_from_rfc3339(&ev.created_at)
            .unwrap()
            .with_timezone(&Utc);
        assert!(
            (before..=after).contains(&stamped),
            "stamped at the transaction's wall clock: {stamped} not in [{before}, {after}]"
        );
        let admitted: String = {
            let conn = p.conn();
            conn.query_row(
                "SELECT admitted_at FROM bus_events WHERE event_id = ?1",
                params![e4_id(96)],
                |r| r.get(0),
            )
            .unwrap()
        };
        assert_eq!(admitted, ev.created_at);
    }

    // (9605 turn-8 F2) a stored admission FOUR SECONDS ahead must
    // not free burst capacity early: two genuine admissions sit at
    // the trailing edge of the actual minute (59s and 58s before
    // the append's clock, burst 2). The settle used to adopt the
    // +4s stamp as the effective clock and slide BOTH window
    // bounds to it, so the shifted window counted only the future
    // row and a third delivery landed inside the actual minute.
    // A future stamp frees nothing before its time — on the
    // injectable caller-sample path and on the production
    // in-transaction wall clock alike.
    #[test]
    fn four_second_future_admission_frees_no_burst_capacity() {
        let caps = BusCaps {
            burst: 2,
            rate_per_min: 1_000_000,
            ..Default::default()
        };
        let seed = |p: &Partition, base: DateTime<Utc>| {
            let conn = p.conn();
            for (n, at) in [
                (201u128, base - chrono::Duration::seconds(59)),
                (202, base - chrono::Duration::seconds(58)),
                (203, base + chrono::Duration::seconds(4)),
            ] {
                conn.execute(
                    "INSERT INTO bus_events (event_id, class, body, created_at, admitted_at) \
                     VALUES (?1, 'chat', 'seeded admission', ?2, ?2)",
                    params![e4_id(n), at.to_rfc3339()],
                )
                .unwrap();
            }
        };

        // Injectable sample (the `append_with_caps` shape): the
        // actual minute at `t0` already holds the full burst.
        let t0 = e4_t0();
        let (_d, p) = partition();
        seed(&p, t0);
        let next = NewEvent::new(e4_id(204), EventClass::Completion, "third in the minute");
        let err = p.bus().append_with_caps(&next, &caps, t0).unwrap_err();
        assert!(
            matches!(err, StoreError::BusRateLimited { .. }),
            "the +4s stamp freed the trailing edge early: {err}"
        );
        assert_eq!(p.bus().count().unwrap(), 3, "the refusal wrote nothing");
        // Once the live clock passes every seeded admission's own
        // window, the queued delivery lands.
        p.bus()
            .append_with_caps(&next, &caps, t0 + chrono::Duration::seconds(65))
            .unwrap();

        // Production form: the clock is the in-transaction wall
        // sample, and the same seeded shape refuses identically.
        let (_d2, p2) = partition();
        seed(&p2, Utc::now());
        let err = p2
            .bus()
            .append_with_caps_now(
                &NewEvent::new(e4_id(204), EventClass::Completion, "third in the minute"),
                &caps,
            )
            .unwrap_err();
        assert!(
            matches!(err, StoreError::BusRateLimited { .. }),
            "production append spent freed future capacity: {err}"
        );
        assert_eq!(p2.bus().count().unwrap(), 3, "the refusal wrote nothing");
    }

    // (64a6 turn-1 F5, corrected turn-2 F4) ONE live
    // admission-clock semantics: with burst=1 and ONLY a
    // stored admission four seconds ahead of the append's
    // clock — seeded directly, never committed through this
    // process's live path — the injected-clock path and the
    // production in-transaction wall clock must decide the
    // same way: both DEFER the future row to its own window
    // and admit the live delivery now. (Turn-1 expected both
    // to refuse under the five-second horizon; turn-2 showed
    // timestamp proximity cannot tell this row from a
    // just-committed admission, and the two cases require
    // different decisions — see the turn-2 tests below.)
    #[test]
    fn live_clocks_agree_on_four_second_future_admission() {
        let caps = BusCaps {
            burst: 1,
            rate_per_min: 1_000_000,
            ..Default::default()
        };
        let seed_one = |p: &Partition, at: DateTime<Utc>| {
            let conn = p.conn();
            conn.execute(
                "INSERT INTO bus_events (event_id, class, body, created_at, admitted_at) \
                 VALUES (?1, 'chat', 'seeded admission', ?2, ?2)",
                params![e4_id(211), at.to_rfc3339()],
            )
            .unwrap();
        };

        // Injected clock at t0, stored admission at t0+4s.
        let t0 = e4_t0();
        let (_d, p) = partition();
        seed_one(&p, t0 + chrono::Duration::seconds(4));
        p.bus()
            .append_with_caps(
                &NewEvent::new(e4_id(212), EventClass::Completion, "live now"),
                &caps,
                t0,
            )
            .expect("injected clock defers the isolated +4s row");
        assert_eq!(p.bus().count().unwrap(), 2);

        // Production clock: stored admission four seconds ahead of
        // the wall clock the transaction is about to sample.
        let (_d2, p2) = partition();
        seed_one(&p2, Utc::now() + chrono::Duration::seconds(4));
        p2.bus()
            .append_with_caps_now(
                &NewEvent::new(e4_id(212), EventClass::Completion, "x"),
                &caps,
            )
            .expect("production clock decides the +4s row identically");
        assert_eq!(p2.bus().count().unwrap(), 2);
    }

    // (64a6 turn-1 F5, corrected turn-2 F4) a GENUINE live
    // delivery commits through the append path, then the
    // clock steps BACK one second before the next writer
    // samples it: the committed row sits one second ahead of
    // the stepped-back sample, and it must still spend its
    // burst slot — a backward step never re-spends the last
    // slot. The genuine commit goes through `append_with_caps`
    // itself (a directly seeded row is indistinguishable from
    // a pre-existing future row and defers — turn-2 above);
    // the production form is the same `Live` clock with its
    // sample taken in-transaction, so its just-committed
    // admission is tracked identically and also refuses.
    #[test]
    fn backward_clock_step_never_respends_the_last_burst_slot() {
        let caps = BusCaps {
            burst: 1,
            rate_per_min: 1_000_000,
            ..Default::default()
        };

        // Production path: a genuine commit, then the next
        // production writer at the (stepped-back) wall clock.
        // The committed row is tracked, so it spends the slot
        // whatever the wall sample says.
        let (_d, p) = partition();
        p.bus()
            .append_with_caps_now(
                &NewEvent::new(e4_id(221), EventClass::Completion, "genuine"),
                &caps,
            )
            .unwrap();
        let err = p
            .bus()
            .append_with_caps_now(
                &NewEvent::new(e4_id(222), EventClass::Completion, "x"),
                &caps,
            )
            .unwrap_err();
        assert!(
            matches!(err, StoreError::BusRateLimited { .. }),
            "the committed admission must spend its slot: {err}"
        );
        assert_eq!(p.bus().count().unwrap(), 1, "the refusal wrote nothing");

        // Injected path at the stepped-back sample (genuine
        // commit at t0+1s, next writer samples t0): identical.
        let t0 = e4_t0();
        let (_d2, p2) = partition();
        p2.bus()
            .append_with_caps(
                &NewEvent::new(e4_id(221), EventClass::Completion, "genuine"),
                &caps,
                t0 + chrono::Duration::seconds(1),
            )
            .unwrap();
        let err = p2
            .bus()
            .append_with_caps(
                &NewEvent::new(e4_id(222), EventClass::Completion, "x"),
                &caps,
                t0,
            )
            .unwrap_err();
        assert!(
            matches!(err, StoreError::BusRateLimited { .. }),
            "injected clock must agree across the step: {err}"
        );
        assert_eq!(p2.bus().count().unwrap(), 1, "the refusal wrote nothing");
    }

    // (64a6 turn-2 F4a) an ISOLATED stored admission four
    // seconds ahead (seeded directly — no live append in this
    // process ever committed it) is a future row, not spent
    // capacity: it defers to its own window and must not stall
    // a live delivery now. The five-second settle horizon
    // counted it and refused.
    #[test]
    fn isolated_future_row_defers_without_stalling() {
        let caps = BusCaps {
            burst: 1,
            rate_per_min: 1_000_000,
            ..Default::default()
        };
        let t0 = e4_t0();
        let (_d, p) = partition();
        {
            let conn = p.conn();
            conn.execute(
                "INSERT INTO bus_events (event_id, class, body, created_at, admitted_at) \
                 VALUES (?1, 'chat', 'seeded admission', ?2, ?2)",
                params![e4_id(231), (t0 + chrono::Duration::seconds(4)).to_rfc3339()],
            )
            .unwrap();
        }
        let ev = p
            .bus()
            .append_with_caps(
                &NewEvent::new(e4_id(232), EventClass::Completion, "live now"),
                &caps,
                t0,
            )
            .expect("an isolated +4s row allows delivery now");
        assert_eq!(ev.created_at, t0.to_rfc3339());
        assert_eq!(p.bus().count().unwrap(), 2);
    }

    // (64a6 turn-2 F4b) a GENUINE admission committed through
    // the live append path, then the clock steps BACK six
    // seconds (or any amount): the committed row sits ahead
    // of the next sample, beyond any fixed horizon, and must
    // still consume its burst slot. The five-second lookup
    // counted zero after a six-second step and spent it twice.
    #[test]
    fn genuine_admission_consumes_slot_across_any_backstep() {
        let caps = BusCaps {
            burst: 1,
            rate_per_min: 1_000_000,
            ..Default::default()
        };
        let t0 = e4_t0();
        let (_d, p) = partition();
        p.bus()
            .append_with_caps(
                &NewEvent::new(e4_id(241), EventClass::Completion, "genuine"),
                &caps,
                t0,
            )
            .unwrap();
        for back in [6i64, 3600] {
            let err = p
                .bus()
                .append_with_caps(
                    &NewEvent::new(e4_id(242), EventClass::Completion, "second spend"),
                    &caps,
                    t0 - chrono::Duration::seconds(back),
                )
                .unwrap_err();
            assert!(
                matches!(err, StoreError::BusRateLimited { .. }),
                "a {back}s backstep must not re-spend the slot: {err}"
            );
        }
        assert_eq!(p.bus().count().unwrap(), 1, "the refusals wrote nothing");
        // Forward past the genuine admission's window, delivery resumes.
        p.bus()
            .append_with_caps(
                &NewEvent::new(e4_id(242), EventClass::Completion, "after window"),
                &caps,
                t0 + chrono::Duration::seconds(61),
            )
            .unwrap();
    }

    // (9605 turn-5 F1, the Bus::append shape) an event carrying a
    // future SOURCE timestamp is admitted at the live wall clock
    // sampled inside its append transaction: its created_at is
    // preserved verbatim, but that source time never becomes its
    // admission stamp, and the next timestamp-less live event is
    // dated now — not in the future the earlier event claimed.
    #[test]
    fn future_dated_append_does_not_stamp_future_admission() {
        let (_d, p) = partition();
        let mut future = NewEvent::new(e4_id(71), EventClass::Chat, "from 9999");
        future.created_at = Some("9999-01-01T00:00:00+00:00".into());
        let stored = p.bus().append(&future).unwrap();
        assert_eq!(
            stored.created_at, "9999-01-01T00:00:00+00:00",
            "the source timestamp is preserved"
        );
        let admitted: String = {
            let conn = p.conn();
            conn.query_row(
                "SELECT admitted_at FROM bus_events WHERE event_id = ?1",
                params![e4_id(71)],
                |r| r.get(0),
            )
            .unwrap()
        };
        let admitted_at = DateTime::parse_from_rfc3339(&admitted)
            .unwrap()
            .with_timezone(&Utc);
        assert!(
            admitted_at <= Utc::now(),
            "admission is bounded by the wall clock, got {admitted}"
        );
        let next = p
            .bus()
            .append(&NewEvent::new(e4_id(72), EventClass::Chat, "live"))
            .unwrap();
        let next_at = DateTime::parse_from_rfc3339(&next.created_at)
            .unwrap()
            .with_timezone(&Utc);
        assert!(
            next_at <= Utc::now(),
            "the next live event is dated now, not 9999: {}",
            next.created_at
        );
    }

    // (b) sweep at the frozen window: 100k+5 events plus one 91-day-old
    // event inside the count window. Exactly the overflowed AND the aged
    // rows move; ids/seq/tags/acks survive; nothing is deleted.
    #[test]
    fn e4_archive_sweep_moves_overflow_and_aged_preserving_identity() {
        let (_d, p) = partition();
        let now = e4_t0();
        let now_s = now.to_rfc3339();
        let aged_at = (now - chrono::Duration::days(91)).to_rfc3339();
        let aged_id = e4_id(100_006);
        {
            let mut conn = p.conn();
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .unwrap();
            {
                let mut ins = tx
                    .prepare(
                        "INSERT INTO bus_events (event_id, class, body, created_at) \
                         VALUES (?1, 'chat', 'x', ?2)",
                    )
                    .unwrap();
                for i in 1..=100_005u128 {
                    ins.execute(params![e4_id(i), now_s]).unwrap();
                }
                ins.execute(params![aged_id, aged_at]).unwrap();
                let mut tag = tx
                    .prepare("INSERT INTO bus_event_tags (event_id, tag) VALUES (?1, ?2)")
                    .unwrap();
                tag.execute(params![aged_id, "topic/old"]).unwrap();
                tag.execute(params![e4_id(1), "topic/first"]).unwrap();
            }
            tx.commit().unwrap();
        }
        p.bus().ack_read("agent-a", &aged_id).unwrap();
        p.bus().ack_read("agent-a", &e4_id(1)).unwrap();

        let moved = p.bus().archive_sweep(now, &BusCaps::default()).unwrap();
        assert_eq!(moved, 7, "6 count-overflow (seq 1-6) + 1 aged (seq 100006)");
        assert_eq!(p.bus().count().unwrap(), 99_999);
        assert_eq!(
            p.bus().head_seq().unwrap(),
            100_006,
            "head is monotonic across archival"
        );

        let aged = p
            .bus()
            .get(&aged_id)
            .unwrap()
            .expect("Bus::get follows archive");
        assert_eq!(aged.seq, 100_006);
        assert_eq!(aged.tags, ["topic/old"], "tags preserved across the move");
        assert_eq!(aged.archived_at.as_deref(), Some(now_s.as_str()));
        assert_eq!(
            p.bus().acks(&aged_id, "agent-a").unwrap(),
            [AckState::Read],
            "acks preserved across the move"
        );
        let first = p.bus().get(&e4_id(1)).unwrap().unwrap();
        assert_eq!((first.seq, first.archived_at.is_some()), (1, true));
        assert_eq!(first.tags, ["topic/first"]);
        let live = p.bus().get(&e4_id(7)).unwrap().unwrap();
        assert_eq!(
            (live.seq, live.archived_at),
            (7, None),
            "seq 7 is the first live row"
        );
        // The floor is the highest archived seq: the aged row inside the
        // count window makes any earlier replay position resync, never gap.
        assert_eq!(p.bus().window_floor_seq().unwrap(), 100_006);
        // A second sweep moves nothing and deletes nothing.
        assert_eq!(p.bus().archive_sweep(now, &BusCaps::default()).unwrap(), 0);
        assert!(p.bus().get(&aged_id).unwrap().is_some());
    }

    // (c) a cursor before the live window is an explicit resync naming
    // source, your seq, the floor, and the head; the floor itself is the
    // last replayable position, floor-1 is not.
    #[test]
    fn e4_pre_window_cursor_is_an_explicit_resync() {
        let (_d, p) = partition();
        let t0 = e4_t0();
        let caps = BusCaps::default();
        for i in 0..10u128 {
            p.bus()
                .append_with_caps(
                    &NewEvent::new(e4_id(i + 1), EventClass::Chat, "m"),
                    &caps,
                    t0,
                )
                .unwrap();
        }
        let source = BrainName::parse("tester/testhost/space").unwrap();
        let at =
            |seq: i64| Cursor::from_positions(BTreeMap::from([(source.clone(), seq)])).unwrap();
        // Ordinary replay inside the window is unaffected.
        let page = p.bus().page_after(&at(0), 3).unwrap();
        assert_eq!(
            page.iter().map(|e| e.event.seq).collect::<Vec<_>>(),
            [1, 2, 3]
        );

        let small = BusCaps {
            live_max_events: 5,
            ..BusCaps::default()
        };
        assert_eq!(p.bus().archive_sweep(t0, &small).unwrap(), 5);
        assert_eq!(p.bus().window_floor_seq().unwrap(), 5);
        assert_eq!(p.bus().head_seq().unwrap(), 10);

        // floor: the last archived seq — the next event is live, replay works.
        let page = p.bus().page_after(&at(5), 10).unwrap();
        assert_eq!(
            page.iter().map(|e| e.event.seq).collect::<Vec<_>>(),
            [6, 7, 8, 9, 10]
        );
        // floor-1: event 5 would be silently skipped — explicit resync instead.
        let err = p.bus().page_after(&at(4), 10).unwrap_err();
        match err {
            StoreError::ResyncRequired {
                source_brain: s,
                your_seq,
                floor_seq,
                head_seq,
            } => {
                assert_eq!(s, "tester/testhost/space");
                assert_eq!((your_seq, floor_seq, head_seq), (4, 5, 10));
            }
            other => panic!("expected ResyncRequired, got {other}"),
        }
        // The head itself replays to an empty page, not a resync.
        assert!(p.bus().page_after(&at(10), 10).unwrap().is_empty());
    }

    // A position past the head is a history discontinuity (the log
    // lost its tail), not "caught up": it refuses, naming both, and
    // the reconciled cursor replays from the surviving head, so an
    // event at a reused seq is delivered.
    #[test]
    fn page_after_a_cursor_ahead_of_the_head_resyncs_to_the_head() {
        let (_d, p) = partition();
        let t0 = e4_t0();
        let caps = BusCaps::default();
        let append = |n: u128| {
            p.bus()
                .append_with_caps(&NewEvent::new(e4_id(n), EventClass::Chat, "m"), &caps, t0)
                .unwrap()
        };
        for n in 1..=10u128 {
            append(n);
        }
        let source = p.bus().canonical_source().unwrap();
        let incarnation = p.bus().source_incarnation().unwrap();
        let ahead = Cursor::new().with_recovery_position(&source, 20, &incarnation);
        match p.bus().page_after(&ahead, 10).unwrap_err() {
            StoreError::ResyncRequired {
                your_seq, head_seq, ..
            } => assert_eq!((your_seq, head_seq), (20, 10)),
            other => panic!("expected ResyncRequired, got {other}"),
        }
        assert_eq!(p.bus().effective_position(&ahead, &[]).unwrap(), 10);
        let recovered = p.bus().reconciled_cursor(&ahead).unwrap();
        assert_eq!(recovered.position(&source), 10);
        assert!(p.bus().page_after(&recovered, 10).unwrap().is_empty());
        append(11);
        let page = p.bus().page_after(&recovered, 10).unwrap();
        assert_eq!(page.iter().map(|e| e.event.seq).collect::<Vec<_>>(), [11]);
    }

    // valid_row_ref already accepts the frozen event spelling — pinned so
    // the E4 "check and extend only if it rejects" stays answered.
    #[test]
    fn e4_valid_row_ref_accepts_events() {
        assert!(crate::knowledge::valid_row_ref(&format!("events:{E1}")));
    }

    // b149 turn-3 F5: preparing a page checks identity conflicts
    // before delivery but establishes NO sent evidence — a caller
    // that discards the page after a failed handoff cannot ack its
    // events. Only slots actually handed off (marked explicitly)
    // validate.
    #[test]
    fn b149t3_discarded_prepared_page_establishes_no_sent_evidence() {
        let (_d, p) = partition();
        let events = append_n(&p, 7000, 1);
        let id = events[0].event_id.clone();
        let mut sent = SentIds::new("sess-a", "agent-a");
        let page =
            merge_pages_for_delivery(vec![p.bus().page_after(&Cursor::new(), 10).unwrap()], &sent)
                .unwrap();
        assert_eq!(page.len(), 1);
        drop(page); // the handoff failed; nothing was delivered
        let ev = p.bus().sourced(&id).unwrap().unwrap();
        let err = Cursor::new()
            .validate_ack(std::slice::from_ref(&ev), &sent)
            .unwrap_err();
        assert!(
            matches!(err, StoreError::UnsentEvent(ref e) if e == &id),
            "{err}"
        );
        // Marking the slot actually handed off is what validates it.
        sent.mark_sent_events(&[ev]).unwrap();
        assert!(Cursor::new()
            .validate_ack(&[p.bus().sourced(&id).unwrap().unwrap()], &sent)
            .is_ok());
    }

    // b149 turn-3 F4 (store half): a session that acked while
    // legacy-unregistered (presented rows under `session:<id>`) and
    // then registered (rows settle under its agent_id) keeps its
    // committed-ack retry and its cross-restart identity seed —
    // while a NEW advance still needs fresh sent evidence and
    // another session still cannot borrow the row.
    #[test]
    fn b149t3_legacy_session_receipt_survives_registration() {
        let (_d, p) = partition();
        let events = append_n(&p, 7100, 2);
        let ids: Vec<&str> = events.iter().map(|e| e.event_id.as_str()).collect();
        let mut legacy = SentIds::new("sess-a", "session:sess-a");
        mark(&mut legacy, &p, &ids);
        let committed = p
            .bus()
            .ack_presented(&Cursor::new(), &[ids[0]], &legacy)
            .unwrap();

        // Registered, restarted, volatile evidence gone.
        let registered = SentIds::new("sess-a", "agent-a");
        let again = p
            .bus()
            .ack_presented(&committed, &[ids[0]], &registered)
            .unwrap();
        assert_eq!(again, committed, "the legacy commit retries as the agent");

        // The identity seed also follows the association.
        let mut seeded = SentIds::new("sess-a", "agent-a");
        p.bus()
            .seed_sent_presented(&committed, &mut seeded)
            .unwrap();
        assert!(
            seeded.slot_for(ids[0]).is_some(),
            "the legacy presented slot seeds the registered identity"
        );

        // New advancement still requires this session's sent evidence.
        let err = p
            .bus()
            .ack_presented(&committed, &[ids[1]], &registered)
            .unwrap_err();
        assert!(matches!(err, StoreError::UnsentEvent(_)), "{err}");

        // Another session/agent cannot borrow the legacy row.
        let other = SentIds::new("sess-b", "agent-b");
        let err = p
            .bus()
            .ack_presented(&committed, &[ids[0]], &other)
            .unwrap_err();
        assert!(matches!(err, StoreError::AckRefused(_)), "{err}");
    }

    // b149 turn-3 F6: `page_after` reads the archive floor and the
    // live page from ONE snapshot. Racing an archive sweep against
    // it may yield the pre-sweep page or the post-sweep resync —
    // never a gapped page that silently skips the archived seq 1.
    #[test]
    fn b149t3_page_after_raced_with_sweep_never_returns_gapped_page() {
        use std::sync::{Arc, Barrier};
        for _ in 0..40 {
            let (_d, p) = partition();
            append_n(&p, 7200, 2);
            let p = Arc::new(p);
            let barrier = Arc::new(Barrier::new(2));
            let caps = BusCaps {
                live_max_events: 1,
                ..BusCaps::default()
            };
            let sweeper = {
                let p = p.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    p.bus().archive_sweep(Utc::now(), &caps).unwrap()
                })
            };
            barrier.wait();
            let outcome = p.bus().page_after(&Cursor::new(), 10);
            sweeper.join().unwrap();
            match outcome {
                Ok(page) => assert_eq!(
                    page.iter().map(|e| e.event.seq).collect::<Vec<_>>(),
                    [1, 2],
                    "a page is the whole pre-sweep page, never gapped"
                ),
                Err(e) => assert!(
                    matches!(e, StoreError::ResyncRequired { .. }),
                    "post-sweep is a resync, got {e}"
                ),
            }
        }
    }

    // Codex 675e turn-3 (items 20/25): a checkpoint position is
    // bound to the source INCARNATION that earned it. The same
    // canonical name over a freshly created partition (a brain
    // recreated after delete) is a new log: delivery and ack
    // restart at seq 0 instead of silently skipping to the old
    // position. The original partition — the one that survives a
    // FAILED delete — keeps honoring the position. A legacy v1
    // blob (no incarnation binding) proves nothing about which
    // log earned it, so it restarts at zero rather than spend.
    #[test]
    fn codex675e_bound_cursor_restarts_on_recreated_source() {
        let (_d1, p1) = partition();
        let events = append_n(&p1, 900, 2);
        let ids: Vec<&str> = events.iter().map(|e| e.event_id.as_str()).collect();
        let src = p1.bus().canonical_source().unwrap();
        let mut sent = SentIds::new("sess-a", "agent-a");
        mark(&mut sent, &p1, &ids);
        let cursor = p1.bus().ack_presented(&Cursor::new(), &ids, &sent).unwrap();
        assert_eq!(cursor.position(&src), 2);
        // The binding rides the opaque blob round-trip.
        let cursor = Cursor::decode(&cursor.encode()).unwrap();
        assert_eq!(cursor.position(&src), 2);
        // The original source (failed-delete survivor) honors it:
        // nothing redelivers, and the ack retry stays idempotent.
        assert!(
            p1.bus().page_after(&cursor, 10).unwrap().is_empty(),
            "the surviving original must not redeliver acked events"
        );
        let retry = p1.bus().ack_presented(&cursor, &ids, &sent).unwrap();
        assert_eq!(retry.position(&src), 2);
        assert_eq!(retry.encode(), cursor.encode());

        // A legacy v1 blob (written before incarnation binding)
        // names NO incarnation, so its position is spendable
        // against none — not even the original source's, whose
        // identity the blob cannot prove (b149 turn-5 F1 / 675e
        // turn-4). It restarts at zero: acked events redeliver
        // (at-least-once), never skip.
        let legacy = Cursor::decode(br#"{"v":1,"pos":{"tester/testhost/space":2}}"#).unwrap();
        // 2f7b turn-2 F5: direct replay of the unproven v1
        // cursor is an explicit Resync (never a silent page
        // from zero); the reconciled recovery cursor restarts
        // at zero, so acked events redeliver, never skip.
        assert!(
            matches!(
                p1.bus().page_after(&legacy, 10).unwrap_err(),
                StoreError::ResyncRequired { .. }
            ),
            "a v1 cursor resyncs on direct replay instead of spending unproven"
        );
        let recovery1 = p1.bus().reconciled_cursor_for(&legacy, &[]).unwrap();
        assert_eq!(
            p1.bus()
                .page_after(&recovery1, 10)
                .unwrap()
                .iter()
                .map(|e| e.event.seq)
                .collect::<Vec<_>>(),
            [1, 2],
            "the recovery cursor restarts the original source at zero"
        );

        // The recreated source: same canonical name, a brand-new
        // partition file. The stale-bound cursor resyncs once;
        // its recovery cursor delivers seq 1, not skip.
        let (_d2, p2) = partition();
        assert_eq!(p2.bus().canonical_source().unwrap(), src);
        let fresh = append_n(&p2, 950, 1);
        assert!(
            matches!(
                p2.bus().page_after(&cursor, 10).unwrap_err(),
                StoreError::ResyncRequired { .. }
            ),
            "a stale-bound cursor resyncs on the recreated source"
        );
        let recovery2 = p2.bus().reconciled_cursor_for(&cursor, &[]).unwrap();
        let page = p2.bus().page_after(&recovery2, 10).unwrap();
        assert_eq!(
            page.iter().map(|e| e.event.seq).collect::<Vec<_>>(),
            [fresh[0].seq],
            "a recreated source delivers from seq 1, never skips"
        );
        // And acking it against the old checkpoint advances the
        // NEW log from zero (fresh volatile evidence, as after a
        // restart + redelivery).
        let fresh_ids: Vec<&str> = fresh.iter().map(|e| e.event_id.as_str()).collect();
        let mut sent2 = SentIds::new("sess-a", "agent-a");
        mark(&mut sent2, &p2, &fresh_ids);
        let next = p2.bus().ack_presented(&cursor, &fresh_ids, &sent2).unwrap();
        assert_eq!(next.position(&src), fresh[0].seq);
        assert!(
            p2.bus().page_after(&next, 10).unwrap().is_empty(),
            "the rebound checkpoint stands on the new log"
        );
    }

    // b149 turn-4 F2 (store half): `page_after_matching` resyncs
    // only when an archived event in the pre-window gap is
    // itself eligible for this subscriber. An all-ineligible
    // archive yields the live page (holes included: live rows
    // before the floor still replay in order); plain
    // `page_after` keeps refusing for every pre-window cursor.
    #[test]
    fn b149t4_page_after_matching_skips_only_ineligible_archive() {
        let (_d, p) = partition();
        let t0 = e4_t0();
        let caps = BusCaps::default();
        // seq 1 untagged, seq 2 tagged wanted/topic, seq 3..=4 live.
        p.bus()
            .append_with_caps(&NewEvent::new(e4_id(1), EventClass::Chat, "m"), &caps, t0)
            .unwrap();
        let mut tagged = NewEvent::new(e4_id(2), EventClass::Chat, "m");
        tagged.tags = vec!["wanted/topic".into()];
        p.bus().append_with_caps(&tagged, &caps, t0).unwrap();
        for i in 3..=4u128 {
            p.bus()
                .append_with_caps(&NewEvent::new(e4_id(i), EventClass::Chat, "m"), &caps, t0)
                .unwrap();
        }
        archive(&p, &e4_id(1));
        archive(&p, &e4_id(2));
        assert_eq!(p.bus().window_floor_seq().unwrap(), 2);
        let cursor = Cursor::new();
        // Unfiltered paging: still the explicit resync.
        assert!(matches!(
            p.bus().page_after(&cursor, 10).unwrap_err(),
            StoreError::ResyncRequired { .. }
        ));
        // A subscriber eligible for nothing archived gets the live page.
        let page = p
            .bus()
            .page_after_matching(&cursor, 10, &|_| false)
            .unwrap();
        assert_eq!(page.iter().map(|e| e.event.seq).collect::<Vec<_>>(), [3, 4]);
        // A subscriber whose predicate the archived tagged event
        // satisfies (same tag rule as live filtering) resyncs.
        let spec = NameSpec::parse("wanted/").unwrap();
        let err = p
            .bus()
            .page_after_matching(&cursor, 10, &|ev| ev.matches(&spec))
            .unwrap_err();
        assert!(matches!(err, StoreError::ResyncRequired { .. }), "{err}");
        // At the floor the predicate is irrelevant: normal replay.
        let source = BrainName::parse("tester/testhost/space").unwrap();
        let at_floor = Cursor::from_positions(BTreeMap::from([(source, 2)])).unwrap();
        let page = p
            .bus()
            .page_after_matching(&at_floor, 10, &|_| true)
            .unwrap();
        assert_eq!(page.iter().map(|e| e.event.seq).collect::<Vec<_>>(), [3, 4]);
    }

    // b149 turn-5 F1 / 675e turn-4 (items 25/20): a pre-upgrade v1
    // checkpoint at seq 2 whose source is deleted and recreated
    // before the session acks again must not ask the fresh log
    // for seq > 2. The legacy position names no incarnation, so
    // delivery restarts at zero (seq 1 IS delivered) and an ack
    // settles the new log from zero; an ack that tries to spend
    // the legacy position by naming only seq 2 refuses as a gap.
    #[test]
    fn b149t5_legacy_v1_cursor_never_skips_recreated_source() {
        let legacy = Cursor::decode(br#"{"v":1,"pos":{"tester/testhost/space":2}}"#).unwrap();
        // The recreated source: fresh log, one event at seq 1.
        let (_d2, p2) = partition();
        let fresh = append_n(&p2, 951, 1);
        // 2f7b turn-2 F5: the retired v1 cursor resyncs once
        // on direct replay; its recovery cursor delivers.
        assert!(matches!(
            p2.bus().page_after(&legacy, 10).unwrap_err(),
            StoreError::ResyncRequired { .. }
        ));
        let recovery = p2.bus().reconciled_cursor_for(&legacy, &[]).unwrap();
        let page = p2.bus().page_after(&recovery, 10).unwrap();
        assert_eq!(
            page.iter().map(|e| e.event.seq).collect::<Vec<_>>(),
            [fresh[0].seq],
            "the recreated log's seq 1 delivers to a legacy cursor, never skips"
        );
        // Acking it against the legacy checkpoint settles the NEW
        // log from zero and binds the checkpoint to it.
        let fresh_ids: Vec<&str> = fresh.iter().map(|e| e.event_id.as_str()).collect();
        let mut sent2 = SentIds::new("sess-a", "agent-a");
        mark(&mut sent2, &p2, &fresh_ids);
        let next = p2.bus().ack_presented(&legacy, &fresh_ids, &sent2).unwrap();
        let src = p2.bus().canonical_source().unwrap();
        assert_eq!(next.position(&src), fresh[0].seq);
        assert_eq!(
            next.incarnation(&src),
            Some(p2.bus().source_incarnation().unwrap().as_str()),
            "the settled checkpoint binds to the live incarnation"
        );
        assert!(p2.bus().page_after(&next, 10).unwrap().is_empty());

        // Against a two-event log, acking ONLY seq 2 over the
        // legacy position is a gap from the spendable base (0),
        // never a silent settle of an unseen seq 1.
        let (_d1, p1) = partition();
        let evs = append_n(&p1, 952, 2);
        let ids: Vec<&str> = evs.iter().map(|e| e.event_id.as_str()).collect();
        let mut sent = SentIds::new("sess-a", "agent-a");
        mark(&mut sent, &p1, &ids);
        let err = p1
            .bus()
            .ack_presented(&legacy, &ids[1..], &sent)
            .unwrap_err();
        assert!(
            matches!(err, StoreError::AckGap { expected: 1, .. }),
            "legacy ack of seq 2 alone gaps from zero, got {err}"
        );
        // The redelivered run acks contiguously and binds.
        let next = p1.bus().ack_presented(&legacy, &ids, &sent).unwrap();
        assert_eq!(next.position(&src), 2);
        assert!(p1.bus().page_after(&next, 10).unwrap().is_empty());
    }

    // b149 turn-5 F5 (item 25): `validate_ack_reconciled` must
    // refuse a reconciliation that erases or lowers sources the
    // ack does not touch. An empty ack over an empty reconciled
    // cursor may not mint a token that persists an empty cursor
    // over a nonempty checkpoint, and acking A may not remove B.
    #[test]
    fn b149t5_reconciled_ack_cannot_erase_untouched_positions() {
        let a = "tester/testhost/alpha";
        let b = "tester/testhost/beta";
        let stored = Cursor::from_positions(BTreeMap::from([
            (BrainName::parse(a).unwrap(), 2),
            (BrainName::parse(b).unwrap(), 3),
        ]))
        .unwrap();
        let mut sent = SentIds::new("sess-a", "agent-a");
        // Empty ack, empty reconciliation (2f7b t1 F4): the
        // token preserves the original cursor exactly, so it
        // persists `stored` — never an empty cursor over a
        // nonempty checkpoint.
        let empty = stored
            .validate_ack_reconciled(&Cursor::new(), &[], &sent)
            .unwrap();
        assert_eq!(
            empty.next_cursor(),
            &stored,
            "empty reconciliation cannot erase a nonempty checkpoint"
        );
        // Ack A's seq 3 while the reconciliation silently drops B.
        let a3 = sourced(a, 3, 9901, &[]);
        sent.mark_sent_events(std::slice::from_ref(&a3)).unwrap();
        let dropped_b =
            Cursor::from_positions(BTreeMap::from([(BrainName::parse(a).unwrap(), 2)])).unwrap();
        let err = stored
            .validate_ack_reconciled(&dropped_b, std::slice::from_ref(&a3), &sent)
            .unwrap_err();
        assert!(
            matches!(err, StoreError::AckRefused(_)),
            "acking A cannot erase B, got {err}"
        );
        // Dropping A's own position without an incarnation change
        // (no binding before, none after) refuses too.
        let a1 = sourced(a, 1, 9902, &[]);
        sent.mark_sent_events(std::slice::from_ref(&a1)).unwrap();
        let dropped_a =
            Cursor::from_positions(BTreeMap::from([(BrainName::parse(b).unwrap(), 3)])).unwrap();
        let err = stored
            .validate_ack_reconciled(&dropped_a, std::slice::from_ref(&a1), &sent)
            .unwrap_err();
        assert!(
            matches!(err, StoreError::AckRefused(_)),
            "lowering A without retiring its incarnation refuses, got {err}"
        );
        // The faithful reconciliation (identical) validates, and
        // the token's next cursor keeps B exactly where it was.
        let ok = stored
            .validate_ack_reconciled(&stored, &[a3], &sent)
            .unwrap();
        assert_eq!(ok.next_cursor().position(&BrainName::parse(a).unwrap()), 3);
        assert_eq!(ok.next_cursor().position(&BrainName::parse(b).unwrap()), 3);
        assert_eq!(ok.checkpoint_base(), &stored);
    }

    // b149 turn-5 F6 (item 25): the archived-eligibility probe
    // streams rows and stops at the first match — it may not
    // materialize the whole archived range (bodies included)
    // before testing the first event. A corrupt later row (a
    // non-UTF8 event_id blob) is never read once seq 1 matches.
    #[test]
    fn b149t5_archived_probe_stops_at_first_match() {
        let (_d, p) = partition();
        let t0 = e4_t0();
        let caps = BusCaps::default();
        let mut tagged = NewEvent::new(e4_id(1), EventClass::Chat, "m");
        tagged.tags = vec!["wanted/topic".into()];
        p.bus().append_with_caps(&tagged, &caps, t0).unwrap();
        p.bus()
            .append_with_caps(&NewEvent::new(e4_id(2), EventClass::Chat, "m"), &caps, t0)
            .unwrap();
        p.bus()
            .append_with_caps(&NewEvent::new(e4_id(3), EventClass::Chat, "m"), &caps, t0)
            .unwrap();
        archive(&p, &e4_id(1));
        archive(&p, &e4_id(2));
        // Corrupt the seq-2 archived row's identity beyond UTF-8:
        // reading it into an Event must fail, so any probe that
        // collects the range before matching errors out instead
        // of reporting the seq-1 match.
        let conn = p.conn();
        conn.execute(
            "UPDATE bus_events_archive SET event_id = X'FFFE' WHERE seq = 2",
            [],
        )
        .unwrap();
        drop(conn);
        let spec = NameSpec::parse("wanted/").unwrap();
        let err = p
            .bus()
            .page_after_matching(&Cursor::new(), 10, &|ev| ev.matches(&spec))
            .unwrap_err();
        assert!(
            matches!(err, StoreError::ResyncRequired { .. }),
            "first archived match resyncs without reading later rows, got {err}"
        );
    }

    /// A log of `n` events of which all but the newest are archived.
    fn archived_log(n: u128, tagged: Option<u128>) -> (tempfile::TempDir, Partition) {
        let (dir, p) = partition();
        let caps = BusCaps {
            burst: 1_000_000,
            rate_per_min: 1_000_000,
            ..BusCaps::default()
        };
        for i in 1..=n {
            let mut ev = NewEvent::new(e4_id(i), EventClass::Chat, "m");
            if tagged == Some(i) {
                ev.tags = vec!["wanted/topic".into()];
            }
            p.bus().append_with_caps(&ev, &caps, e4_t0()).unwrap();
        }
        let keep_one = BusCaps {
            live_max_events: 1,
            ..caps
        };
        p.bus().archive_sweep(e4_t0(), &keep_one).unwrap();
        (dir, p)
    }

    /// The SELECTs `probe` prepares on the partition's connection:
    /// every query that is not reused is counted once per run.
    fn selects(p: &Partition, probe: impl FnOnce()) -> usize {
        use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
        let seen = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = seen.clone();
        p.conn()
            .authorizer(Some(move |ctx: AuthContext<'_>| {
                if matches!(ctx.action, AuthAction::Select) {
                    counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
                Authorization::Allow
            }))
            .unwrap();
        probe();
        p.conn()
            .authorizer(None::<fn(AuthContext<'_>) -> Authorization>)
            .unwrap();
        seen.load(std::sync::atomic::Ordering::SeqCst)
    }

    // What one probe proved is not read again, and it stops short of
    // a live row: archived later, that row is still examined.
    #[test]
    fn archived_probe_resumes_above_what_it_proved() {
        let (_d, p) = archived_log(2 * PROBE_CHUNK as u128 + 100, None);
        let head = p.bus().head_seq().unwrap();
        let mut clear = None;
        let probe = |clear: &mut Option<ClearArchive>| {
            selects(&p, || {
                p.bus()
                    .page_after_matching_for(&Cursor::new(), 10, &|_| false, &[], clear)
                    .unwrap();
            })
        };
        let first = probe(&mut clear);
        assert_eq!(
            clear,
            Some(ClearArchive {
                after: 0,
                through: head - 1
            })
        );
        assert_eq!(probe(&mut clear), first - 3, "no chunk is read again");

        let (_d, p) = partition();
        let caps = BusCaps::default();
        for i in 1..=3u128 {
            let mut ev = NewEvent::new(e4_id(i), EventClass::Chat, "m");
            if i == 1 {
                ev.tags = vec!["wanted/topic".into()];
            }
            p.bus().append_with_caps(&ev, &caps, e4_t0()).unwrap();
        }
        archive(&p, &e4_id(2));
        let spec = NameSpec::parse("wanted/").unwrap();
        let wanted = |ev: &SourcedEvent| ev.matches(&spec);
        let mut clear = None;
        p.bus()
            .page_after_matching_for(&Cursor::new(), 10, &wanted, &[], &mut clear)
            .unwrap();
        assert_eq!(clear.map(|c| c.through), Some(0), "seq 1 is live");
        archive(&p, &e4_id(1));
        let err = p
            .bus()
            .page_after_matching_for(&Cursor::new(), 10, &wanted, &[], &mut clear)
            .unwrap_err();
        assert!(matches!(err, StoreError::ResyncRequired { .. }), "{err}");
    }

    // Proving that nothing archived is eligible reads the archive a
    // chunk at a time, through one reused statement, with one tag
    // lookup per chunk: the query count follows the chunks, not the
    // rows.
    #[test]
    fn archived_probe_queries_follow_chunks_not_rows() {
        let probe = |rows: u128| {
            let (_d, p) = archived_log(rows + 1, None);
            selects(&p, || {
                let page = p
                    .bus()
                    .page_after_matching(&Cursor::new(), 10, &|_| false)
                    .unwrap();
                assert_eq!(page.len(), 1, "the live event pages");
            })
        };
        let one_chunk = probe(100);
        assert_eq!(probe(PROBE_CHUNK as u128), one_chunk);
        // Three chunks cost two more tag lookups.
        assert_eq!(probe(2 * PROBE_CHUNK as u128 + 100), one_chunk + 2);
    }

    // A match past the first chunk is found, with its tags.
    #[test]
    fn archived_probe_matches_a_tag_in_a_later_chunk() {
        let deep = 2 * PROBE_CHUNK as u128 + 20;
        let (_d, p) = archived_log(deep + 30, Some(deep));
        let spec = NameSpec::parse("wanted/").unwrap();
        let err = p
            .bus()
            .page_after_matching(&Cursor::new(), 10, &|ev| ev.matches(&spec))
            .unwrap_err();
        assert!(matches!(err, StoreError::ResyncRequired { .. }), "{err}");
    }

    // b149 turn-6 F1 + 675e turn-5 (items 25/20): a legacy v1
    // checkpoint whose source SURVIVES keeps its position. The
    // durable `presented` receipts in the surviving log prove
    // continuity: seeding restores dedup identity at the v1
    // position, and the next seq acks alone (the narrowed-
    // subscription case — seqs 1-2 no longer deliver). The same
    // v1 blob against a recreated log (no receipts) or under a
    // different agent still spends as zero.
    #[test]
    fn b149t6_legacy_v1_surviving_source_spends_with_receipt_proof() {
        let (_d, p) = partition();
        let evs = append_n(&p, 970, 3);
        let ids: Vec<&str> = evs.iter().map(|e| e.event_id.as_str()).collect();
        let src = p.bus().canonical_source().unwrap();
        let mut sent = SentIds::new("sess-a", "agent-a");
        mark(&mut sent, &p, &ids[..2]);
        let committed = p
            .bus()
            .ack_presented(&Cursor::new(), &ids[..2], &sent)
            .unwrap();
        assert_eq!(committed.position(&src), 2);
        // Archive the acked prefix: the receipts join the archive.
        archive(&p, ids[0]);
        archive(&p, ids[1]);
        assert_eq!(p.bus().window_floor_seq().unwrap(), 2);

        let legacy = Cursor::decode(br#"{"v":1,"pos":{"tester/testhost/space":2}}"#).unwrap();
        // Dedup seeding honors the proven position.
        let mut seeded = SentIds::new("sess-a", "agent-a");
        p.bus().seed_sent_presented(&legacy, &mut seeded).unwrap();
        assert!(
            seeded.contains(ids[0]) && seeded.contains(ids[1]),
            "the surviving log's receipts seed identity through seq 2"
        );
        // A different agent has no receipts here: nothing seeds.
        let mut other = SentIds::new("sess-b", "agent-b");
        p.bus().seed_sent_presented(&legacy, &mut other).unwrap();
        assert!(other.is_empty(), "another agent's v1 position is unproven");
        // Paging spends the proven position: seq 3 only, no
        // resync over the archived acked prefix.
        let agents = vec!["agent-a".to_string()];
        let page = p.bus().page_after_for(&legacy, 10, &agents).unwrap();
        assert_eq!(
            page.iter().map(|e| e.event.seq).collect::<Vec<_>>(),
            [3],
            "the proven v1 position replays from seq 3"
        );
        // The narrowed-subscription ack: only seq 3 is ever sent
        // now, and it must settle on top of the proven position.
        mark(&mut seeded, &p, &ids[2..]);
        let next = p.bus().ack_presented(&legacy, &ids[2..], &seeded).unwrap();
        assert_eq!(next.position(&src), 3);
        assert_eq!(
            next.incarnation(&src),
            Some(p.bus().source_incarnation().unwrap().as_str()),
            "the proven v1 position binds to the surviving incarnation"
        );
        // A recreated log holds no receipts: the same blob spends
        // as zero there (turn-5 behavior preserved).
        let (_d2, p2) = partition();
        let fresh = append_n(&p2, 971, 2);
        let fresh_ids: Vec<&str> = fresh.iter().map(|e| e.event_id.as_str()).collect();
        let mut seeded2 = SentIds::new("sess-a", "agent-a");
        p2.bus().seed_sent_presented(&legacy, &mut seeded2).unwrap();
        assert!(seeded2.is_empty(), "a recreated log proves nothing");
        mark(&mut seeded2, &p2, &fresh_ids);
        let err = p2
            .bus()
            .ack_presented(&legacy, &fresh_ids[1..], &seeded2)
            .unwrap_err();
        assert!(
            matches!(err, StoreError::AckGap { expected: 1, .. }),
            "unproven v1 ack of seq 2 alone still gaps from zero, got {err}"
        );
    }

    // b149 turn-6 F4 (item 25): a reconciliation that carries a
    // CHANGED binding for B while dropping B's position may not
    // mint a token for an ack that never touches B — neither an
    // empty ack nor an A-only ack. Positions and bindings
    // outside the ack's source set remain identical.
    #[test]
    fn b149t6_reconciled_ack_changed_binding_cannot_erase_absent_source() {
        let a = "tester/testhost/alpha";
        let b = "tester/testhost/beta";
        let stored = Cursor::from_positions(BTreeMap::from([
            (BrainName::parse(a).unwrap(), 2),
            (BrainName::parse(b).unwrap(), 3),
        ]))
        .unwrap();
        // B's position dropped, B rebound to a replacement
        // incarnation; A rides verbatim.
        let reconciled = Cursor::decode(
            br#"{"v":2,"pos":{"tester/testhost/alpha":2},"inc":{"tester/testhost/beta":"replacement-inc"}}"#,
        )
        .unwrap();
        let mut sent = SentIds::new("sess-a", "agent-a");
        // 2f7b t1 F4: an empty ack preserves the original
        // cursor exactly instead of refusing — B is not erased,
        // because the token publishes `stored` verbatim.
        let empty = stored
            .validate_ack_reconciled(&reconciled, &[], &sent)
            .unwrap();
        assert_eq!(
            empty.next_cursor(),
            &stored,
            "an empty ack cannot erase B via a changed binding"
        );
        let a3 = sourced(a, 3, 9903, &[]);
        sent.mark_sent_events(std::slice::from_ref(&a3)).unwrap();
        let err = stored
            .validate_ack_reconciled(&reconciled, &[a3], &sent)
            .unwrap_err();
        assert!(
            matches!(err, StoreError::AckRefused(_)),
            "an A-only ack cannot erase B via a changed binding, got {err}"
        );
    }

    // b149 turn-7 F6 (item 25): the frozen v1 wire shape has no
    // `inc` field at all — an EMPTY v2-only field in a v1 blob
    // refuses, exactly like a non-empty one, instead of decoding
    // and silently re-encoding without it.
    #[test]
    fn b149t7_v1_blob_rejects_empty_inc_field() {
        let err = Cursor::decode(br#"{"v":1,"pos":{},"inc":{}}"#).unwrap_err();
        assert!(
            matches!(err, StoreError::InvalidCursor(_)),
            "a v1 blob carrying an empty inc field refuses, got {err}"
        );
        let err =
            Cursor::decode(br#"{"v":1,"pos":{"tester/testhost/space":2},"inc":{}}"#).unwrap_err();
        assert!(
            matches!(err, StoreError::InvalidCursor(_)),
            "a v1 blob with positions and an empty inc field refuses, got {err}"
        );
        // The pure v1 and v2 shapes still decode.
        Cursor::decode(br#"{"v":1,"pos":{}}"#).unwrap();
        Cursor::decode(br#"{"v":2,"pos":{},"inc":{}}"#).unwrap();
    }

    // b149 turn-7 F5 (item 25): an EMPTY single-source ack names
    // no events, so it is a no-op for positions — it may not
    // reconcile a checkpoint bound to a retired incarnation and
    // return it with the position erased.
    #[test]
    fn b149t7_empty_ack_presented_preserves_retired_checkpoint() {
        // Earn a bound checkpoint at seq 2 against one log.
        let (_d1, p1) = partition();
        let evs = append_n(&p1, 960, 2);
        let ids: Vec<&str> = evs.iter().map(|e| e.event_id.as_str()).collect();
        let mut sent = SentIds::new("sess-a", "agent-a");
        mark(&mut sent, &p1, &ids);
        let bound = p1.bus().ack_presented(&Cursor::new(), &ids, &sent).unwrap();
        let src = p1.bus().canonical_source().unwrap();
        assert_eq!(bound.position(&src), 2);
        // The replacement log under the same name: an empty ack
        // against it returns the checkpoint byte-for-byte.
        let (_d2, p2) = partition();
        append_n(&p2, 961, 1);
        let out = p2.bus().ack_presented(&bound, &[], &sent).unwrap();
        assert_eq!(out, bound, "an empty ack returns the original cursor");
        assert_eq!(
            out.encode(),
            bound.encode(),
            "an empty ack preserves the checkpoint bytes"
        );
    }

    // b149 turn-7 F4 (item 25): legacy reconciliation proven by
    // agent T's receipt may not validate agent S's advance.
    // Reconciling a v1 A=2 checkpoint with T's keys preserves
    // the position, but a token validated with S's evidence
    // must refuse at settlement preflight — S holds no receipt
    // at the predecessor — while T's own token verifies.
    #[test]
    fn b149t7_foreign_receipt_cannot_validate_legacy_advance() {
        let (_d, p) = partition();
        let evs = append_n(&p, 962, 3);
        let ids: Vec<&str> = evs.iter().map(|e| e.event_id.as_str()).collect();
        // T earns seqs 1-2 in this log.
        let mut sent_t = SentIds::new("sess-t", "agent-t");
        mark(&mut sent_t, &p, &ids[..2]);
        p.bus()
            .ack_presented(&Cursor::new(), &ids[..2], &sent_t)
            .unwrap();
        // A legacy v1 checkpoint at 2, reconciled with T's keys.
        let legacy = Cursor::decode(br#"{"v":1,"pos":{"tester/testhost/space":2}}"#).unwrap();
        let reconciled = p
            .bus()
            .reconciled_cursor_for(&legacy, &["agent-t".to_string()])
            .unwrap();
        let src = p.bus().canonical_source().unwrap();
        assert_eq!(reconciled.position(&src), 2, "T's receipt preserves 2");

        // S was sent only seq 3; validating over the T-proven
        // reconciliation must not let S settle it.
        let seq3 = p.bus().sourced(ids[2]).unwrap().unwrap();
        let mut sent_s = SentIds::new("sess-s", "agent-s");
        sent_s
            .mark_sent_events(std::slice::from_ref(&seq3))
            .unwrap();
        let token_s = legacy
            .validate_ack_reconciled(&reconciled, std::slice::from_ref(&seq3), &sent_s)
            .unwrap();
        let err = p.bus().verify_presented(&token_s).unwrap_err();
        assert!(
            matches!(err, StoreError::AckRefused(_)),
            "S cannot settle on T's legacy proof, got {err}"
        );
        assert!(p.bus().record_presented(&token_s).is_err());
        assert!(
            p.bus().acks(ids[2], "agent-s").unwrap().is_empty(),
            "no presented row lands for S"
        );
        // The direct validate_ack route over the foreign-proven
        // cursor refuses the same way.
        let token_s2 = reconciled
            .validate_ack(std::slice::from_ref(&seq3), &sent_s)
            .unwrap();
        assert!(
            p.bus().verify_presented(&token_s2).is_err(),
            "validate_ack over a T-proven cursor cannot settle for S"
        );

        // T's own evidence validates its own advance.
        sent_t
            .mark_sent_events(std::slice::from_ref(&seq3))
            .unwrap();
        let token_t = legacy
            .validate_ack_reconciled(&reconciled, &[seq3], &sent_t)
            .unwrap();
        p.bus().verify_presented(&token_t).unwrap();
        p.bus().record_presented(&token_t).unwrap();
        assert_eq!(
            p.bus().acks(ids[2], "agent-t").unwrap(),
            vec![AckState::Presented]
        );
    }

    // b149 turn-8 F3 (item 25): multi-source preflight must
    // refuse a partition already known unwritable BEFORE any
    // source writes a receipt. With B poisoned up front, the
    // verify-all-then-settle protocol stops at preflight and
    // A gains no presented row.
    #[test]
    fn b149t8_verify_presented_refuses_poisoned_partition() {
        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();
        let alpha = named_partition(&dir_a, "team/alpha");
        let beta = named_partition(&dir_b, "team/beta");
        let a = append_n(&alpha, 980, 1);
        let b = append_n(&beta, 990, 1);
        let a1 = alpha.bus().sourced(&a[0].event_id).unwrap().unwrap();
        let b1 = beta.bus().sourced(&b[0].event_id).unwrap().unwrap();
        let mut sent = SentIds::new("sess-a", "agent-a");
        sent.mark_sent_events(&[a1.clone(), b1.clone()]).unwrap();
        let validated = Cursor::new().validate_ack(&[a1, b1], &sent).unwrap();

        beta.poison();
        alpha.bus().verify_presented(&validated).unwrap();
        let err = beta.bus().verify_presented(&validated).unwrap_err();
        assert!(
            matches!(err, StoreError::Poisoned(_)),
            "preflight refuses the poisoned source, got {err}"
        );
        // The protocol settles nothing after a failed preflight.
        assert!(
            alpha
                .bus()
                .acks(&a[0].event_id, "agent-a")
                .unwrap()
                .is_empty(),
            "the first source has no receipt after the refused preflight"
        );
    }

    // b149 turn-8 F4 (item 25): serializing a reconciled cursor
    // must not discard its pending legacy-proof check. T's
    // reconciled A=2 cursor round-trips through encode/decode,
    // and S still cannot settle A3 on T's receipt, while T can.
    #[test]
    fn b149t8_reconciled_cursor_proof_survives_encode_decode() {
        let (_d, p) = partition();
        let evs = append_n(&p, 985, 3);
        let ids: Vec<&str> = evs.iter().map(|e| e.event_id.as_str()).collect();
        let mut sent_t = SentIds::new("sess-t", "agent-t");
        mark(&mut sent_t, &p, &ids[..2]);
        p.bus()
            .ack_presented(&Cursor::new(), &ids[..2], &sent_t)
            .unwrap();
        let legacy = Cursor::decode(br#"{"v":1,"pos":{"tester/testhost/space":2}}"#).unwrap();
        let reconciled = p
            .bus()
            .reconciled_cursor_for(&legacy, &["agent-t".to_string()])
            .unwrap();

        let roundtripped = Cursor::decode(&reconciled.encode()).unwrap();
        assert_eq!(
            roundtripped, reconciled,
            "encode/decode round-trips the pending legacy-proof check"
        );

        let seq3 = p.bus().sourced(ids[2]).unwrap().unwrap();
        let mut sent_s = SentIds::new("sess-s", "agent-s");
        sent_s
            .mark_sent_events(std::slice::from_ref(&seq3))
            .unwrap();
        let token_s = roundtripped
            .validate_ack(std::slice::from_ref(&seq3), &sent_s)
            .unwrap();
        let err = p.bus().verify_presented(&token_s).unwrap_err();
        assert!(
            matches!(err, StoreError::AckRefused(_)),
            "S cannot settle on T's proof after round-trip, got {err}"
        );
        assert!(p.bus().record_presented(&token_s).is_err());
        assert!(
            p.bus().acks(ids[2], "agent-s").unwrap().is_empty(),
            "no presented row lands for S"
        );

        sent_t
            .mark_sent_events(std::slice::from_ref(&seq3))
            .unwrap();
        let token_t = roundtripped.validate_ack(&[seq3], &sent_t).unwrap();
        p.bus().verify_presented(&token_t).unwrap();
        p.bus().record_presented(&token_t).unwrap();
        assert_eq!(
            p.bus().acks(ids[2], "agent-t").unwrap(),
            vec![AckState::Presented]
        );
    }

    // 2f7b t1 F3: a settlement token bound to a retired
    // incarnation must not settle against a replacement
    // partition with the same canonical name, event id, seq.
    #[test]
    fn rev2f7b_retired_token_cannot_settle_replacement() {
        let (_d1, p1) = partition();
        let (_d2, p2) = partition();
        let evs = append_n(&p1, 710, 1);
        let x = evs[0].event_id.clone();
        p2.bus()
            .append(&NewEvent::new(x.clone(), EventClass::Chat, "replacement"))
            .unwrap();
        assert_ne!(
            p1.bus().source_incarnation().unwrap(),
            p2.bus().source_incarnation().unwrap()
        );
        assert_eq!(
            p1.bus().canonical_source().unwrap(),
            p2.bus().canonical_source().unwrap()
        );
        let x1 = p1.bus().sourced(&x).unwrap().unwrap();
        let mut sent = SentIds::new("sess-a", "agent-a");
        sent.mark_sent_events(std::slice::from_ref(&x1)).unwrap();
        let reconciled_old = p1.bus().reconciled_cursor(&Cursor::new()).unwrap();
        let token = Cursor::new()
            .validate_ack_reconciled(&reconciled_old, &[x1], &sent)
            .unwrap();
        // Control: settles on the log it was bound to.
        p1.bus().verify_presented(&token).unwrap();
        // Replacement: neither preflight nor settlement accepts it.
        assert!(
            p2.bus().verify_presented(&token).is_err(),
            "old token preflight on replacement"
        );
        assert!(
            p2.bus().record_presented(&token).is_err(),
            "old token settle on replacement"
        );
        assert!(
            p2.bus().acks(&x, "agent-a").unwrap().is_empty(),
            "no receipt lands in replacement"
        );
    }

    // 2f7b t1 F4: an empty reconciled ack must preserve the
    // pending legacy_proof check exactly — the ordinary bound
    // cursor at the same position/incarnation may not replace
    // the proof-bearing (v3) cursor and erase the check.
    #[test]
    fn rev2f7b_empty_reconciled_ack_preserves_legacy_proof() {
        let (_d, p) = partition();
        let evs = append_n(&p, 720, 3);
        let ids: Vec<&str> = evs.iter().map(|e| e.event_id.as_str()).collect();
        let mut sent_t = SentIds::new("sess-t", "agent-t");
        mark(&mut sent_t, &p, &ids[..2]);
        let ordinary = p
            .bus()
            .ack_presented(&Cursor::new(), &ids[..2], &sent_t)
            .unwrap();
        let src = p.bus().canonical_source().unwrap();
        assert_eq!(ordinary.position(&src), 2);
        let legacy = Cursor::decode(br#"{"v":1,"pos":{"tester/testhost/space":2}}"#).unwrap();
        let proof_cursor = p
            .bus()
            .reconciled_cursor_for(&legacy, &["agent-t".to_string()])
            .unwrap();
        assert_ne!(
            proof_cursor.encode(),
            ordinary.encode(),
            "proof cursor is v3, ordinary is not"
        );
        // Empty reconciled ack: self=proof, reconciled=ordinary.
        let sent_s = SentIds::new("sess-s", "agent-s");
        let token = proof_cursor
            .validate_ack_reconciled(&ordinary, &[], &sent_s)
            .unwrap();
        assert_eq!(
            token.next_cursor().encode(),
            proof_cursor.encode(),
            "empty ack preserves proof cursor exactly"
        );
        assert_eq!(token.next_cursor(), &proof_cursor);
        // And S still cannot settle seq3 on T's proof.
        let seq3 = p.bus().sourced(ids[2]).unwrap().unwrap();
        let mut sent_s3 = SentIds::new("sess-s", "agent-s");
        sent_s3
            .mark_sent_events(std::slice::from_ref(&seq3))
            .unwrap();
        let token_s = token
            .next_cursor()
            .validate_ack(std::slice::from_ref(&seq3), &sent_s3)
            .unwrap();
        assert!(
            p.bus().verify_presented(&token_s).is_err(),
            "S blocked after empty ack"
        );
        assert!(p.bus().acks(ids[2], "agent-s").unwrap().is_empty());
    }

    // 2f7b t1 F4 (nonempty): reconciled (ordinary) dropping
    // self's pending proof for a TOUCHED source still carries
    // the predecessor check into settlement.
    #[test]
    fn rev2f7b_nonempty_reconciled_ack_carries_self_proof_predecessor() {
        let (_d, p) = partition();
        let evs = append_n(&p, 730, 3);
        let ids: Vec<&str> = evs.iter().map(|e| e.event_id.as_str()).collect();
        let mut sent_t = SentIds::new("sess-t", "agent-t");
        mark(&mut sent_t, &p, &ids[..2]);
        let ordinary = p
            .bus()
            .ack_presented(&Cursor::new(), &ids[..2], &sent_t)
            .unwrap();
        let legacy = Cursor::decode(br#"{"v":1,"pos":{"tester/testhost/space":2}}"#).unwrap();
        let proof_cursor = p
            .bus()
            .reconciled_cursor_for(&legacy, &["agent-t".to_string()])
            .unwrap();
        let seq3 = p.bus().sourced(ids[2]).unwrap().unwrap();
        let mut sent_s = SentIds::new("sess-s", "agent-s");
        sent_s
            .mark_sent_events(std::slice::from_ref(&seq3))
            .unwrap();
        let token_s = proof_cursor
            .validate_ack_reconciled(&ordinary, std::slice::from_ref(&seq3), &sent_s)
            .unwrap();
        assert!(
            p.bus().verify_presented(&token_s).is_err(),
            "self proof predecessor blocks S"
        );
        assert!(p.bus().record_presented(&token_s).is_err());
        assert!(p.bus().acks(ids[2], "agent-s").unwrap().is_empty());
    }

    // 2f7b turn-2 F3: the DIRECT public paths must require
    // incarnation-bound sent evidence too. A token validated
    // from a bare `Cursor::new()` against the OLD log's sent
    // evidence (no reconciliation anywhere) must not settle
    // the same id/seq in a replacement partition, and
    // `replacement.ack_presented` with old `SentIds` must
    // refuse instead of binding itself to the receiving log.
    #[test]
    fn rev2f7bt2_unbound_sent_evidence_cannot_settle_replacement() {
        let (_d1, p1) = partition();
        let (_d2, p2) = partition();
        let evs = append_n(&p1, 740, 1);
        let x = evs[0].event_id.clone();
        p2.bus()
            .append(&NewEvent::new(x.clone(), EventClass::Chat, "replacement"))
            .unwrap();
        let x1 = p1.bus().sourced(&x).unwrap().unwrap();
        let mut sent_old = SentIds::new("sess-a", "agent-a");
        sent_old
            .mark_sent_events(std::slice::from_ref(&x1))
            .unwrap();
        // Direct path 1: validate_ack on an unbound cursor,
        // then record_presented on the replacement.
        let token = Cursor::new()
            .validate_ack(std::slice::from_ref(&x1), &sent_old)
            .unwrap();
        assert!(
            p2.bus().record_presented(&token).is_err(),
            "unbound/replacement token must not settle on replacement"
        );
        assert!(
            p2.bus().acks(&x, "agent-a").unwrap().is_empty(),
            "no receipt in replacement from old evidence (direct token)"
        );
        // Direct path 2: the single-source helper on the
        // replacement with the old sent evidence.
        let acked = p2
            .bus()
            .ack_presented(&Cursor::new(), &[x.as_str()], &sent_old);
        assert!(
            acked.is_err(),
            "ack_presented with old sent evidence must refuse, got {acked:?}"
        );
        assert!(
            p2.bus().acks(&x, "agent-a").unwrap().is_empty(),
            "no receipt in replacement from old evidence (ack_presented)"
        );
        // Control: the same evidence settles on the log that
        // actually delivered it.
        p1.bus().record_presented(&token).unwrap();
        assert_eq!(
            p1.bus().acks(&x, "agent-a").unwrap(),
            vec![AckState::Presented]
        );
    }

    // 2f7b turn-2 F5: direct store replay of a retired v1 (or
    // stale-bound) cursor is an explicit Resync, never a
    // successful page from zero. The reconciled recovery
    // cursor then delivers replacement seq 1, and a surviving
    // source whose receipts prove the v1 position resumes in
    // place through the receipt-keyed path.
    #[test]
    fn rev2f7bt2_direct_page_after_retired_v1_resyncs() {
        let legacy = Cursor::decode(br#"{"v":1,"pos":{"tester/testhost/space":2}}"#).unwrap();
        // Surviving source: agent-a's receipts prove seq 2.
        let (_d1, p1) = partition();
        let evs = append_n(&p1, 750, 2);
        let ids: Vec<&str> = evs.iter().map(|e| e.event_id.as_str()).collect();
        let mut sent = SentIds::new("sess-a", "agent-a");
        mark(&mut sent, &p1, &ids);
        p1.bus().ack_presented(&Cursor::new(), &ids, &sent).unwrap();
        assert!(
            p1.bus()
                .page_after_for(&legacy, 10, &["agent-a".to_string()])
                .unwrap()
                .is_empty(),
            "receipt-proven v1 position resumes in place on the survivor"
        );
        // Replacement source: fresh log, no receipts.
        let (_d2, p2) = partition();
        let fresh = append_n(&p2, 751, 1);
        let err = p2.bus().page_after(&legacy, 10).unwrap_err();
        assert!(
            matches!(err, StoreError::ResyncRequired { .. }),
            "retired v1 cursor resyncs on direct replay, got {err}"
        );
        let err = p2
            .bus()
            .page_after_for(&legacy, 10, &["agent-a".to_string()])
            .unwrap_err();
        assert!(
            matches!(err, StoreError::ResyncRequired { .. }),
            "unproven v1 cursor resyncs even with receipt keys, got {err}"
        );
        // The usable recovery position delivers seq 1.
        let recovery = p2
            .bus()
            .reconciled_cursor_for(&legacy, &["agent-a".to_string()])
            .unwrap();
        let page = p2.bus().page_after(&recovery, 10).unwrap();
        assert_eq!(
            page.iter().map(|e| e.event.seq).collect::<Vec<_>>(),
            [fresh[0].seq],
            "recovery cursor delivers replacement seq 1"
        );
    }

    // ── item 63 (de0a F1/F2/F10): skippable gaps, archive gap probe,
    // incarnation-keyed closeout ────────────────────────────────────

    fn item63_append(p: &Partition, n: u128, tags: &[&str]) -> String {
        let mut ev = NewEvent::new(e4_id(n), EventClass::Chat, "m");
        ev.tags = tags.iter().map(|t| t.to_string()).collect();
        p.bus()
            .append_with_caps(&ev, &BusCaps::default(), e4_t0())
            .unwrap()
            .event_id
    }

    // The ack rule crosses only the slots the caller listed, only
    // between the position and an acked slot; an unlisted hole still
    // refuses and names the first missing slot.
    #[test]
    fn cursor_first_gap_including_max_sequence() {
        let (_d, p) = partition();
        let id = item63_append(&p, 1, &[]);
        let mut event = p.bus().sourced(&id).unwrap().unwrap();
        let source = event.source.clone();
        for base in [1, i64::MAX - 5] {
            let mut cursor = Cursor::new();
            cursor.pos.insert(source.clone(), base);
            for mask in 0..32 {
                let slots: BTreeSet<_> = (1..=5)
                    .filter(|i| mask & (1 << (i - 1)) != 0)
                    .map(|i| base + i)
                    .collect();
                let skip = BTreeMap::from([(source.clone(), slots)]);
                for delta in 0..=5 {
                    event.event.seq = base + delta;
                    let actual = cursor.advance_skipping(std::slice::from_ref(&event), &skip);
                    let gap = (1..delta).find(|i| mask & (1 << (i - 1)) == 0);
                    match (gap, actual) {
                        (None, Ok(next)) => assert_eq!(next.position(&source), base + delta),
                        (Some(i), Err(StoreError::AckGap { expected, .. })) => {
                            assert_eq!(expected, base + i)
                        }
                        other => panic!("unexpected gap result {other:?}"),
                    }
                    assert_eq!(cursor.position(&source), base);
                }
            }
        }
    }

    #[test]
    fn item63_advance_skipping_crosses_only_listed_slots() {
        let (_d, p) = partition();
        let ids: Vec<String> = (1..=4).map(|n| item63_append(&p, n, &[])).collect();
        let slot = |i: usize| p.bus().sourced(&ids[i]).unwrap().unwrap();
        let source = slot(0).source.clone();
        let skip = |seqs: &[i64]| -> SkipSlots {
            BTreeMap::from([(source.clone(), seqs.iter().copied().collect())])
        };
        let cursor = Cursor::new();
        // Acking seq 4 with 1 and 2 skippable but 3 missing: gap at 3.
        match cursor
            .advance_skipping(&[slot(3)], &skip(&[1, 2]))
            .unwrap_err()
        {
            StoreError::AckGap {
                expected, found, ..
            } => assert_eq!((expected, found), (3, 4)),
            other => panic!("expected AckGap, got {other}"),
        }
        // With 3 listed too the same ack advances to 4.
        let next = cursor
            .advance_skipping(&[slot(3)], &skip(&[1, 2, 3]))
            .unwrap();
        assert_eq!(next.position(&source), 4);
        // No skip set is exactly the old rule.
        assert!(matches!(
            cursor.advance(&[slot(3)]).unwrap_err(),
            StoreError::AckGap {
                expected: 1,
                found: 4,
                ..
            }
        ));
        // A skip set alone never moves a cursor.
        assert_eq!(
            cursor.advance_skipping(&[], &skip(&[1, 2, 3])).unwrap(),
            cursor
        );
        // Slots listed beyond the acked slot are never consulted.
        let next = cursor.advance_skipping(&[slot(0)], &skip(&[2, 3])).unwrap();
        assert_eq!(next.position(&source), 1);
    }

    // skippable_between: archived slots always; live slots only when
    // the delivery predicate rejects them. An eligible live slot
    // stays an ack gap.
    #[test]
    fn item63_skippable_between_is_archived_or_ineligible_never_eligible() {
        let (_d, p) = partition();
        let e1 = item63_append(&p, 1, &[]);
        let _e2 = item63_append(&p, 2, &["wanted/a"]);
        let _e3 = item63_append(&p, 3, &[]);
        let _e4 = item63_append(&p, 4, &["wanted/b"]);
        archive(&p, &e1);
        let spec = NameSpec::parse("wanted/").unwrap();
        let eligible = |ev: &SourcedEvent| ev.matches(&spec);
        // seq 1 archived, seq 2 eligible, seq 3 ineligible; 4 is the bound.
        assert_eq!(
            p.bus().skippable_between(0, 4, &eligible).unwrap(),
            BTreeSet::from([1, 3])
        );
        // Nothing strictly between: empty without reading anything.
        assert!(p
            .bus()
            .skippable_between(3, 4, &eligible)
            .unwrap()
            .is_empty());
        assert!(p
            .bus()
            .skippable_between(4, 4, &eligible)
            .unwrap()
            .is_empty());
    }

    // archive_gap_for: the eligible archived count is exact, ids are
    // bounded and in seq order, the recovery position is the floor,
    // and a cursor at/above the floor or a subscriber owed nothing
    // archived has no gap. The cursor itself is never moved.
    #[test]
    fn item63_archive_gap_reports_exact_count_bounded_ids_and_floor() {
        let (_d, p) = partition();
        let ids: Vec<String> = (1..=5)
            .map(|n| item63_append(&p, n, if n == 2 || n == 3 { &["wanted/x"] } else { &[] }))
            .collect();
        for id in &ids[..3] {
            archive(&p, id);
        }
        let spec = NameSpec::parse("wanted/").unwrap();
        let eligible = |ev: &SourcedEvent| ev.matches(&spec);
        let cursor = Cursor::new();
        let gap = p
            .bus()
            .archive_gap_for(&cursor, &[], &eligible, 1)
            .unwrap()
            .expect("two eligible events were archived");
        assert_eq!(gap.source, p.bus().canonical_source().unwrap());
        assert_eq!(gap.incarnation, p.bus().source_incarnation().unwrap());
        assert_eq!((gap.from_seq, gap.floor_seq), (0, 3));
        assert_eq!(gap.eligible_archived, 2, "the count is exact");
        assert_eq!(gap.followable_ids, [ids[1].clone()], "ids are capped");
        // Owed nothing archived: no gap.
        assert!(p
            .bus()
            .archive_gap_for(&cursor, &[], &|_| false, 5)
            .unwrap()
            .is_none());
        // At the floor: nothing precedes the live window.
        let at_floor = cursor.with_recovery_position(&gap.source, 3, &gap.incarnation);
        assert!(p
            .bus()
            .archive_gap_for(&at_floor, &[], &eligible, 5)
            .unwrap()
            .is_none());
        assert_eq!(cursor, Cursor::new(), "the probe moved nothing");
    }

    // item 69 F1 (floor hole): an age-based sweep can archive a HIGH
    // seq while a lower one stays live. The recovery position must
    // never pass that live row: resume just below it, while the
    // floor (what the session is told through) stays the archive max.
    #[test]
    fn item69_gap_resume_sits_below_the_oldest_live_row_under_the_floor() {
        let (_d, p) = partition();
        let _e1 = item63_append(&p, 1, &[]);
        let _e2 = item63_append(&p, 2, &[]);
        let e3 = item63_append(&p, 3, &[]);
        archive(&p, &e3);
        let gap = p
            .bus()
            .archive_gap_for(&Cursor::new(), &[], &|_| true, 5)
            .unwrap()
            .expect("seq 3 was archived");
        assert_eq!(gap.floor_seq, 3, "told through the archive max");
        assert_eq!(
            gap.resume_seq, 0,
            "replay resumes below live seq 1, never at the floor"
        );
        // From position 1 the oldest live row under the floor is 2.
        let at_one = Cursor::new().with_recovery_position(&gap.source, 1, &gap.incarnation);
        let gap = p
            .bus()
            .archive_gap_for(&at_one, &[], &|_| true, 5)
            .unwrap()
            .unwrap();
        assert_eq!((gap.floor_seq, gap.resume_seq), (3, 1));
    }

    // item 69 F3: an archived slot is crossable only when the
    // delivery predicate rejects it - an ELIGIBLE archived event the
    // caller's predicate still owes is an ack gap, not a silent skip.
    #[test]
    fn item69_skippable_between_never_crosses_an_eligible_archived_slot() {
        let (_d, p) = partition();
        let e1 = item63_append(&p, 1, &["wanted/a"]);
        let e2 = item63_append(&p, 2, &["other/b"]);
        let _e3 = item63_append(&p, 3, &[]);
        archive(&p, &e1);
        archive(&p, &e2);
        let spec = NameSpec::parse("wanted/").unwrap();
        let eligible = |ev: &SourcedEvent| ev.matches(&spec);
        // seq 1 archived+eligible stays a gap; archived+ineligible 2 crosses.
        assert_eq!(
            p.bus().skippable_between(0, 3, &eligible).unwrap(),
            BTreeSet::from([2])
        );
        // The same slot with a predicate that no longer owes it
        // (already surfaced by a resync) crosses.
        assert_eq!(
            p.bus().skippable_between(0, 3, &|_| false).unwrap(),
            BTreeSet::from([1, 2])
        );
    }

    // The recovery cursor rewrites ONLY the named source.
    #[test]
    fn item63_recovery_position_touches_only_its_source() {
        let a = BrainName::parse("tester/testhost/a").unwrap();
        let b = BrainName::parse("tester/testhost/b").unwrap();
        let base =
            Cursor::from_positions(BTreeMap::from([(a.clone(), 2), (b.clone(), 7)])).unwrap();
        let rec = base.with_recovery_position(&a, 9, "inc-a");
        assert_eq!((rec.position(&a), rec.incarnation(&a)), (9, Some("inc-a")));
        assert_eq!(rec.position(&b), 7, "unaffected source rides verbatim");
        assert_eq!(rec.incarnation(&b), base.incarnation(&b));
        assert_eq!(base.position(&a), 2, "the input is untouched");
    }

    // F10: one closeout id per bundle LIFETIME - stable across
    // retries of one incarnation, distinct across incarnations.
    #[test]
    fn item63_closeout_id_is_keyed_by_incarnation() {
        let bundle = BrainName::parse("tester/testhost/plan/run").unwrap();
        let again = closeout_event_id(&bundle, "inc-one");
        assert_eq!(closeout_event_id(&bundle, "inc-one"), again);
        assert_ne!(closeout_event_id(&bundle, "inc-two"), again);
        let other = BrainName::parse("tester/testhost/plan/other").unwrap();
        assert_ne!(closeout_event_id(&other, "inc-one"), again);
    }

    #[test]
    fn seed_sent_presented_tracks_watermarks_and_resets_on_forget_source() {
        let (_d, p) = partition();
        p.bus()
            .append(&NewEvent::new(E1, EventClass::Chat, "first"))
            .unwrap();
        let page1 = p.bus().page_after(&Cursor::new(), 10).unwrap();
        let source = page1[0].source.clone();
        let mut live_sent = SentIds::new("sess-1", "agent-1");
        live_sent.mark_sent_events(&page1).unwrap();
        let v1 = Cursor::new().validate_ack(&page1, &live_sent).unwrap();
        p.bus().record_presented(&v1).unwrap();
        let c1 = v1.next_cursor();

        let mut seeded = SentIds::new("sess-1", "agent-1");
        p.bus().seed_sent_presented(&c1, &mut seeded).unwrap();
        assert!(seeded.contains(E1));
        assert_eq!(seeded.len(), 1);
        // Re-seeding at the same position is an idempotent fast-path no-op.
        p.bus().seed_sent_presented(&c1, &mut seeded).unwrap();
        assert_eq!(seeded.len(), 1);

        // Appending and presenting a second event advances only the delta (seq > 1).
        p.bus()
            .append(&NewEvent::new(E2, EventClass::Chat, "second"))
            .unwrap();
        let page2 = p.bus().page_after(&c1, 10).unwrap();
        live_sent.mark_sent_events(&page2).unwrap();
        let v2 = c1.validate_ack(&page2, &live_sent).unwrap();
        p.bus().record_presented(&v2).unwrap();
        let c2 = v2.next_cursor();
        p.bus().seed_sent_presented(&c2, &mut seeded).unwrap();
        assert!(seeded.contains(E1) && seeded.contains(E2));
        assert_eq!(seeded.len(), 2);

        // Forgetting the source clears both slots and seeded watermarks so re-seeding restores cleanly.
        seeded.forget_source(&source);
        assert!(seeded.is_empty());
        p.bus().seed_sent_presented(&c2, &mut seeded).unwrap();
        assert_eq!(seeded.len(), 2);
    }
}
