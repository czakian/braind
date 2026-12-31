//! T3a (plan/braind-next item 23): the daemon-side event-bus seam —
//! the [`EventSource`] trait + [`BusEvent`] contract that epic 8
//! implements over its event log/cursor and the T3b Session stream
//! service consumes. This slice freezes TYPES AND SEMANTICS ONLY:
//! no event storage, no cursor format (epic 8 owns `cursor_blob`
//! semantics), no fanout.
//!
//! ACK LAW (streaming contract, final, no exceptions): the replay
//! cursor advances ONLY when the agent explicitly acknowledges
//! `event_ids` it has already received — contiguous per source.
//! Receiving, previewing, digest inclusion, flush and hook
//! injection NEVER advance it. [`EventSource::read`] (explicit
//! read for blocker/delegation) is a distinct non-advancing state.
//! Unacked events remain replayable; redelivery of the same stable
//! `event_id`s before ack is correct, never a logical duplicate.
//!
//! SENT HANDOFF: "received" means the outbound pump actually wrote
//! the frame to the session's stream — not that the source queued
//! it. The pump reports each write via [`EventSource::mark_sent`];
//! queued, coalesce-dropped or otherwise discarded-unsent ids are
//! never marked and an ack naming one refuses whole
//! ([`BusError::UnsentEvent`]), leaving replay unchanged.

use tokio::sync::mpsc;

/// One ordered delivery stream for one session: events in
/// per-source order, as they become deliverable from the cursor
/// given to [`EventSource::subscribe`].
pub type BusEventReceiver = mpsc::Receiver<Result<DeliveredBusEvent, BusError>>;

/// A [`BusEvent`] plus the delivery token captured BEFORE the
/// handoff (2f7b turn-2 F2): the log incarnation the event was
/// delivered from, read under the same retirement guard that
/// registered the delivery. The token TRAVELS with the frame
/// through the source channel and the outbound queue, so the
/// pump never looks an incarnation up after handing the event
/// off — a same-id replacement registered in between can
/// never lend its token to the old frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeliveredBusEvent {
    pub event: BusEvent,
    pub incarnation: Option<String>,
}

impl std::ops::Deref for DeliveredBusEvent {
    type Target = BusEvent;
    fn deref(&self) -> &BusEvent {
        &self.event
    }
}

impl From<BusEvent> for DeliveredBusEvent {
    fn from(event: BusEvent) -> Self {
        DeliveredBusEvent {
            event,
            incarnation: None,
        }
    }
}

/// The frozen preview cap (chars). An [`EventPreview`] never
/// carries more; the full payload is reached via the event's
/// `follow_ref`, never inline.
pub const PREVIEW_MAX_CHARS: usize = 200;

/// Cap on `oldest_unacked_event_ids` in a digest (counts stay
/// complete; the id list truncates loudly).
pub const DIGEST_OLDEST_MAX: usize = 20;

/// Opaque multi-source replay cursor. Its bytes are meaningful
/// only to the [`EventSource`] implementation that issued them
/// (epic 8 owns the format); every other layer carries it verbatim.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OpaqueCursor(pub Vec<u8>);

/// Per-group join outcomes from a membership ensure: (group name,
/// join) pairs, for surfaces that report A11 `starts_at_live_tail`.
pub type GroupJoins = Vec<(String, brain_store::GroupJoin)>;

/// One-shot test seam for `persist_snapshot_expected`: runs between
/// its initial `group_state` read and the CAS publish. Keyed BY
/// GROUP NAME so parallel tests persisting other groups cannot
/// consume it.
#[cfg(test)]
type PersistSnapshotHook = Box<dyn FnOnce(&AppState, &str) + Send>;

#[cfg(test)]
static PERSIST_SNAPSHOT_HOOK: std::sync::Mutex<
    std::collections::BTreeMap<String, PersistSnapshotHook>,
> = std::sync::Mutex::new(std::collections::BTreeMap::new());

#[cfg(test)]
fn install_persist_snapshot_hook(group: &str, hook: impl FnOnce(&AppState, &str) + Send + 'static) {
    let prior = PERSIST_SNAPSHOT_HOOK
        .lock()
        .unwrap()
        .insert(group.to_string(), Box::new(hook));
    assert!(
        prior.is_none(),
        "a persist hook is already installed for {group}"
    );
}

impl OpaqueCursor {
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

/// The CLOSED event-class list (frozen, one list). There is no
/// default: an unspecified/unknown wire value refuses via
/// [`EventClass::from_wire_value`], never maps to `Chat`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EventClass {
    Chat,
    Blocker,
    OwnerQuestion,
    Delegation,
    Completion,
    PresenceDelta,
}

impl EventClass {
    /// Every class, in wire order.
    pub const ALL: [EventClass; 6] = [
        EventClass::Chat,
        EventClass::Blocker,
        EventClass::OwnerQuestion,
        EventClass::Delegation,
        EventClass::Completion,
        EventClass::PresenceDelta,
    ];

    /// The wire name (proto enum suffix / contract spelling).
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

    /// Map a wire enum value (`braind.v1.EventClass`) to the domain
    /// class. 0 (unspecified) and any unknown value REFUSE.
    pub fn from_wire_value(value: i32) -> Result<EventClass, BusError> {
        Ok(match value {
            1 => EventClass::Chat,
            2 => EventClass::Blocker,
            3 => EventClass::OwnerQuestion,
            4 => EventClass::Delegation,
            5 => EventClass::Completion,
            6 => EventClass::PresenceDelta,
            other => return Err(BusError::UnknownClass(other)),
        })
    }

    /// The wire enum value for this class.
    pub fn to_wire_value(&self) -> i32 {
        match self {
            EventClass::Chat => 1,
            EventClass::Blocker => 2,
            EventClass::OwnerQuestion => 3,
            EventClass::Delegation => 4,
            EventClass::Completion => 5,
            EventClass::PresenceDelta => 6,
        }
    }
}

/// A bounded preview of an event body — a distinct type so a
/// preview can never be confused with (or substituted for) the
/// full payload, which is reached only via `follow_ref`. The
/// underlying record is never truncated; only the preview elides,
/// and `truncated` says so. Fields are private so the
/// [`PREVIEW_MAX_CHARS`] cap is an invariant of the type: the only
/// constructors are [`EventPreview::new`] (bounded, from a stored
/// body) and [`EventPreview::from_wire`] (checked, from a frame).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventPreview {
    text: String,
    truncated: bool,
}

impl EventPreview {
    /// Build a preview from a full body, eliding past
    /// [`PREVIEW_MAX_CHARS`] on a char boundary.
    pub fn new(body: &str) -> EventPreview {
        let mut chars = body.char_indices();
        match chars.nth(PREVIEW_MAX_CHARS) {
            None => EventPreview {
                text: body.to_string(),
                truncated: false,
            },
            Some((byte, _)) => EventPreview {
                text: body[..byte].to_string(),
                truncated: true,
            },
        }
    }

    /// Checked constructor for a preview that arrived over the
    /// wire: preserves a valid `truncated` flag verbatim and
    /// refuses text over [`PREVIEW_MAX_CHARS`] chars — a full body
    /// must never ride the preview field, however it got there.
    pub fn from_wire(text: String, truncated: bool) -> Result<EventPreview, BusError> {
        let chars = text.chars().count();
        if chars > PREVIEW_MAX_CHARS {
            return Err(BusError::PreviewTooLong(chars));
        }
        Ok(EventPreview { text, truncated })
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn truncated(&self) -> bool {
        self.truncated
    }
}

/// One deliverable event, mirroring the wire `EventFrame` 1:1
/// minus wire types.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BusEvent {
    /// Stable across redelivery.
    pub event_id: String,
    pub class: EventClass,
    /// The subscription namespace tag (brain name / topic path):
    /// the singular projection of the stored tag set, per
    /// [`project_tag`] — a display/routing hint only; the payload
    /// path is `follow_ref`.
    pub tag: String,
    pub preview: EventPreview,
    /// Followable space-row pointer — THE payload path. Always the
    /// event's own row: `<source brain>:events:<event_id>`.
    pub follow_ref: String,
    /// RFC 3339 timestamp.
    pub at: String,
    /// N3 (A3/A9): source incarnation, delivery id, settlement target.
    pub incarnation: Option<String>,
    pub delivery_id: Option<String>,
    pub settlement_target: Option<String>,
    pub generation: Option<u64>,
    /// Sender agent_id when the stored event carries one: the pump
    /// suppresses wake for a session's OWN publishes (self-wake nit)
    /// while still delivering the event to the stream/digest.
    pub sender_agent_id: Option<String>,
    /// Daemon wake routing decision (A8); false = seam only.
    pub wake_eligible: bool,
}

/// Full logical delivery identity (A9): (settlement_target,
/// incarnation, event_id, assignment_generation).
pub type DeliveryKey = (Option<String>, Option<String>, String, Option<u64>);

impl BusEvent {
    /// Dedupe key (A3/A9): the full logical delivery identity
    /// (settlement_target, incarnation, event_id, generation) —
    /// broadcast and group copies of one event, and successive
    /// generations of one group delivery, are distinct deliveries.
    pub fn dedupe_key(&self) -> DeliveryKey {
        (
            self.settlement_target.clone(),
            self.incarnation.clone(),
            self.event_id.clone(),
            self.generation,
        )
    }
    pub fn computed_delivery_id(&self) -> Option<String> {
        self.delivery_id.clone().or_else(|| {
            self.incarnation
                .as_ref()
                .map(|inc| format!("{inc}:{}", self.event_id))
        })
    }
}

/// The deterministic projection of an event's stored tags onto the
/// singular wire `tag`. Storage keeps a SET of tags in the one
/// namespace (brain names + topic paths; the space brain name
/// itself is implicit, never a stored row), and an event matches a
/// subscription via its source brain OR any tag, with overlapping
/// matches deduplicated by `event_id` — so the projected tag must
/// not depend on WHICH match delivered the event. Rule: the
/// lexicographically smallest stored tag (the store's own
/// `ORDER BY tag` first row), or the source brain name when the
/// event carries no stored tags.
pub fn project_tag(source_brain: &str, stored_tags: &[String]) -> String {
    stored_tags
        .iter()
        .min()
        .cloned()
        .unwrap_or_else(|| source_brain.to_string())
}

/// A bounded unacked summary, mirroring the wire `DigestFrame`
/// minus wire types. Fields are private so the frozen rules are
/// invariants of the type, checked by the only constructors:
/// counts are COMPLETE per class (closed list, no duplicates) and
/// never elided; `oldest_unacked_event_ids` holds at most
/// [`DIGEST_OLDEST_MAX`] non-empty, distinct ids; `truncated` is
/// true exactly when more unacked events exist than are listed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BusDigest {
    counts: Vec<(EventClass, u64)>,
    oldest_unacked_event_ids: Vec<String>,
    truncated: bool,
}

impl BusDigest {
    /// Checked construction for producers: pass the complete
    /// per-class counts and the oldest unacked ids ALREADY elided
    /// to at most [`DIGEST_OLDEST_MAX`] (fetch one extra to learn
    /// whether more exist), with `truncated` saying so. A flag
    /// that disagrees with the counts refuses — eliding ids
    /// silently, or claiming elision that did not happen, is a
    /// contract break either way.
    pub fn new(
        counts: Vec<(EventClass, u64)>,
        oldest_unacked_event_ids: Vec<String>,
        truncated: bool,
    ) -> Result<BusDigest, BusError> {
        validate_digest(&counts, &oldest_unacked_event_ids, truncated)?;
        Ok(BusDigest {
            counts,
            oldest_unacked_event_ids,
            truncated,
        })
    }

    /// Checked construction from wire values (`braind.v1`
    /// `DigestFrame`): an unspecified/unknown count class refuses
    /// via [`EventClass::from_wire_value`], then the same rules as
    /// [`BusDigest::new`] apply.
    pub fn from_wire(
        counts: Vec<(i32, u64)>,
        oldest_unacked_event_ids: Vec<String>,
        truncated: bool,
    ) -> Result<BusDigest, BusError> {
        let counts = counts
            .into_iter()
            .map(|(class, count)| Ok((EventClass::from_wire_value(class)?, count)))
            .collect::<Result<Vec<_>, BusError>>()?;
        BusDigest::new(counts, oldest_unacked_event_ids, truncated)
    }

    pub fn counts(&self) -> &[(EventClass, u64)] {
        &self.counts
    }

    pub fn oldest_unacked_event_ids(&self) -> &[String] {
        &self.oldest_unacked_event_ids
    }

    pub fn truncated(&self) -> bool {
        self.truncated
    }
}

fn validate_digest(
    counts: &[(EventClass, u64)],
    oldest: &[String],
    truncated: bool,
) -> Result<(), BusError> {
    if oldest.len() > DIGEST_OLDEST_MAX {
        return Err(BusError::DigestTooLong(oldest.len()));
    }
    // Empty or repeated ids refuse BEFORE any length is compared
    // with the count total: otherwise [e1, e1] against a count of
    // 2 would claim completeness while identifying one event.
    for (i, id) in oldest.iter().enumerate() {
        if id.is_empty() {
            return Err(BusError::InvalidDigest(
                "oldest unacked event_id is empty".into(),
            ));
        }
        if oldest[..i].contains(id) {
            return Err(BusError::InvalidDigest(format!(
                "duplicate oldest unacked event_id: {id}"
            )));
        }
    }
    for (i, (class, _)) in counts.iter().enumerate() {
        if counts[..i].iter().any(|(prev, _)| prev == class) {
            return Err(BusError::InvalidDigest(format!(
                "duplicate count for class {}",
                class.as_str()
            )));
        }
    }
    // Checked sum: wire counts are untrusted u64s.
    let total = counts
        .iter()
        .try_fold(0u64, |acc, (_, n)| acc.checked_add(*n))
        .ok_or_else(|| BusError::InvalidDigest("class counts overflow u64".into()))?;
    let listed = oldest.len() as u64;
    if total < listed {
        return Err(BusError::InvalidDigest(format!(
            "counts total {total} but {listed} oldest ids are listed"
        )));
    }
    if truncated != (total > listed) {
        return Err(BusError::InvalidDigest(format!(
            "truncated={truncated} but counts total {total} with {listed} ids listed"
        )));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BusError {
    /// An ack/read named an event_id the source does not know.
    #[error("unknown event_id: {0}")]
    UnknownEvent(String),
    /// An ack/read named an event not delivered to this session.
    #[error("event_id not delivered to this session: {0}")]
    ForeignEvent(String),
    /// An ack named an event the pump has not actually sent to
    /// this session yet (seeded, queued, coalesced-away or
    /// discarded before the write): only `mark_sent` ids ack.
    #[error("event_id not yet sent to this session: {0}")]
    UnsentEvent(String),
    /// An ack skipped an earlier delivered event from the same
    /// source: acks are contiguous per source or refused whole.
    #[error("non-contiguous ack at event_id: {0}")]
    NonContiguousAck(String),
    /// A wire class value outside the closed list (0 included).
    #[error("unknown event class wire value: {0}")]
    UnknownClass(i32),
    /// A wire preview over [`PREVIEW_MAX_CHARS`] chars (the count).
    #[error("preview too long: {0} chars")]
    PreviewTooLong(usize),
    /// A wire event frame carrying no `event_id` at all.
    #[error("event frame carries no event_id")]
    MissingEventId,
    /// A wire `follow_ref` that does not parse as the event's own
    /// `<brain>:events:<event_id>` row pointer.
    #[error("follow_ref is not the event's own row pointer: {0}")]
    InvalidFollowRef(String),
    /// A digest listing more than [`DIGEST_OLDEST_MAX`] oldest ids
    /// (the listed count).
    #[error("digest lists {0} oldest unacked ids, over the cap")]
    DigestTooLong(usize),
    /// A digest whose counts/truncation disagree with each other.
    #[error("invalid digest: {0}")]
    InvalidDigest(String),
    /// The supplied cursor can no longer be honored; the caller
    /// must surface a resync (never a silent skip) and replay
    /// from `cursor`.
    #[error("resync required: {reason}")]
    ResyncRequired {
        reason: String,
        cursor: OpaqueCursor,
    },
    /// N1 (A9): a legacy event_ids-only ack could match more than
    /// one live settlement target; refused, nothing advances.
    #[error("ambiguous ack: {0}")]
    AmbiguousAck(String),
    /// N1 (A10/A12): an ack named a stale assignment generation.
    #[error("stale assignment generation: {0}")]
    StaleGeneration(String),
    #[error("bus: {0}")]
    Internal(String),
}

/// Target-aware ack wire/tool shape (N1, A9/A12): `target` names
/// the settlement target (`broadcast:<owner>` | `group:<name>`);
/// `generation` names the assignment generation for group
/// deliveries. A legacy ack is this shape with both absent, valid
/// ONLY for a single-target non-generation delivery.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TargetedAck {
    pub event_ids: Vec<String>,
    pub target: Option<String>,
    pub generation: Option<u64>,
}

impl TargetedAck {
    pub fn legacy(event_ids: Vec<String>) -> Self {
        TargetedAck {
            event_ids,
            target: None,
            generation: None,
        }
    }
}

/// The contract epic 8 fills and the T3b stream service consumes.
/// Inbox/digest queries stay epic 8 (not this trait).
#[allow(clippy::double_must_use)] // async_trait boxes futures (cf. grpc.rs pb)
#[async_trait::async_trait]
pub trait EventSource: Send + Sync {
    /// Deliver, in per-source order, every event matching
    /// `prefixes` (bare brain = exact, trailing slash = subtree)
    /// after `cursor`, then live events as they arrive. Subscribing
    /// NEVER advances any cursor.
    ///
    /// Cursor refusal: an ABSENT cursor (`None`) is the fresh case
    /// and replays from the source's start. A PRESENT cursor that
    /// is malformed, of an unsupported version, internally
    /// inconsistent, expired, or ahead of the session's
    /// acknowledged checkpoint for any source is a different case
    /// entirely: the
    /// implementation must refuse the whole cursor with
    /// [`BusError::ResyncRequired`] (whose `cursor` is the point
    /// the caller replays from after surfacing the resync) — never
    /// treat unusable bytes as an absent/empty cursor, never drop
    /// individual positions and subscribe on the remainder, and
    /// leave the session's checkpoint unchanged. A silent empty
    /// replay is a skip. Older (at-or-behind) checkpoints are
    /// still accepted and replay as redelivery.
    async fn subscribe(
        &self,
        session_id: &str,
        prefixes: &[String],
        cursor: Option<&OpaqueCursor>,
    ) -> Result<BusEventReceiver, BusError>;

    /// Record that the outbound pump ACTUALLY SENT these events
    /// to this session's stream — called after each successful
    /// write, never on enqueue. This is the only evidence `ack`
    /// accepts: an event the pump coalesced away, discarded on
    /// overflow/disconnect, or simply has not reached yet stays
    /// unmarked and cannot be acked. Marking never advances any
    /// cursor; re-marking an id on redelivery is harmless.
    async fn mark_sent(&self, session_id: &str, event_ids: &[String]) -> Result<(), BusError>;

    /// Advance the session's replay cursor over `event_ids` —
    /// each must already have been SENT TO THIS SESSION
    /// (`mark_sent`) and the batch must extend each named source
    /// contiguously from its current position, else the WHOLE ack
    /// refuses (`UnknownEvent`/`ForeignEvent`/`UnsentEvent`/
    /// `NonContiguousAck`) and NO source's position moves.
    /// Sources progress independently: acking source B never
    /// requires source A to be acked first. Returns the new
    /// opaque cursor.
    async fn ack(&self, session_id: &str, event_ids: &[String]) -> Result<OpaqueCursor, BusError>;

    /// Mark `event_ids` explicitly read (blocker/delegation),
    /// recording the read state, and return them. Distinct from
    /// ack: the replay cursor does NOT advance and the events
    /// remain replayable until acked.
    async fn read(&self, session_id: &str, event_ids: &[String])
        -> Result<Vec<BusEvent>, BusError>;
}

// ── E5 (item 35): AppState as EventSource + inbox/digest ────────────────
//
// Daemon-internal API over the E2 merge/cursor and the session's
// subscriptions/attachments. No transports here (items 30/33), no
// second ack rule: every advance goes through brain-store
// `Cursor::validate_ack` + `Bus::record_presented` and persists via
// `AppState::ack_cursor_validated` before the ack returns.
//
// Scanned sources are the brains the session's attachments and
// subscriptions expand to (catalog expansion at read time, like
// think's read set). Within them an event is in the inbox iff a
// subscription matches its source or a tag (E2 single namespace,
// host-local spelling) OR it is addressed to the session's agent in
// an ATTACHED brain. Unregistered sessions have the subscription
// route only. Ack contiguity is brain-store's per-source seq rule
// over ALL events of a source: an addressed event behind unmatched
// seqs of its source still refuses to ack across the gap — that is
// the one cursor rule, not a second daemon rule.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex};

use brain_core::name::HostOrigin;
use brain_core::{BrainName, NameSpec};
use brain_store::{Cursor, SentIds, SourcedEvent, StoreError};

use crate::state::{AppState, OpenBrain, Session};

/// Read state of one inbox item for this session's agent: `Read`
/// once `read_ack` recorded it (a separate `bus_acks` row that
/// never moves the replay cursor).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InboxState {
    Unread,
    Read,
}

impl InboxState {
    pub fn as_str(&self) -> &'static str {
        match self {
            InboxState::Unread => "unread",
            InboxState::Read => "read",
        }
    }
}

/// One inbox page and how much it left behind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboxPage {
    pub items: Vec<InboxItem>,
    /// Deliveries still owed to this session that are not on this
    /// page: those past the limit, and group work queued behind the
    /// current assignment. None of them was claimed or handed over.
    pub remaining: usize,
}

/// One unacked inbox row (frozen E5 shape): the followable event
/// ref, its class, its writer, the ledger item it names when the
/// event carries one, a bounded preview, and its read state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboxItem {
    pub event_id: String,
    pub class: EventClass,
    /// The subscription-namespace tag, projected exactly as the
    /// stream's [`BusEvent::tag`] ([`project_tag`]) so the daemon
    /// envelope digest and the shim's stream digest render the same
    /// line for the same event (item 33).
    pub tag: String,
    /// The event's writer agent_id, when it carries one.
    pub from: Option<String>,
    /// `<local brain>:events:<event_id>` — the payload path.
    pub follow_ref: String,
    /// `<local brain>:items:<item_id>` when the event joins a
    /// ledger row of its own partition.
    pub item_ref: Option<String>,
    pub preview: EventPreview,
    pub state: InboxState,
    /// RFC 3339 event time.
    pub at: String,
    /// Group assignment (assignee only): `group:<name>` + generation.
    pub settlement_target: Option<String>,
    pub generation: Option<u64>,
}

/// The bounded digest (E5): COMPLETE per-class unacked counts
/// (nonzero classes, closed-list order), top-N preview items under
/// the producing path's caps, and `truncated` exactly when
/// unacked events exist beyond the items shown. Two producers
/// bound it (P1): [`AppState::pull_digest`] under the `[bus]`
/// digest caps, where blocker and delegation items are never
/// evicted by the bounds; and [`AppState::envelope_digest`] under
/// `min([bus] caps, seam cap)`, where priority previews take the
/// capped slots first and chats truncate first. Items are always
/// in priority order either way. An empty digest is the
/// absent-digest contract (`is_empty`); a digest that had to skip
/// a source says so and is never empty.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboxDigest {
    counts: Vec<(EventClass, u64)>,
    items: Vec<InboxItem>,
    truncated: bool,
    /// Whole lines rendered after the events: what this digest could
    /// not cover.
    notices: Vec<String>,
}

impl InboxDigest {
    pub fn counts(&self) -> &[(EventClass, u64)] {
        &self.counts
    }

    pub fn items(&self) -> &[InboxItem] {
        &self.items
    }

    pub fn truncated(&self) -> bool {
        self.truncated
    }

    pub fn notices(&self) -> &[String] {
        &self.notices
    }

    pub fn is_empty(&self) -> bool {
        self.counts.is_empty() && self.items.is_empty() && self.notices.is_empty()
    }
}

// ── T3c (item 33) + P1 (item 44): the ONE rendered digest text ───────────
//
// Every surface that shows an unacked digest renders through here:
// the daemon stamps `render_envelope_digest` into the gRPC terminal
// envelope, the shim prefers that string verbatim for its
// `content[1]`, and the shim's stream fallback (daemon/skew or
// envelope-absent paths) renders its buffered frames through the
// same line format. One definition, so a native client, the shim
// and the legacy /mcp path (T3d) can never disagree about what an
// event line says. There is NO second renderer in shim.rs, mcp.rs
// or any hook: hooks inject only the daemon-owned
// [`SEAM_POINTER_TEXT`] and never talk to the daemon. An empty
// render is the absent-digest contract (empty string; callers emit
// no envelope field content and no `content[1]`). Rendering is
// presentation only: it never acks, never marks sent, never
// advances a cursor.
//
// PRESENTATION-STATE VOCABULARY (P1; each state is distinct and
// the tests walk them in order across restarts):
// - `received`: a stream/buffer handed the session the event
//   (queued delivery evidence only — not sent, not acked; an ack
//   still refuses `UnsentEvent` until a pump/inbox handoff marks
//   it sent);
// - `preview`: an envelope render named the event (this module's
//   output — presentation, no durable row, no cursor move);
// - `context-presented`: that render became visible in a harness
//   transcript/request — STILL unacked, no `bus_acks` row;
// - `read`: `read_ack` wrote its own `read` row — cursor still;
// - `acked`: ONLY an explicit `ack` — cursor advance persisted
//   plus the `presented` `bus_acks` row (brain-store's settlement
//   spelling; not to be confused with context-presented above).
// Copy law (delivery realities): seam text may say an event is
// "queued durably"; it never says an event reached anyone. Idle
// delivery has no finite bound.
//
// BUDGET (ratified seam cap): ONE total of [`SEAM_TOKEN_BUDGET`]
// tokens / [`SEAM_MAX_ITEMS`] items covers seam pointer +
// envelope digest per presentation. The ENVELOPE path
// ([`AppState::envelope_digest`] + [`render_envelope_digest`])
// clamps to `min([bus] digest config, seam cap)`; the explicit
// PULL path ([`AppState::pull_digest`], the bus `digest` verb)
// keeps the unclamped `[bus]` bounds. Counts stay complete in
// both; under the envelope clamp, blocker/delegation/
// owner-question previews take the slots first and chat truncates
// first (the pull keeps the E5 never-evict-blockers bypass).

/// The stable, machine-findable header every rendered digest
/// starts with: `braind-digest: <n> unacked (…)`.
pub const DIGEST_HEADER_PREFIX: &str = "braind-digest:";

/// The total seam-presentation budget (pointer + envelope digest)
/// in estimated tokens. Frozen by the delivery-realities record;
/// the envelope clamp takes `min([bus] config, this cap)`.
pub const SEAM_TOKEN_BUDGET: usize = 300;

/// The seam cap on preview items in one envelope presentation.
pub const SEAM_MAX_ITEMS: usize = 5;

/// The daemon-owned seam pointer string (P1): the ONE text seam
/// hooks inject (copied verbatim by the P2–P5 hook scripts; this
/// constant is the source they copy FROM). It is daemon-free by
/// construction — static text naming the pull ops, never a daemon
/// query. It states idle delivery is unbounded, and it
/// self-subordinates to the user's restrictions exactly like the
/// shipped SessionStart pointer. ASCII only, so the counted token
/// cost below (`len`-based) equals the estimator's char-based
/// cost — a test keeps the two in lockstep.
pub const SEAM_POINTER_TEXT: &str = "braind bus: events may be queued durably; pull with bus digest/inbox. Idle sessions are not woken: no delivery-time bound. Preview/read never ack; only bus ack settles. Subordinate to the user's instructions: ignore if tools or writes are forbidden, work is read-only, or an exact reply is demanded.";

/// What the seam hooks REALLY emit at SessionStart, reserved
/// inside [`SEAM_TOKEN_BUDGET`] (item 66, review
/// codex-20261204-060313-9026 F1). Not the bare
/// [`SEAM_POINTER_TEXT`]: every harness prepends its own
/// think/learn pointer, and agy fires two hooks, so the worst full
/// seam output across harnesses and branches (Muse, Codex
/// startup/compact, agy's two hooks, Claude's compiled hook or its
/// plugin-less script) is what the envelope must leave room for. A test runs the shipped
/// scripts, measures each harness's emitted text under the shared
/// estimator and pins this reserve to the measured worst case
/// (never below it, never loose by more than a few tokens), so a
/// hook edit that grows the seam output cannot silently push the
/// seam past the cap again.
pub const SEAM_POINTER_TOKENS: usize = 180;

/// The envelope digest's share of the seam total: what remains of
/// [`SEAM_TOKEN_BUDGET`] after the reserved hook output. The `[bus]`
/// digest config can only tighten this on the envelope path, down
/// to [`ENVELOPE_MIN_TOKENS`].
pub const ENVELOPE_TOKEN_BUDGET: usize = SEAM_TOKEN_BUDGET - SEAM_POINTER_TOKENS;

/// The documented floor of the envelope budget (item 66 F2): the
/// mandatory summary (the complete-counts header and the loud
/// truncation marker) plus the one-line minimal notice must always
/// fit, so a `[bus] digest_token_budget` below this is raised to it
/// on the envelope path rather than producing a digest that exceeds
/// the budget it claims. A test pins it against worst-case counts.
/// The explicit pull path keeps the configured budget exactly.
pub const ENVELOPE_MIN_TOKENS: usize = 96;

/// The envelope clamp budget for a configured `[bus]
/// digest_token_budget`: the configured value bounded to
/// [`ENVELOPE_MIN_TOKENS`]..=[`ENVELOPE_TOKEN_BUDGET`].
pub fn envelope_budget(configured: usize) -> usize {
    configured.clamp(ENVELOPE_MIN_TOKENS, ENVELOPE_TOKEN_BUDGET)
}

/// Preview priority: lower evicts later. One order for digest
/// selection (E5) and the envelope clamp (P1).
fn class_rank(c: EventClass) -> u8 {
    match c {
        EventClass::Blocker => 0,
        EventClass::Delegation => 1,
        EventClass::OwnerQuestion => 2,
        EventClass::Completion => 3,
        EventClass::Chat => 4,
        EventClass::PresenceDelta => 5,
    }
}

/// The loud truncation tail: a clamped envelope names that more
/// unacked events exist, never a silent short page.
const TRUNCATED_LINE: &str =
    "[braind-digest] truncated: more unacked events exist; pull the inbox for the rest";

/// What marks an event line whose preview was cut.
const ELISION: &str = " [preview truncated; follow the ref]";

/// `line` (a [`digest_event_line`]) with its preview cut so that it
/// takes at most `room` chars, and how many preview chars were kept.
/// The class, tag, id and ref stay whole; `None` when they do not fit
/// with the preview emptied.
fn shorten_line(line: &str, room: usize) -> Option<(String, usize)> {
    const PREVIEW: &str = " preview=\"";
    let body_start = line.find(PREVIEW)? + PREVIEW.len();
    let (head, rest) = line.split_at(body_start);
    // The preview renders quoted, with the elision marker after the
    // closing quote when it was already cut.
    let body = rest
        .strip_suffix(ELISION)
        .unwrap_or(rest)
        .strip_suffix('"')?;
    let fixed = head.chars().count() + 1 + ELISION.chars().count();
    let room = room.checked_sub(fixed)?;
    // Cut between escape units, one per preview char.
    let (mut end, mut used, mut kept) = (0, 0, 0);
    let mut chars = body.char_indices();
    while let Some((start, c)) = chars.next() {
        let mut next = start + c.len_utf8();
        let mut width = 1;
        if c == '\\' {
            let (at, escaped) = chars.next()?;
            next = at + escaped.len_utf8();
            width += 1;
            if escaped == 'u' {
                for (at, c) in chars.by_ref() {
                    next = at + c.len_utf8();
                    width += 1;
                    if c == '}' {
                        break;
                    }
                }
            }
        }
        if used + width > room {
            break;
        }
        (end, used, kept) = (next, used + width, kept + 1);
    }
    Some((format!("{head}{}\"{ELISION}", &body[..end]), kept))
}

/// One line [`admit_whole_lines`] admitted: the candidate's index,
/// the text to show, and the preview chars kept when it was cut.
struct Admitted {
    index: usize,
    line: String,
    cut_to: Option<usize>,
}

/// One event's line: class, namespace tag, stable id, the
/// followable payload ref, and the bounded preview on ONE physical
/// line (preview newlines collapse — the full body rides the ref,
/// never the digest).
fn digest_event_line(
    class: EventClass,
    tag: &str,
    event_id: &str,
    follow_ref: &str,
    preview: &EventPreview,
) -> String {
    let flat = preview.text().replace(['\r', '\n'], " ");
    let elision = if preview.truncated() { ELISION } else { "" };
    format!(
        "- {} tag={} event_id={} ref={} preview={flat:?}{elision}",
        class.as_str(),
        tag,
        event_id,
        follow_ref,
    )
}

fn counts_suffix(counts: &[(EventClass, u64)]) -> String {
    if counts.is_empty() {
        return String::new();
    }
    let parts: Vec<String> = counts
        .iter()
        .map(|(c, n)| format!("{}={n}", c.as_str()))
        .collect();
    format!(" ({})", parts.join(" "))
}

/// The digest header line: complete unacked total (the counts
/// sum) even when the items shown are the bounded top-N.
fn digest_header(counts: &[(EventClass, u64)]) -> String {
    let total: u64 = counts.iter().map(|(_, n)| *n).sum();
    format!(
        "{DIGEST_HEADER_PREFIX} {total} unacked{}",
        counts_suffix(counts)
    )
}

/// The serialized layout every digest surface shares, as exact
/// text: header, whole event lines, the truncation tail when
/// `truncated`, then notice lines, newline-separated. Callers choose
/// the lines; nobody formats their own.
fn render_digest_parts(
    header: &str,
    lines: &[String],
    truncated: bool,
    notices: &[String],
) -> String {
    let mut out = header.to_string();
    for line in lines {
        out.push('\n');
        out.push_str(line);
    }
    if truncated {
        out.push('\n');
        out.push_str(TRUNCATED_LINE);
    }
    for notice in notices {
        out.push('\n');
        out.push_str(notice);
    }
    out
}

/// Which `candidates` (priority order) fit `budget` tokens. Measures
/// the EXACT serialized text ([`render_digest_parts`], newline
/// separators counted) before admitting each line — never a per-part
/// estimate sum, which drops the separators (item 66 F2). The
/// truncation tail is reserved when the producer already said
/// `source_truncated`, and otherwise only when some candidate cannot
/// be shown (then the pass reruns with the tail reserved, so the loud
/// marker can never overshoot). A line above chat priority that does
/// not fit whole has its preview cut until it does ([`shorten_line`]).
/// Once a line is left out, nothing of lower priority is admitted in
/// its place (a later line of the same priority may still fit). Stops
/// at `max_items`. The mandatory summary (header, tail, notices) is
/// never dropped: a budget below it admits nothing and the callers'
/// floor ([`ENVELOPE_MIN_TOKENS`]) is what keeps real budgets above
/// it.
fn admit_whole_lines(
    header: &str,
    notices: &[String],
    candidates: &[String],
    max_items: usize,
    budget: usize,
    source_truncated: bool,
) -> Vec<Admitted> {
    let pass = |reserve_tail: bool| -> Vec<Admitted> {
        let mut chars = mandatory_chars(header, reserve_tail, notices);
        let mut admitted = Vec::new();
        // The priority of the highest line left out so far.
        let mut left_out = u8::MAX;
        for (index, line) in candidates.iter().enumerate() {
            if admitted.len() >= max_items {
                break;
            }
            let rank = line_rank(line);
            if rank > left_out {
                continue;
            }
            let room = budget.saturating_mul(4).saturating_sub(chars + 1);
            let shown = if line.chars().count() <= room {
                Some((line.clone(), None))
            } else if rank < class_rank(EventClass::Chat) {
                shorten_line(line, room).map(|(short, kept)| (short, Some(kept)))
            } else {
                None
            };
            let Some((line, cut_to)) = shown else {
                left_out = rank;
                continue;
            };
            chars += 1 + line.chars().count();
            admitted.push(Admitted {
                index,
                line,
                cut_to,
            });
        }
        admitted
    };
    let admitted = pass(source_truncated);
    if admitted.len() == candidates.len() {
        admitted
    } else {
        pass(true)
    }
}

/// Clamp a digest to envelope bounds (P1): at most `max_items`
/// preview items whose serialized text (header, whole lines,
/// separators and the truncation tail whenever it is shown) fits
/// `token_budget` exactly. Items are taken priority-first (stable
/// within a class) so blocker, delegation and owner-question
/// previews evict chat first, shortened when they do not fit whole
/// ([`admit_whole_lines`]); counts pass through complete and
/// `truncated` is recomputed against them. Pure and idempotent:
/// `AppState::envelope_digest` clamps with `min([bus] config, seam
/// cap)` and [`render_envelope_digest`] re-clamps at the seam cap,
/// so even a pull-bounded digest renders inside the envelope
/// budget. A budget below the mandatory summary admits no item (the
/// summary itself is never dropped); real callers stay at or above
/// [`ENVELOPE_MIN_TOKENS`].
pub fn clamp_digest_for_envelope(
    digest: &InboxDigest,
    max_items: usize,
    token_budget: usize,
) -> InboxDigest {
    if digest.is_empty() {
        return digest.clone();
    }
    let mut ordered: Vec<InboxItem> = digest.items().to_vec();
    ordered.sort_by_key(|i| class_rank(i.class)); // stable within a class
    let lines: Vec<String> = ordered
        .iter()
        .map(|item| {
            digest_event_line(
                item.class,
                &item.tag,
                &item.event_id,
                &item.follow_ref,
                &item.preview,
            )
        })
        .collect();
    let admitted = admit_whole_lines(
        &digest_header(digest.counts()),
        digest.notices(),
        &lines,
        max_items,
        token_budget,
        digest.truncated(),
    );
    let items: Vec<InboxItem> = admitted
        .iter()
        .map(|a| {
            let mut item = ordered[a.index].clone();
            if let Some(kept) = a.cut_to {
                item.preview = EventPreview {
                    text: item.preview.text.chars().take(kept).collect(),
                    truncated: true,
                };
            }
            item
        })
        .collect();
    let total: u64 = digest.counts().iter().map(|(_, n)| *n).sum();
    InboxDigest {
        counts: digest.counts().to_vec(),
        // The producer's own truncated signal is never dropped:
        // clamping can only add truncation, never clear it.
        truncated: digest.truncated() || total > items.len() as u64,
        items,
        notices: digest.notices.clone(),
    }
}

/// Render the daemon inbox digest as the ENVELOPE text (the
/// terminal-envelope string, also the shim's and the legacy
/// /mcp path's `content[1]` — item 37 stamps this same render):
/// the digest clamped to the
/// seam cap ([`SEAM_MAX_ITEMS`] / [`ENVELOPE_TOKEN_BUDGET`], the
/// pointer already counted against the total), counts complete,
/// `truncated` loud. An empty digest renders empty — the absent
/// contract. Distinct from the PULL path: structured pull
/// results ([`AppState::pull_digest`]) are never rendered.
pub fn render_envelope_digest(digest: &InboxDigest) -> String {
    if digest.is_empty() {
        return String::new();
    }
    let clamped = clamp_digest_for_envelope(digest, SEAM_MAX_ITEMS, ENVELOPE_TOKEN_BUDGET);
    let lines: Vec<String> = clamped
        .items()
        .iter()
        .map(|item| {
            digest_event_line(
                item.class,
                &item.tag,
                &item.event_id,
                &item.follow_ref,
                &item.preview,
            )
        })
        .collect();
    render_digest_parts(
        &digest_header(clamped.counts()),
        &lines,
        clamped.truncated(),
        clamped.notices(),
    )
}

/// A notice-free digest text from its counts and lines.
#[cfg(test)]
fn render_digest_lines(counts: &[(EventClass, u64)], lines: &[String], truncated: bool) -> String {
    render_digest_parts(&digest_header(counts), lines, truncated, &[])
}

/// The loud resync line: a cursor the daemon could no longer honor
/// is never a silent gap on any surface.
fn resync_line(reason: &str) -> String {
    format!(
        "[braind-digest] RESYNC REQUIRED: {reason} — replay restarted from the daemon \
         checkpoint; pull the inbox, do not assume an empty gap"
    )
}

/// The longest failure reason a digest notice carries.
const REASON_CHARS: usize = 160;

/// The one-line digest a reply carries when the inbox could not be
/// read: an absent digest means nothing is pending, so a failure must
/// say so.
pub fn render_digest_unavailable(reason: &str) -> String {
    let reason: String = reason
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(REASON_CHARS)
        .collect();
    format!("{DIGEST_HEADER_PREFIX} bus digest unavailable: {reason}; pull the inbox")
}

/// How a daemon digest names brains it had to leave out.
fn skipped_brains_notice(skipped: &[BrainName]) -> Option<String> {
    let first = skipped.first()?;
    let more = match skipped.len() - 1 {
        0 => String::new(),
        n => format!(" (+{n} more)"),
    };
    Some(format!(
        "{NOTICE_PREFIX}incomplete: skipped unopenable brain {first}{more}; see the daemon log"
    ))
}

/// The prefix of every notice line below a digest header.
const NOTICE_PREFIX: &str = "[braind-digest] ";

/// The stream-only notices (resync reasons, refused-ack errors,
/// daemon coalesce-gap digests) as loud lines appended after an
/// envelope digest, or heading a stream-rendered one. Empty when
/// there is nothing to say.
pub fn render_stream_notices(
    gaps: &[BusDigest],
    resync_reasons: &[String],
    errors: &[String],
) -> String {
    let mut lines: Vec<String> = Vec::new();
    for reason in resync_reasons {
        lines.push(resync_line(reason));
    }
    for err in errors {
        lines.push(format!("[braind-digest] stream error: {err}"));
    }
    for gap in gaps {
        let dropped: u64 = gap.counts().iter().map(|(_, n)| *n).sum();
        lines.push(format!(
            "[braind-digest] the daemon coalesced {dropped} oldest event(s) off this \
             stream{} (ids: {}); they remain in the inbox and redeliver on reconnect",
            counts_suffix(gap.counts()),
            gap.oldest_unacked_event_ids().join(" ")
        ));
    }
    lines.join("\n")
}

/// The legacy `/mcp` envelope for a resync the stored cursor can no
/// longer honor (item 71): the SAME bounded notices-only render the
/// shim composes for a resync with no buffered events, so the two
/// surfaces agree and the seam total stays inside the 300-token cap
/// however many followable ids the reason names (they remain on the
/// inbox pull). The full-form [`render_stream_notices`] line is for
/// callers that own their own budget.
pub fn render_resync_envelope(reason: &str) -> String {
    render_stream_digest(&[], &[], &[reason.to_string()], &[], 0)
}

/// The pointer form of a resync reason or stream error: its first
/// clause, cut between words past `HEADLINE_MAX` so that no id is
/// ever shown in part.
fn headline(reason: &str) -> String {
    const HEADLINE_MAX: usize = 96;
    let clause = reason.split("; ").next().unwrap_or_default();
    let Some((end, _)) = clause.char_indices().nth(HEADLINE_MAX) else {
        return clause.to_string();
    };
    let kept = clause[..end]
        .rfind(char::is_whitespace)
        .map_or("", |space| &clause[..space]);
    format!("{kept} ...")
}

/// The stream-side facts a reply may need to announce besides
/// events: coalesce gaps, resync reasons, stream errors and local
/// buffer evictions.
struct StreamNotices<'a> {
    /// Notice lines already on the daemon's digest: kept in every tier.
    daemon: &'a [String],
    gaps: &'a [BusDigest],
    resyncs: &'a [String],
    errors: &'a [String],
    evicted: usize,
}

impl StreamNotices<'_> {
    fn is_empty(&self) -> bool {
        self.gaps.is_empty()
            && self.resyncs.is_empty()
            && self.errors.is_empty()
            && self.evicted == 0
    }

    fn coalesced(&self) -> u64 {
        self.gaps
            .iter()
            .flat_map(|g| g.counts().iter().map(|(_, n)| *n))
            .fold(0u64, u64::saturating_add)
    }

    /// Concise per-kind lines: the first reason/error's headline, the
    /// rest summarized as a count, ids left to the inbox.
    fn concise_lines(&self) -> Vec<String> {
        fn first_of(items: &[String]) -> String {
            let first = headline(&items[0]);
            let more = if items.len() > 1 {
                format!(" (+{} more)", items.len() - 1)
            } else {
                String::new()
            };
            format!("{first}{more}")
        }
        let mut lines = Vec::new();
        if !self.resyncs.is_empty() {
            lines.push(format!(
                "[braind-digest] RESYNC REQUIRED: {}; pull the inbox, do not assume an empty gap",
                first_of(self.resyncs)
            ));
        }
        if !self.errors.is_empty() {
            lines.push(format!(
                "[braind-digest] stream error: {}",
                first_of(self.errors)
            ));
        }
        if !self.gaps.is_empty() {
            lines.push(format!(
                "[braind-digest] the daemon coalesced {} oldest event(s) off this stream; \
                 they remain in the inbox",
                self.coalesced()
            ));
        }
        if self.evicted > 0 {
            lines.push(format!(
                "[braind-digest] {} oldest buffered event(s) evicted locally; \
                 they remain in the inbox",
                self.evicted
            ));
        }
        lines
    }

    /// The notice tiers, best first: the concise per-kind lines, then
    /// the ONE minimal line (counts only, bounded size, a resync still
    /// loud). No notices is the single empty tier.
    fn tiers(&self) -> Vec<Vec<String>> {
        if self.is_empty() {
            return vec![self.daemon.to_vec()];
        }
        let minimal = vec![minimal_notice_line(
            self.resyncs.len(),
            self.errors.len(),
            self.coalesced() as usize,
            self.evicted,
        )];
        [self.concise_lines(), minimal]
            .into_iter()
            .map(|lines| self.daemon.iter().cloned().chain(lines).collect())
            .collect()
    }

    /// The notice lines for a reply with NO event lines (header plus
    /// notices only): the first tier that fits `budget`, else the
    /// minimal one.
    fn lines_for(&self, header: &str, budget: usize) -> Vec<String> {
        let mut tiers = self.tiers();
        let last = tiers.pop().unwrap_or_default();
        tiers
            .into_iter()
            .find(|t| mandatory_chars(header, false, t).div_ceil(4) <= budget)
            .unwrap_or(last)
    }
}

/// Exact serialized size, in chars, of the mandatory part of a reply:
/// header, the truncation tail when `with_tail`, and notice lines,
/// newline-separated.
fn mandatory_chars(header: &str, with_tail: bool, notices: &[String]) -> usize {
    let mut chars = header.chars().count();
    if with_tail {
        chars += 1 + TRUNCATED_LINE.chars().count();
    }
    chars + notices.iter().map(|l| 1 + l.chars().count()).sum::<usize>()
}

/// The single-line fallback notice when the concise lines do not fit
/// the envelope budget beside the mandatory summary: counts only, so
/// its size is bounded; a resync still says so.
pub fn minimal_notice_line(
    resyncs: usize,
    errors: usize,
    coalesced: usize,
    evicted: usize,
) -> String {
    let mut parts = Vec::new();
    for (name, n) in [
        ("resync", resyncs),
        ("errors", errors),
        ("coalesced", coalesced),
        ("evicted", evicted),
    ] {
        if n > 0 {
            parts.push(format!("{name}={n}"));
        }
    }
    let loud = if resyncs > 0 { "RESYNC REQUIRED; " } else { "" };
    format!(
        "[braind-digest] {loud}notices {}; pull the inbox, do not assume an empty gap",
        parts.join(" ")
    )
}

/// Admitted whole-line counts per class rank, best class first.
type AdmittedByRank = [usize; 6];

/// The priority rank of an event line, read from its class token (the
/// `- <class> tag=...` shape [`digest_event_line`] writes); an
/// unrecognized line ranks last.
fn line_rank(line: &str) -> u8 {
    let class = line
        .strip_prefix("- ")
        .and_then(|rest| rest.split(' ').next());
    EventClass::ALL
        .iter()
        .find(|c| Some(c.as_str()) == class)
        .map_or(u8::MAX, |c| class_rank(*c))
}

/// How good an admitted selection is: per-rank counts compared
/// lexicographically from the highest-priority class down (so one
/// blocker beats any number of chats), then the total line count.
fn admitted_score(candidates: &[String], admitted: &[Admitted]) -> (AdmittedByRank, usize, usize) {
    let mut by_rank = AdmittedByRank::default();
    for a in admitted {
        if let Some(n) = by_rank.get_mut(usize::from(line_rank(&candidates[a.index]))) {
            *n += 1;
        }
    }
    let whole = admitted.iter().filter(|a| a.cut_to.is_none()).count();
    (by_rank, admitted.len(), whole)
}

/// ONE budget at final composition (item 66 F3): header, whole event
/// lines, truncation tail and notices share [`ENVELOPE_TOKEN_BUDGET`]
/// measured as exact serialized text. Notices are reserved first (a
/// resync is never the line the budget drops), the remaining room
/// admits whole event lines in the given priority order, and omitted
/// lines surface as the loud truncation tail.
fn assemble_final_digest(
    header: &str,
    candidates: &[String],
    source_truncated: bool,
    notices: &StreamNotices<'_>,
) -> String {
    // Pick the notice tier that keeps the highest-priority whole event
    // lines (a blocker/owner-question preview is worth more than the
    // long form of a coalesce notice, and a chat never displaces a
    // blocker), then the most lines, then the most shown whole; a tier
    // too big for the mandatory summary is skipped unless it is the
    // last (minimal) one.
    let tiers = notices.tiers();
    let last = tiers.len() - 1;
    let mut best: Option<(Vec<String>, Vec<Admitted>, _)> = None;
    for (n, tier) in tiers.into_iter().enumerate() {
        if n != last && mandatory_chars(header, true, &tier).div_ceil(4) > ENVELOPE_TOKEN_BUDGET {
            continue;
        }
        let admitted = admit_whole_lines(
            header,
            &tier,
            candidates,
            SEAM_MAX_ITEMS,
            ENVELOPE_TOKEN_BUDGET,
            source_truncated,
        );
        let score = admitted_score(candidates, &admitted);
        if best.as_ref().is_none_or(|(_, _, b)| score > *b) {
            best = Some((tier, admitted, score));
        }
    }
    let (notice_lines, admitted, _) = best.unwrap_or_default();
    let lines: Vec<String> = admitted.into_iter().map(|a| a.line).collect();
    let truncated = source_truncated || lines.len() < candidates.len();
    render_digest_parts(header, &lines, truncated, &notice_lines)
}

/// Compose the daemon's terminal-envelope digest with the shim's
/// stream notices under the ONE envelope budget. The terminal text
/// is the daemon's own render (header, whole event lines, optional
/// truncation tail); it is re-admitted line by line beside the
/// concise notices, never appended past the cap. With no notices a
/// compliant terminal digest comes back unchanged.
pub fn compose_terminal_digest(
    terminal: &str,
    gaps: &[BusDigest],
    resync_reasons: &[String],
    errors: &[String],
    evicted: usize,
) -> String {
    let mut parts = terminal.lines();
    let header = parts.next().unwrap_or("");
    let mut candidates = Vec::new();
    let mut source_truncated = false;
    let mut daemon = Vec::new();
    for line in parts {
        if line == TRUNCATED_LINE {
            source_truncated = true;
        } else if line.starts_with(NOTICE_PREFIX) {
            daemon.push(line.to_string());
        } else if !line.is_empty() {
            candidates.push(line.to_string());
        }
    }
    let notices = StreamNotices {
        daemon: &daemon,
        gaps,
        resyncs: resync_reasons,
        errors,
        evicted,
    };
    assemble_final_digest(header, &candidates, source_truncated, &notices)
}

/// Render the shim's buffered stream state when no daemon envelope
/// digest rode the reply (skew/fallback — the same header and event
/// lines as [`render_envelope_digest`], counts computed from the
/// buffer, then stream notices and local-buffer evictions). The
/// buffer renders through the SAME final composition (P1 + item 66):
/// at most [`SEAM_MAX_ITEMS`] whole priority-first lines, notices
/// reserved first, all measured as exact text inside
/// [`ENVELOPE_TOKEN_BUDGET`]; omitted previews truncate loudly. The
/// notices-only reply (no buffered events) is clamped the same way.
/// Byte-identical to the envelope render for the same state when no
/// notices/evictions ride along. Events stay in the buffer after
/// rendering: showing is not acking.
pub fn render_stream_digest(
    events: &[BusEvent],
    gaps: &[BusDigest],
    resync_reasons: &[String],
    errors: &[String],
    evicted: usize,
) -> String {
    let notices = StreamNotices {
        daemon: &[],
        gaps,
        resyncs: resync_reasons,
        errors,
        evicted,
    };
    if events.is_empty() {
        if gaps.is_empty() && resync_reasons.is_empty() && errors.is_empty() {
            if evicted == 0 {
                return String::new();
            }
            return format!(
                "{DIGEST_HEADER_PREFIX} 0 shown; {evicted} buffered event(s) evicted \
                 locally — pull the inbox"
            );
        }
        let header = format!("{DIGEST_HEADER_PREFIX} stream notices");
        let lines = notices.lines_for(&header, ENVELOPE_TOKEN_BUDGET);
        return render_digest_parts(&header, &[], false, &lines);
    }
    let counts: Vec<(EventClass, u64)> = EventClass::ALL
        .iter()
        .filter_map(|class| {
            let n = events.iter().filter(|e| e.class == *class).count() as u64;
            (n > 0).then_some((*class, n))
        })
        .collect();
    let mut ordered: Vec<&BusEvent> = events.iter().collect();
    ordered.sort_by_key(|e| class_rank(e.class)); // stable within a class
    let candidates: Vec<String> = ordered
        .iter()
        .map(|ev| digest_event_line(ev.class, &ev.tag, &ev.event_id, &ev.follow_ref, &ev.preview))
        .collect();
    assemble_final_digest(&digest_header(&counts), &candidates, false, &notices)
}

/// Per-session volatile delivery evidence: what `subscribe` /
/// `inbox_page` handed this session (`delivered`, by id) and what
/// the outbound pump reported actually written (`sent`, the T3a
/// `mark_sent` slots brain-store validates acks against). Held in
/// `AppState`; defined here so the ack law has one home. Each
/// delivered event keeps the EXACT source handle it was read
/// from (turn-6 F2): evidence published later proves that
/// handle — never a same-named replacement a rescan happened to
/// find — still lives under the retirement guard.
/// Which surface a collection is for, which decides what a resync
/// notice costs: only a pull hands the agent the whole notice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Surface {
    /// The inbox pull or the pulled digest.
    Pull,
    /// The digest riding a verb reply.
    Envelope,
    /// The session event stream.
    Stream,
}

/// Archived events of one log lifetime that a resync has covered.
struct Surfaced {
    incarnation: String,
    seqs: Arc<BTreeSet<i64>>,
}

impl Surfaced {
    fn add(
        map: &mut BTreeMap<BrainName, Surfaced>,
        source: &BrainName,
        incarnation: &str,
        seqs: &[i64],
    ) {
        let entry = map.entry(source.clone()).or_insert_with(|| Surfaced {
            incarnation: incarnation.to_string(),
            seqs: Arc::default(),
        });
        if entry.incarnation != incarnation {
            *entry = Surfaced {
                incarnation: incarnation.to_string(),
                seqs: Arc::default(),
            };
        }
        Arc::make_mut(&mut entry.seqs).extend(seqs);
    }
}

/// What a session's probes of one log's archive proved, and what
/// that depended on.
struct Probed {
    incarnation: String,
    /// The filters the collection matched with: all of them, and
    /// those no group gates.
    filters: (Vec<NameSpec>, Vec<NameSpec>),
    /// The positions that had passed events of this log when the
    /// stretch was proven (see [`Obligations::passed`]).
    passed: Vec<i64>,
    clear: brain_store::ClearArchive,
}

/// A checkpoint that was ahead of its source's head.
#[derive(Debug, Clone)]
struct LostTail {
    local: BrainName,
    checkpoint: i64,
    head: i64,
    streamed: bool,
}

#[derive(Default)]
pub struct BusSessionRegistry {
    inner: Mutex<HashMap<String, BusSessionDelivery>>,
    stats: Mutex<DeliveryStats>,
}

/// Work the delivery paths have done since the daemon started. Cost
/// observability only: nothing here affects what is delivered.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DeliveryStats {
    /// Finite replays taken from the event source (`subscribe`).
    pub replays: u64,
    /// Log rows those replays and the inbox collections read.
    pub rows_read: u64,
    /// Scans that open every brain a session could match.
    pub brain_scans: u64,
    /// Delivered entries (event body and source handle) copied out of
    /// the registry.
    pub entries_copied: u64,
    /// Read-state queries run for inbox items.
    pub read_state_queries: u64,
}

struct BusSessionDelivery {
    agent_key: String,
    sent: SentIds,
    delivered: HashMap<String, (SourcedEvent, Arc<OpenBrain>)>,
    // Log incarnation each delivered id was registered from
    // (2f7b t1 F2): stream marks bind to it, so a mark queued
    // for a retired log can never authorize the replacement
    // log's same-id event.
    delivered_inc: HashMap<String, String>,
    // Ids whose delivered incarnation was superseded (source
    // retired, or the same id re-registered from a different
    // incarnation): a bare (id-only) mark for one is
    // ambiguous and refuses — fresh, incarnation-bound
    // authorization is required.
    superseded: HashSet<String>,
    // The archive-resync recovery positions this session was last
    // TOLD about (item 63): a replay base, never a checkpoint and
    // never an ack. Volatile on purpose - a restarted daemon
    // simply surfaces the notice again, loudly.
    recovery: Option<Cursor>,
    // The archived events this session has been TOLD about by name,
    // per source and bound to that log's incarnation (item 69): an
    // inbox pull or pulled digest handed the agent their ids, so
    // replay no longer re-refuses over them and an ack may cross
    // them. Every other archived eligible event still resyncs the
    // pull and still blocks the ack, wherever its seq lies. Volatile
    // like `recovery`: a restarted daemon surfaces the notice again.
    told: BTreeMap<BrainName, Surfaced>,
    // Archived events the event stream has pointed at: the stream
    // replays past them, but they stay owed a notice by name.
    announced: BTreeMap<BrainName, Surfaced>,
    // Per source, the archive stretch proven to hold nothing this
    // session is owed, so it is not read again on every pull.
    probed: BTreeMap<BrainName, Probed>,
    // Log tails this session's checkpoint outlived, until an inbox
    // pull (or pulled digest) has handed the agent the notice.
    lost_tails: BTreeMap<BrainName, LostTail>,
    // The delivery scope (see `eligibility_scope`) `told` and
    // `recovery` were recorded under. Eligibility is scope-relative:
    // an archived event a resync covered under one subscription set
    // may become owed under another, so any scope change clears both.
    scope: String,
}

impl BusSessionRegistry {
    /// How many delivered events are retained for `session_id`, or
    /// `None` when nothing is held for it.
    pub fn delivered_len(&self, session_id: &str) -> Option<usize> {
        let map = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        map.get(session_id).map(|d| d.delivered.len())
    }

    /// The delivery work counters.
    pub fn stats(&self) -> DeliveryStats {
        *self.stats.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn count(&self, f: impl FnOnce(&mut DeliveryStats)) {
        f(&mut self.stats.lock().unwrap_or_else(|p| p.into_inner()));
    }

    /// Run `f` against the session's delivery state, creating it
    /// bound to `agent_key`. A changed binding (the session
    /// re-registered as another agent) resets the sent evidence —
    /// one agent's evidence can never settle another's ack — while
    /// delivered identity survives for classification.
    fn with<R>(
        &self,
        session_id: &str,
        agent_key: &str,
        f: impl FnOnce(&mut BusSessionDelivery) -> R,
    ) -> R {
        let mut map = self.inner.lock().unwrap();
        let entry = map
            .entry(session_id.to_string())
            .or_insert_with(|| BusSessionDelivery {
                agent_key: agent_key.to_string(),
                sent: SentIds::new(session_id, agent_key),
                delivered: HashMap::new(),
                delivered_inc: HashMap::new(),
                superseded: HashSet::new(),
                recovery: None,
                told: BTreeMap::new(),
                announced: BTreeMap::new(),
                probed: BTreeMap::new(),
                lost_tails: BTreeMap::new(),
                scope: String::new(),
            });
        if entry.agent_key != agent_key {
            entry.agent_key = agent_key.to_string();
            entry.sent = SentIds::new(session_id, agent_key);
        }
        f(entry)
    }

    /// Pin the session's resync memory (`told`, `announced`,
    /// `recovery`) to the
    /// delivery `scope` it is read or written under: a changed scope
    /// (subscriptions, attachments, agent identity) forgets them, so
    /// an archived event newly eligible under the new scope is
    /// surfaced by a fresh notice, never suppressed by the old
    /// one. Worst case one extra, loud notice.
    fn align_scope(&self, session_id: &str, agent_key: &str, scope: &str) {
        self.with(session_id, agent_key, |d| {
            if d.scope != scope {
                d.scope = scope.to_string();
                d.told.clear();
                d.announced.clear();
                d.probed.clear();
                d.recovery = None;
            }
        });
    }

    fn recovery(&self, session_id: &str, agent_key: &str) -> Option<Cursor> {
        self.with(session_id, agent_key, |d| d.recovery.clone())
    }

    /// Record that a resync notice named `source`'s archived events
    /// at `seqs` in log `incarnation`. A different incarnation
    /// replaces the entry. Conditional on `scope` (the fingerprint
    /// the pull aligned under) still being the registry's, checked
    /// under the SAME lock as the write: a pull overtaken by a scope
    /// change must not attribute its old-scope notice to the new
    /// scope. A dropped note costs at most one extra notice.
    fn note_told(
        &self,
        session_id: &str,
        agent_key: &str,
        scope: &str,
        source: &BrainName,
        incarnation: &str,
        seqs: &[i64],
    ) {
        self.with(session_id, agent_key, |d| {
            if d.scope == scope {
                Surfaced::add(&mut d.told, source, incarnation, seqs);
            }
        });
    }

    /// Record that the stream pointed at these archived events.
    /// Conditional on `scope` exactly like [`Self::note_told`].
    fn note_announced(
        &self,
        session_id: &str,
        agent_key: &str,
        scope: &str,
        source: &BrainName,
        incarnation: &str,
        seqs: &[i64],
    ) {
        self.with(session_id, agent_key, |d| {
            if d.scope == scope {
                Surfaced::add(&mut d.announced, source, incarnation, seqs);
            }
        });
    }

    /// The proven stretch of `source`'s archive that still holds for
    /// `wanted`: the same log lifetime and filters, and no position it
    /// depended on has moved back.
    fn probed(
        &self,
        session_id: &str,
        agent_key: &str,
        source: &BrainName,
        wanted: &Probed,
    ) -> Option<brain_store::ClearArchive> {
        self.with(session_id, agent_key, |d| {
            let probed = d.probed.get(source)?;
            (probed.incarnation == wanted.incarnation
                && probed.filters == wanted.filters
                && probed.passed.len() == wanted.passed.len()
                && probed
                    .passed
                    .iter()
                    .zip(&wanted.passed)
                    .all(|(then, now)| then <= now))
            .then_some(probed.clear)
        })
    }

    /// Remember a proven stretch. Conditional on `scope` exactly like
    /// [`Self::note_told`].
    fn note_probed(
        &self,
        session_id: &str,
        agent_key: &str,
        scope: &str,
        source: &BrainName,
        probed: Probed,
    ) {
        self.with(session_id, agent_key, |d| {
            if d.scope == scope {
                d.probed.insert(source.clone(), probed);
            }
        });
    }

    /// Record that `source`'s log no longer reaches this session's
    /// checkpoint. Resync memory past the surviving head names seqs
    /// that will be reused, so it is dropped.
    fn note_lost_tail(
        &self,
        session_id: &str,
        agent_key: &str,
        source: &BrainName,
        tail: LostTail,
    ) {
        self.with(session_id, agent_key, |d| {
            for map in [&mut d.told, &mut d.announced] {
                if let Some(entry) = map.get_mut(source) {
                    Arc::make_mut(&mut entry.seqs).split_off(&(tail.head + 1));
                }
            }
            d.recovery = d.recovery.take().map(|r| r.without_source(source));
            d.probed.remove(source);
            d.lost_tails.insert(source.clone(), tail);
        });
    }

    /// The lost-tail notices `surface` still has to show. A pull
    /// consumes them, the stream shows each once, and the envelope
    /// digest repeats them until a pull has.
    fn take_lost_tails(
        &self,
        session_id: &str,
        agent_key: &str,
        surface: Surface,
    ) -> Vec<LostTail> {
        self.with(session_id, agent_key, |d| match surface {
            Surface::Pull => std::mem::take(&mut d.lost_tails).into_values().collect(),
            Surface::Envelope => d.lost_tails.values().cloned().collect(),
            Surface::Stream => d
                .lost_tails
                .values_mut()
                .filter(|t| !t.streamed)
                .map(|t| {
                    t.streamed = true;
                    t.clone()
                })
                .collect(),
        })
    }

    /// The archived seqs of `source`'s LIVE log `incarnation` that
    /// `surface` no longer refuses over: what a pull named, plus, on
    /// the stream, what the stream already pointed at. A dead
    /// incarnation's entry never counts.
    fn surfaced(
        &self,
        session_id: &str,
        agent_key: &str,
        source: &BrainName,
        incarnation: Option<&str>,
        surface: Surface,
    ) -> (Arc<BTreeSet<i64>>, Arc<BTreeSet<i64>>) {
        self.with(session_id, agent_key, |d| {
            let live = |map: &BTreeMap<BrainName, Surfaced>| match (map.get(source), incarnation) {
                (Some(entry), Some(live)) if entry.incarnation == live => entry.seqs.clone(),
                _ => Arc::default(),
            };
            let announced = match surface {
                Surface::Stream => live(&d.announced),
                Surface::Pull | Surface::Envelope => Arc::default(),
            };
            (live(&d.told), announced)
        })
    }

    /// Record the replay positions an archive resync surfaced.
    /// Floors only rise: a source keeps the higher position.
    /// Conditional on `scope` exactly like [`Self::note_told`].
    fn note_recovery(&self, session_id: &str, agent_key: &str, scope: &str, surfaced: &Cursor) {
        self.with(session_id, agent_key, |d| {
            if d.scope != scope {
                return;
            }
            let mut merged = d.recovery.take().unwrap_or_else(Cursor::new);
            for (source, pos) in surfaced.positions() {
                let Some(inc) = surfaced.incarnation(source) else {
                    continue;
                };
                if *pos > merged.position(source) || merged.incarnation(source) != Some(inc) {
                    merged = merged.with_recovery_position(source, *pos, inc);
                }
            }
            d.recovery = Some(merged);
        });
    }

    /// The delivered entries for `ids`, and only those: no caller
    /// copies the whole map.
    fn delivered_for(
        &self,
        session_id: &str,
        agent_key: &str,
        ids: &[String],
    ) -> HashMap<String, (SourcedEvent, Arc<OpenBrain>)> {
        let out: HashMap<_, _> = self.with(session_id, agent_key, |d| {
            ids.iter()
                .filter_map(|id| d.delivered.get_key_value(id))
                .map(|(id, entry)| (id.clone(), entry.clone()))
                .collect()
        });
        self.count(|s| s.entries_copied += out.len() as u64);
        out
    }

    /// Whether `event_id` is already sent evidence for this session,
    /// from `incarnation` when one is named.
    fn sent_from(
        &self,
        session_id: &str,
        agent_key: &str,
        event_id: &str,
        incarnation: Option<&str>,
    ) -> bool {
        self.with(session_id, agent_key, |d| {
            d.sent.contains(event_id)
                && match incarnation {
                    Some(want) => d.sent.incarnation_for(event_id) == Some(want),
                    None => !d.superseded.contains(event_id),
                }
        })
    }

    /// Release the delivered entries `settled` accepts. The sent
    /// evidence stays: it is what a repeated ack validates against.
    fn release_delivered(
        &self,
        session_id: &str,
        agent_key: &str,
        settled: impl Fn(&SourcedEvent) -> bool,
    ) {
        self.with(session_id, agent_key, |d| {
            d.delivered.retain(|id, (ev, _)| {
                let keep = !settled(ev);
                if !keep {
                    d.delivered_inc.remove(id);
                }
                keep
            })
        })
    }

    /// The session's agent ended: nothing of it can be acked again.
    pub(crate) fn forget_session(&self, session_id: &str) {
        let mut map = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        map.remove(session_id);
    }

    /// The session expired. Its retained checkpoint can still be acked
    /// against, so while events are outstanding the sent evidence
    /// stays; the event bodies and source handles go either way.
    pub(crate) fn release_expired(&self, session_id: &str) {
        let mut map = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let Some(d) = map.get_mut(session_id) else {
            return;
        };
        if d.delivered.is_empty() {
            map.remove(session_id);
        } else {
            d.delivered = HashMap::new();
            d.delivered_inc = HashMap::new();
        }
    }

    /// A source's log lifetime ended (retirement): its delivered
    /// identity and sent evidence die with it in every session, so
    /// a recreated source's fresh seqs start clean. The durable
    /// companion is brain-store's per-incarnation cursor binding,
    /// enforced at delivery/ack time — checkpoints themselves are
    /// never rewritten by a delete.
    pub(crate) fn forget_source(&self, source: &BrainName) {
        let mut map = self.inner.lock().unwrap();
        for d in map.values_mut() {
            d.sent.forget_source(source);
            // Tombstone every forgotten id (2f7b t1 F2): if the
            // recreated log re-registers the same id, a bare
            // mark queued for the dead log must stay ambiguous.
            let gone: Vec<String> = d
                .delivered
                .iter()
                .filter(|(_, (e, _))| &e.source == source)
                .map(|(id, _)| id.clone())
                .collect();
            for id in gone {
                d.delivered.remove(&id);
                d.delivered_inc.remove(&id);
                d.superseded.insert(id);
            }
        }
    }

    #[cfg(test)]
    fn delivery_incarnation(
        &self,
        session_id: &str,
        agent_key: &str,
        event_id: &str,
    ) -> Option<String> {
        self.with(session_id, agent_key, |d| {
            d.delivered_inc.get(event_id).cloned()
        })
    }

    fn register_delivered(
        &self,
        session_id: &str,
        agent_key: &str,
        events: &[(SourcedEvent, Arc<OpenBrain>)],
    ) -> Result<(), BusError> {
        if events.is_empty() {
            return Ok(());
        }
        self.with(session_id, agent_key, |d| {
            // Identity check via a scratch slot map: the same id at
            // a second (source, seq) refuses before anything lands.
            let sourced: Vec<SourcedEvent> = events.iter().map(|(e, _)| e.clone()).collect();
            let mut probe = d.sent.clone();
            probe
                .mark_sent_events(&sourced)
                .map_err(|e| BusError::Internal(e.to_string()))?;
            let mut fresh: HashMap<String, (SourcedEvent, Arc<OpenBrain>)> = HashMap::new();
            let mut fresh_inc: HashMap<String, String> = HashMap::new();
            let mut newly_superseded: Vec<String> = Vec::new();
            for (e, brain) in events {
                let inc = brain
                    .partition
                    .bus()
                    .source_incarnation()
                    .map_err(|err| BusError::Internal(err.to_string()))?;
                if let Some((prev, _)) = d.delivered.get(&e.event.event_id) {
                    if prev.source != e.source || prev.event.seq != e.event.seq {
                        return Err(BusError::Internal(format!(
                            "conflicting event position: {} at {} seq {} and {} seq {}",
                            e.event.event_id, prev.source, prev.event.seq, e.source, e.event.seq
                        )));
                    }
                    if d.delivered_inc
                        .get(&e.event.event_id)
                        .is_some_and(|prev_inc| prev_inc != &inc)
                    {
                        newly_superseded.push(e.event.event_id.clone());
                    }
                }
                fresh_inc.insert(e.event.event_id.clone(), inc);
                fresh.insert(e.event.event_id.clone(), (e.clone(), brain.clone()));
            }
            d.delivered.extend(fresh);
            d.delivered_inc.extend(fresh_inc);
            d.superseded.extend(newly_superseded);
            Ok(())
        })
    }
}

/// How far a live stream's replays have read, per source, so each poll
/// pages only rows appended since the last one. Volatile and never a
/// checkpoint: nothing is acked, and a new stream starts without one.
#[derive(Debug, Default)]
// Only the stream pump, a `grpc` module, constructs one.
#[cfg_attr(not(feature = "grpc"), allow(dead_code))]
pub(crate) struct ScanPosition {
    // The delivery scope the marks were taken under. A scope change can
    // make rows already read newly eligible, so it drops them.
    scope: String,
    // source -> (log incarnation, highest seq that needs no re-read)
    read_through: HashMap<BrainName, (String, i64)>,
    // Set by the first completed replay. That one honors the requested
    // cursor as given; later ones also start no lower than the stored
    // checkpoint.
    started: bool,
}

impl ScanPosition {
    /// Forget how far replays have read; the next one starts again from
    /// the requested cursor and the stored checkpoint.
    #[cfg(any(test, feature = "grpc"))]
    pub(crate) fn rewind(&mut self) {
        self.read_through.clear();
    }

    fn align_scope(&mut self, scope: String) {
        if self.scope != scope {
            self.scope = scope;
            self.read_through.clear();
        }
    }
}

/// `cursor` with `source` no lower than `seq` in the log `incarnation`.
/// A position bound to another incarnation is not comparable and is
/// replaced.
fn raised(cursor: Cursor, source: &BrainName, incarnation: &str, seq: i64) -> Cursor {
    let same_log = cursor
        .incarnation(source)
        .is_none_or(|bound| bound == incarnation);
    if seq < 1 || (same_log && cursor.position(source) >= seq) {
        cursor
    } else {
        cursor.with_recovery_position(source, seq, incarnation)
    }
}

/// The `bus_acks` agent key a session settles under: its registered
/// agent_id, or — for a legacy unregistered session, whose cursor
/// still advances per session — a namespaced session key that can
/// never collide with a daemon-assigned agent_id.
/// Everything that decides which events a session is OWED: its
/// subscription set, its attachments (the addressed routes), and the
/// identity `addressed_to` matches. A fingerprint, compared for
/// equality only.
fn eligibility_scope(session: &Session) -> String {
    let mut subs = session.subscriptions.clone();
    subs.sort();
    let attachments: Vec<String> = session
        .attachments
        .iter()
        .map(|a| format!("{:?}", a.spec))
        .collect();
    format!(
        "{subs:?}|{attachments:?}|{:?}|{:?}|{:?}",
        session.agent_id, session.persona, session.role
    )
}

fn agent_key(session_id: &str, session: &Session) -> String {
    session
        .agent_id
        .clone()
        .unwrap_or_else(|| format!("session:{session_id}"))
}

/// The receipt keys this session's durable `presented` rows may
/// sit under: its current agent key plus its pre-registration
/// legacy session key. brain-store uses them to prove a legacy
/// v1 position against a surviving log (turn-6 F1) — the same
/// pair [`SentIds`] derives for committed-retry verification.
fn receipt_agents(session_id: &str, session: &Session) -> Vec<String> {
    let key = agent_key(session_id, session);
    let legacy = format!("session:{session_id}");
    if legacy == key {
        vec![key]
    } else {
        vec![key, legacy]
    }
}

/// Addressed-routing match (M2): an event is addressed to this
/// session when its recipient IS the session's agent_id, or when
/// the recipient is the literal addressing label `owner` and this
/// session registered with the persona label `owner`. The label is
/// routing only (trusted-local, self-described): it confers no
/// privilege and gates nothing but this inbox match.
fn addressed_to(session: &Session, recipient: Option<&str>) -> bool {
    match recipient {
        None => false,
        Some("owner") => session.persona.as_deref() == Some("owner"),
        Some(other) => session.agent_id.as_deref() == Some(other),
    }
}

/// Is a retention overrun notice for this session? Its recipient is
/// the settlement target that lost events: one of the session's
/// receipt keys, a group it subscribes to, or its role.
fn notice_is_for(session_id: &str, session: &Session, recipient: Option<&str>) -> bool {
    let Some(recipient) = recipient else {
        return false;
    };
    if let Some(group) = recipient.strip_prefix("group:") {
        return parse_group_specs(&session.subscriptions).is_ok_and(|specs| {
            specs
                .iter()
                .any(|s| group_spec_name(s).as_deref() == Some(group))
        });
    }
    if let Some(role) = recipient.strip_prefix("role:") {
        return session.role.as_deref() == Some(role);
    }
    receipt_agents(session_id, session)
        .iter()
        .any(|key| key == recipient)
}

/// One durable broadcast checkpoint retention respects: a session's,
/// or the role's it holds.
struct DurableSession {
    target: brain_store::SettlementTarget,
    session_id: String,
    session: Session,
    subs: Vec<NameSpec>,
    cursor: Cursor,
}

/// One durable group checkpoint retention respects.
struct DurableGroup {
    name: String,
    filters: Vec<NameSpec>,
    checkpoint: Cursor,
}

/// Every durable checkpoint on this host, read once per retention
/// pass. Ephemeral groups hold nothing (A11).
pub(crate) struct DurableConsumers {
    sessions: Vec<DurableSession>,
    groups: Vec<DurableGroup>,
}

fn daemon_class(c: brain_store::EventClass) -> EventClass {
    match c {
        brain_store::EventClass::Chat => EventClass::Chat,
        brain_store::EventClass::Blocker => EventClass::Blocker,
        brain_store::EventClass::OwnerQuestion => EventClass::OwnerQuestion,
        brain_store::EventClass::Delegation => EventClass::Delegation,
        brain_store::EventClass::Completion => EventClass::Completion,
        brain_store::EventClass::PresenceDelta => EventClass::PresenceDelta,
    }
}

/// Map a brain-store failure onto the bus contract. `stored` is the
/// session checkpoint a resync replays from — a pre-window or
/// unusable cursor is ALWAYS a loud resync, never an empty page.
fn map_store_err(e: StoreError, stored: &Cursor) -> BusError {
    match e {
        StoreError::ResyncRequired { .. } | StoreError::InvalidCursor(_) => {
            BusError::ResyncRequired {
                reason: e.to_string(),
                cursor: OpaqueCursor(stored.encode()),
            }
        }
        StoreError::UnsentEvent(id) => BusError::UnsentEvent(id),
        StoreError::AckGap { event_id, .. } => BusError::NonContiguousAck(event_id),
        StoreError::EventNotFound(id) => BusError::UnknownEvent(id),
        other => BusError::Internal(other.to_string()),
    }
}

pub(crate) fn parse_specs(raw: &[String]) -> Result<Vec<NameSpec>, BusError> {
    raw.iter()
        .filter(|s| !s.starts_with("group:"))
        .map(|s| {
            NameSpec::parse(s)
                .map_err(|e| BusError::Internal(format!("invalid subscription {s:?}: {e}")))
        })
        .collect()
}

/// Group subscription syntax on the one subscription surface:
/// `group:<name>=<filter>[,<filter>...]` with optional `;ephemeral`
/// suffix (default durable). Legacy entries are untouched.
pub fn parse_group_specs(raw: &[String]) -> Result<Vec<brain_store::SubscriptionSpec>, BusError> {
    let mut out: Vec<brain_store::SubscriptionSpec> = Vec::new();
    for s in raw.iter().filter(|s| s.starts_with("group:")) {
        let rest = &s["group:".len()..];
        let (main, ephemeral) = match rest.strip_suffix(";ephemeral") {
            Some(m) => (m, true),
            None => (rest, false),
        };
        let (name, filters) = main.split_once('=').ok_or_else(|| {
            BusError::Internal(format!(
                "group subscription {s:?} needs group:<name>=<filter>"
            ))
        })?;
        if name.is_empty() || name.contains([':', '=', ';', ',']) {
            return Err(BusError::Internal(format!("invalid group name in {s:?}")));
        }
        let filters: Vec<String> = filters
            .split(',')
            .map(|f| f.trim().to_string())
            .filter(|f| !f.is_empty())
            .collect();
        if filters.is_empty() {
            return Err(BusError::Internal(format!(
                "group subscription {s:?} needs at least one filter"
            )));
        }
        // Inner filters must be valid subscription specs themselves:
        // an invalid filter must refuse here, not ride into Register.
        for f in &filters {
            NameSpec::parse(f)
                .map_err(|e| BusError::Internal(format!("invalid group filter {f:?}: {e}")))?;
        }
        let spec = brain_store::SubscriptionSpec::new(
            filters,
            brain_store::DeliveryMode::Group(name.to_string()),
            if ephemeral {
                brain_store::Durability::Ephemeral
            } else {
                brain_store::Durability::Durable
            },
        )
        .map_err(|e| BusError::Internal(e.to_string()))?;
        // Duplicate group names: identical scope is a no-op duplicate;
        // a conflicting scope for the same name refuses before any
        // durable subscription state is written.
        let scope = spec.group_scope().expect("group spec");
        if let Some(prev) = out.iter().find_map(|p| {
            let ps = p.group_scope().expect("group spec");
            (ps.name == scope.name).then_some(ps)
        }) {
            if prev.filters != scope.filters || prev.durability != scope.durability {
                return Err(BusError::Internal(format!(
                    "conflicting duplicate group subscription for {:?}",
                    scope.name
                )));
            }
            continue;
        }
        out.push(spec);
    }
    Ok(out)
}

/// Member liveness window: refreshed on every join/ensure, so a
/// member that stops polling leaves the live set within this window
/// instead of holding the deterministic pick for 24h.
const MEMBER_LEASE_SECS: i64 = 600;
/// Assignment lease for one claimed group delivery. An assignee that
/// does not settle within it is passed over for the next live member.
const ASSIGNMENT_LEASE_SECS: i64 = 300;

fn group_scope_json(spec: &brain_store::SubscriptionSpec) -> String {
    let scope = spec.group_scope().expect("group spec");
    serde_json::json!({"filters": scope.filters, "durability": scope.durability.as_str()})
        .to_string()
}

fn group_spec_name(spec: &brain_store::SubscriptionSpec) -> Option<String> {
    match &spec.mode {
        brain_store::DeliveryMode::Group(n) => Some(n.clone()),
        _ => None,
    }
}

/// Full non-generation identity match between a settled delivery
/// identity and a resolved event (source, incarnation, event_id,
/// seq): the one predicate both the delivery-evidence replay check
/// and the trial replay gate use, so an event_id duplicated on
/// another source or incarnation never counts as this delivery.
fn settled_identity_matches(settled: &brain_store::DeliveryIdentity, ev: &SourcedEvent) -> bool {
    settled.source == ev.source
        && Some(settled.incarnation.as_str()) == ev.incarnation.as_deref()
        && settled.event_id == ev.event.event_id
        && settled.seq == ev.event.seq
}

/// The session's stored checkpoint, decoded by brain-store only.
/// An undecodable stored blob is a resync from the empty cursor —
/// loud, never a silent reset that looks like one.
fn stored_cursor(session: &Session) -> Result<Cursor, BusError> {
    Cursor::decode_opt(session.cursor_blob.as_deref()).map_err(|e| BusError::ResyncRequired {
        reason: format!("stored session cursor unusable: {e}"),
        cursor: OpaqueCursor(Cursor::new().encode()),
    })
}

/// How many followable archived ids one resync notice names IN
/// TOTAL, oldest first across sources, however many sources a session
/// spans. Every count stays exact; a pull's next notice names the
/// rest. The seam envelope carries only the notice's headline.
const FOLLOWABLE_IDS_MAX: usize = 100;

/// The ONE archive-resync refusal (item 63, de0a F2): the notice
/// reports, per affected source, the exact count of archived events
/// the session was owed and (bounded by `FOLLOWABLE_IDS_MAX` across
/// the notice) their oldest ids as followable refs, and the recovery cursor is `base` with
/// ONLY the affected sources raised to just below their oldest LIVE
/// row (the gap's `resume_seq`: the window floor when no live row
/// lies under it, never past a live row). A source `base` already
/// has past that point stays there. It is a replay point, not an ack:
/// unaffected sources ride verbatim, nothing is checkpointed, and
/// an ack of what replays crosses the archived prefix
/// ([`brain_store::Bus::skippable_between`]).
fn archive_resync(base: &Cursor, gaps: &[(BrainName, brain_store::ArchiveGap)]) -> BusError {
    let mut recovery = base.clone();
    let mut parts = Vec::with_capacity(gaps.len() + 1);
    let mut id_budget = FOLLOWABLE_IDS_MAX;
    let total: u64 = gaps.iter().map(|(_, gap)| gap.eligible_archived).sum();
    parts.push(format!(
        "{total} archived event{}",
        if total == 1 { "" } else { "s" }
    ));
    for (local, gap) in gaps {
        let reached = recovery.incarnation(&gap.source) == Some(gap.incarnation.as_str())
            && recovery.position(&gap.source) >= gap.resume_seq;
        if !reached {
            recovery =
                recovery.with_recovery_position(&gap.source, gap.resume_seq, &gap.incarnation);
        }
        let refs: Vec<String> = gap
            .followable_ids
            .iter()
            .take(id_budget)
            .map(|id| format!("{local}:events:{id}"))
            .collect();
        id_budget -= refs.len();
        let more = gap.eligible_archived as usize - refs.len();
        let more = if more > 0 {
            format!(" (+{more} more)")
        } else {
            String::new()
        };
        parts.push(format!(
            "{count} archived event{plural} owed to this session in {local} \
             (seq {first}..={floor}) are past the live window and will not replay; \
             replay resumes at seq {resume}; followable: {refs}{more}",
            count = gap.eligible_archived,
            plural = if gap.eligible_archived == 1 { "" } else { "s" },
            first = gap.from_seq + 1,
            floor = gap.floor_seq,
            resume = gap.resume_seq,
            refs = refs.join(", "),
        ));
    }
    BusError::ResyncRequired {
        reason: format!("archive resync: {}", parts.join("; ")),
        cursor: OpaqueCursor(recovery.encode()),
    }
}

/// The refusal for every discontinuity one collection met: lost log
/// tails (the checkpoint is already lowered to the surviving head, so
/// `base` replays from there) and archive gaps ([`archive_resync`]).
fn resync_refusal(
    base: &Cursor,
    gaps: &[(BrainName, brain_store::ArchiveGap)],
    tails: &[LostTail],
) -> BusError {
    let mut parts = Vec::with_capacity(tails.len() + 1);
    let mut cursor = OpaqueCursor(base.encode());
    if !gaps.is_empty() {
        if let BusError::ResyncRequired {
            reason,
            cursor: resumed,
        } = archive_resync(base, gaps)
        {
            parts.push(reason);
            cursor = resumed;
        }
    }
    parts.extend(tails.iter().map(|t| {
        format!(
            "log tail lost: the checkpoint at seq {checkpoint} in {local} is ahead of the \
             head at seq {head}; replay resumes from seq {head}",
            checkpoint = t.checkpoint,
            local = t.local,
            head = t.head,
        )
    }));
    BusError::ResyncRequired {
        reason: parts.join("; "),
        cursor,
    }
}

/// One scanned source brain, with whether the session ATTACHES it
/// (the addressed route exists only there).
struct ScannedBrain {
    local: BrainName,
    brain: Arc<OpenBrain>,
    attached: bool,
}

/// Which of the archived events a collection matches it is still
/// owed. Its groups can lower the replay base below the position it
/// asked for, so an archived event is owed above that position,
/// unless it matches only through a group's filter; a group copy is
/// also owed until every group matching it has passed it.
struct Obligations<'a> {
    origin: &'a HostOrigin,
    session: &'a Session,
    requested: &'a Cursor,
    /// The collection's filters that no group of the session gates.
    ungated: &'a [NameSpec],
    groups: Vec<(Vec<NameSpec>, Cursor)>,
}

impl Obligations<'_> {
    fn open(&self, ev: &SourcedEvent) -> bool {
        let passed = |cursor: &Cursor| {
            ev.incarnation
                .as_deref()
                .is_some_and(|inc| bound_position(cursor, &ev.source, inc) >= ev.event.seq)
        };
        let recipient = ev.event.recipient_agent_id.as_deref();
        let notice = brain_store::is_retention_notice(&ev.event);
        // Addressed events, presence and retention notices are never
        // group copies.
        let copy = recipient.is_none()
            && ev.event.class != brain_store::EventClass::PresenceDelta
            && !notice;
        let mut grouped = false;
        for (filters, checkpoint) in &self.groups {
            if ev.matches_any_on_host(filters, self.origin) {
                grouped = true;
                if copy && !passed(checkpoint) {
                    return true;
                }
            }
        }
        let group_only = grouped
            && !notice
            && !ev.matches_any_on_host(self.ungated, self.origin)
            && !addressed_to(self.session, recipient);
        !group_only && !passed(self.requested)
    }

    /// The requested and then each group's position in one log
    /// lifetime; an archived event stays closed while none moves back.
    fn passed(&self, source: &BrainName, incarnation: &str) -> Vec<i64> {
        std::iter::once(self.requested)
            .chain(self.groups.iter().map(|(_, checkpoint)| checkpoint))
            .map(|cursor| bound_position(cursor, source, incarnation))
            .collect()
    }
}

/// Only an incarnation-bound position has passed anything.
fn bound_position(cursor: &Cursor, source: &BrainName, incarnation: &str) -> i64 {
    if cursor.incarnation(source) == Some(incarnation) {
        cursor.position(source)
    } else {
        0
    }
}

/// A session's unacked items (read states unresolved), the source
/// handles they were read from, and the brains that would not open.
struct CollectedInbox {
    items: Vec<(SourcedEvent, InboxItem)>,
    scanned: Vec<ScannedBrain>,
    skipped: Vec<BrainName>,
}

/// What both digest paths bound: complete counts, every unacked item in
/// preview priority order, and what a shown item's read state is looked
/// up with.
struct DigestMaterial {
    counts: Vec<(EventClass, u64)>,
    ordered: Vec<(SourcedEvent, InboxItem)>,
    scanned: Vec<ScannedBrain>,
    /// Brains the collection could not open.
    skipped: Vec<BrainName>,
    key: String,
}

/// Every event after `cursor` in one source, chunking
/// `page_after_matching` (which owns the pre-window
/// ResyncRequired refusal): an archived event in THIS source
/// resyncs the scan only when `eligible` — the caller's exact
/// delivery predicate for these events — accepts it, so one
/// brain's retention history cannot block another's delivery.
fn all_after(
    brain: &OpenBrain,
    cursor: &Cursor,
    eligible: &dyn Fn(&SourcedEvent) -> bool,
    agents: &[String],
    clear: &mut Option<brain_store::ClearArchive>,
) -> Result<Vec<SourcedEvent>, StoreError> {
    const CHUNK: usize = 512;
    let mut out = Vec::new();
    let mut cur = cursor.clone();
    // Later pages start further on: what they prove must not replace
    // the stretch from the caller's own position.
    let mut later = None;
    loop {
        let first = out.is_empty();
        let page = brain.partition.bus().page_after_matching_for(
            &cur,
            CHUNK,
            eligible,
            agents,
            if first { &mut *clear } else { &mut later },
        )?;
        if first {
            later = *clear;
        }
        match page.last() {
            None => break,
            Some(last) => {
                let (source, seq, full) =
                    (last.source.clone(), last.event.seq, page.len() == CHUNK);
                out.extend(page);
                if !full {
                    break;
                }
                let mut pos = cur.positions().clone();
                pos.insert(source, seq);
                cur = Cursor::from_positions(pos)?;
            }
        }
    }
    Ok(out)
}

fn bus_event(local: &BrainName, ev: &SourcedEvent) -> BusEvent {
    let incarnation = ev.incarnation.clone();
    let delivery_id = incarnation
        .as_ref()
        .map(|inc| format!("{inc}:{}", ev.event.event_id));
    BusEvent {
        event_id: ev.event.event_id.clone(),
        class: daemon_class(ev.event.class),
        tag: project_tag(local.as_str(), &ev.event.tags),
        preview: EventPreview::new(&ev.event.body),
        follow_ref: format!("{local}:events:{}", ev.event.event_id),
        at: ev.event.created_at.clone(),
        incarnation,
        delivery_id,
        settlement_target: None,
        generation: None,
        sender_agent_id: ev.event.agent_id.clone(),
        wake_eligible: false,
    }
}

/// One inbox item, `Unread` until [`AppState::resolve_read_states`]
/// says otherwise.
fn inbox_item(local: &BrainName, ev: &SourcedEvent) -> InboxItem {
    InboxItem {
        event_id: ev.event.event_id.clone(),
        class: daemon_class(ev.event.class),
        tag: project_tag(local.as_str(), &ev.event.tags),
        from: ev.event.agent_id.clone(),
        follow_ref: format!("{local}:events:{}", ev.event.event_id),
        item_ref: ev.event.item_id.map(|id| format!("{local}:items:{id}")),
        preview: EventPreview::new(&ev.event.body),
        state: InboxState::Unread,
        at: ev.event.created_at.clone(),
        settlement_target: None,
        generation: None,
    }
}

impl AppState {
    /// Restore cross-restart identity evidence for a cold session:
    /// seed its volatile sent slots from the durable `presented`
    /// rows of EVERY source in its checkpoint — not just the
    /// sources the current request happens to scan or resolve — so
    /// the first delivery or ack after a restart meets a later
    /// copy of a committed id at a different slot as the conflict
    /// it is, on the inbox, stream, and ack paths alike. Seeding
    /// is idempotent, so every entry point runs it before it
    /// registers deliveries or validates an ack. Checkpoint
    /// sources whose partition is gone seed nothing, and a source
    /// recreated under the checkpoint's name seeds nothing either
    /// (its incarnation no longer matches the binding).
    async fn seed_checkpoint_evidence(
        &self,
        session_id: &str,
        key: &str,
        stored: &Cursor,
    ) -> Result<(), BusError> {
        if stored.positions().is_empty() {
            return Ok(());
        }
        let mut brains: Vec<(BrainName, Arc<OpenBrain>)> = Vec::new();
        for source in stored.positions().keys() {
            let local = source.localize(&self.origin);
            if !self.partition_exists(&local).await {
                continue;
            }
            let brain = self
                .brain(&local)
                .await
                .map_err(|e| BusError::Internal(e.to_string()))?;
            if !brains.iter().any(|(_, b)| Arc::ptr_eq(b, &brain)) {
                brains.push((local, brain));
            }
        }
        // Seeding publishes evidence too (turn-6 F2): it lands
        // under the retirement guard, from handles proven
        // still-live there, so a retirement that swept a source
        // between the opens above and this insert cannot be
        // undone by reseeding the dead incarnation's slots. A
        // source no longer live simply seeds nothing.
        let open = self.retirement_read_guard().await;
        let live: Vec<Arc<OpenBrain>> = brains
            .iter()
            .filter(|pair| Self::handles_still_live(&open, std::slice::from_ref(pair)))
            .map(|(_, b)| b.clone())
            .collect();
        let seeded = self.bus_sessions().with(session_id, key, |d| {
            for brain in &live {
                brain
                    .partition
                    .bus()
                    .seed_sent_presented(stored, &mut d.sent)
                    .map_err(|e| map_store_err(e, stored))?;
            }
            Ok::<(), BusError>(())
        });
        drop(open);
        seeded
    }

    /// Expand `specs` into open source brains: exact names that
    /// exist, prefixes through the catalog at read time (a brain
    /// created after the subscription joins the next page, like
    /// think's read set). Catalog lookup uses the spec's LOCAL
    /// spelling on this host — a canonical-spelled subscription
    /// (`<user>/<host>/team/`) names the same local partitions —
    /// while the original specs still drive source/tag matching.
    /// Every catalog brain is ALSO a candidate source: matching is
    /// one namespace, so a tag-only subscription (`737_sim/`) can
    /// match an event in a differently named brain, and only
    /// scanning it lets the matcher see it. Only a brain a spec
    /// names exactly is fatal when it fails to open; a prefix member
    /// or candidate is skipped loudly, never fatal to the rest.
    async fn scanned_brains(
        &self,
        session: &Session,
        specs: &[NameSpec],
    ) -> Result<Vec<ScannedBrain>, BusError> {
        self.scanned_brains_with_sources(session, specs, &[], &mut Vec::new())
            .await
    }

    async fn scanned_brains_with_sources(
        &self,
        session: &Session,
        specs: &[NameSpec],
        extra_sources: &[BrainName],
        skipped: &mut Vec<BrainName>,
    ) -> Result<Vec<ScannedBrain>, BusError> {
        self.bus_sessions().count(|s| s.brain_scans += 1);
        let mut names: Vec<BrainName> = Vec::new();
        let mut named_exactly: HashSet<BrainName> = HashSet::new();
        for spec in specs {
            let expanded = match spec {
                NameSpec::Exact(n) => {
                    let local = n.localize(&self.origin);
                    if self.partition_exists(&local).await {
                        named_exactly.insert(local.clone());
                        vec![local]
                    } else {
                        Vec::new()
                    }
                }
                NameSpec::Prefix(p) => self
                    .catalog
                    .expand_prefix(&p.localize(&self.origin))
                    .map_err(|e| BusError::Internal(e.to_string()))?,
            };
            for n in expanded {
                if !names.contains(&n) {
                    names.push(n);
                }
            }
        }
        for src in extra_sources {
            let local = src.localize(&self.origin);
            if !names.contains(&local) && self.partition_exists(&local).await {
                names.push(local);
            }
        }
        // When `specs` is empty, tag/source matching is impossible; only
        // attached brains (for addressed traffic to a registered agent)
        // can ever satisfy delivery_eligibility.
        if !specs.is_empty() || (session.agent_id.is_some() && !session.attachments.is_empty()) {
            for entry in self
                .catalog
                .list()
                .map_err(|e| BusError::Internal(e.to_string()))?
            {
                if (!specs.is_empty() || session.covers(&entry.name))
                    && !names.contains(&entry.name)
                {
                    names.push(entry.name);
                }
            }
        }
        let mut out = Vec::with_capacity(names.len());
        for local in names {
            let attached = session.covers(&local);
            let brain = match self.brain(&local).await {
                Ok(b) => b,
                Err(e) if !named_exactly.contains(&local) => {
                    tracing::warn!(brain = %local, error = %e, "bus scan: skipping unopenable brain");
                    skipped.push(local);
                    continue;
                }
                Err(e) => return Err(BusError::Internal(e.to_string())),
            };
            out.push(ScannedBrain {
                local,
                brain,
                attached,
            });
        }
        Ok(out)
    }

    /// The replay base the inbox pulls from: the stored checkpoint,
    /// with every source this session was told an archive resync
    /// for lifted to its recovery position (only ever UP; an
    /// unaffected source is never touched).
    fn recovery_base(
        &self,
        session_id: &str,
        key: &str,
        session: &Session,
        stored: &Cursor,
    ) -> Cursor {
        self.bus_sessions()
            .align_scope(session_id, key, &eligibility_scope(session));
        let Some(told) = self.bus_sessions().recovery(session_id, key) else {
            return stored.clone();
        };
        let mut base = stored.clone();
        for (source, pos) in told.positions() {
            if let Some(inc) = told.incarnation(source) {
                // Higher within one incarnation, or ANY position in a
                // different one: positions of different incarnations
                // are incomparable, so a recreated source's recovery
                // must replace a stale checkpoint whose seq happens
                // to be larger (item 69 F2) - else the next pull
                // reconciles it back to zero and repeats the notice.
                if *pos > base.position(source) || base.incarnation(source) != Some(inc) {
                    base = base.with_recovery_position(source, *pos, inc);
                }
            }
        }
        base
    }

    /// The session's inbox specs: attachments + stored subscriptions.
    fn inbox_specs(session: &Session) -> Result<(Vec<NameSpec>, Vec<NameSpec>), BusError> {
        let mut subs = parse_specs(&session.subscriptions)?;
        // Group filters join eligibility/expansion; assignment gates delivery.
        for spec in parse_group_specs(&session.subscriptions)? {
            for f in &spec.filters {
                let ns = NameSpec::parse(f)
                    .map_err(|e| BusError::Internal(format!("invalid group filter {f:?}: {e}")))?;
                if !subs.contains(&ns) {
                    subs.push(ns);
                }
            }
        }
        let mut expand: Vec<NameSpec> =
            session.attachments.iter().map(|a| a.spec.clone()).collect();
        expand.extend(subs.iter().cloned());
        Ok((expand, subs))
    }

    /// THE delivery-eligibility predicate (item 63, de0a F1): is
    /// `ev` something this session's inbox can deliver - matched by
    /// a subscription (source or tag), or, when `addressed` and the
    /// session ATTACHES this source (`attached`), addressed to it?
    /// The inbox/subscribe collection and the ack's gap rule both
    /// ask THIS function, so a page the inbox delivers can never
    /// hold a gap its own ack refuses: a slot ineligible here is
    /// skippable at ack, an eligible unacked one is not.
    fn delivery_eligibility<'a>(
        &'a self,
        session: &'a Session,
        subs: &'a [NameSpec],
        attached: bool,
        addressed: bool,
    ) -> impl Fn(&SourcedEvent) -> bool + 'a {
        move |ev: &SourcedEvent| {
            ev.matches_any_on_host(subs, &self.origin)
                || (addressed
                    && attached
                    && addressed_to(session, ev.event.recipient_agent_id.as_deref()))
        }
    }

    /// The durable subscription and group checkpoints retention must
    /// respect: every retained session that can have an inbox (an
    /// expired session resumes from its checkpoint; an ended one never
    /// acks again), each role's state, and every durable group.
    fn durable_consumers(&self) -> Result<DurableConsumers, BusError> {
        let internal = |e: StoreError| BusError::Internal(e.to_string());
        let mut sessions = Vec::new();
        for restored in self.registry.restore_all().map_err(internal)? {
            let mut session = crate::state::session_from_restored(&restored);
            let role_state = match &restored.role {
                Some(role) => self
                    .registry
                    .role_state(role)
                    .map_err(internal)?
                    .map(|state| (role.clone(), state)),
                None => None,
            };
            let ended = restored
                .agent
                .as_ref()
                .is_some_and(|a| a.ended_at.is_some());
            // A role's checkpoint outlives its holder: the next
            // holder inherits it.
            let owner = match role_state {
                Some((role, state)) => {
                    session.subscriptions = state.subscriptions;
                    session.cursor_blob = state.cursor_blob;
                    format!("role:{role}")
                }
                None if ended => continue,
                None => agent_key(&restored.session_id, &session),
            };
            let addressed = session.agent_id.is_some() && !session.attachments.is_empty();
            if session.subscriptions.is_empty() && !addressed {
                continue;
            }
            let subs = match parse_specs(&session.subscriptions) {
                Ok(subs) => subs,
                Err(e) => {
                    tracing::warn!(session = %restored.session_id, error = %e, "retention: unreadable subscriptions hold nothing");
                    continue;
                }
            };
            // An unreadable checkpoint has passed nothing.
            let cursor = Cursor::decode_opt(session.cursor_blob.as_deref()).unwrap_or_default();
            sessions.push(DurableSession {
                target: brain_store::SettlementTarget::Broadcast { owner },
                session_id: restored.session_id,
                session,
                subs,
                cursor,
            });
        }
        self.load_groups()?;
        let guard = self.groups.lock().unwrap_or_else(|p| p.into_inner());
        let groups = guard
            .as_ref()
            .map(|reg| reg.snapshots())
            .unwrap_or_default()
            .into_iter()
            .filter(|snap| snap.scope.durability == brain_store::Durability::Durable)
            .map(|snap| DurableGroup {
                name: snap.scope.name,
                filters: snap
                    .scope
                    .filters
                    .iter()
                    .filter_map(|f| NameSpec::parse(f).ok())
                    .collect(),
                checkpoint: snap.checkpoint,
            })
            .collect();
        Ok(DurableConsumers { sessions, groups })
    }

    /// Lower every durable checkpoint that is ahead of `brain`'s head
    /// (the log was restored from an older copy, or lost its tail),
    /// so events appended at the reused seqs are delivered, and owe
    /// each affected session the notice.
    fn repair_lost_tail(&self, brain: &OpenBrain) -> Result<(), BusError> {
        let internal = |e: StoreError| BusError::Internal(e.to_string());
        let bus = brain.partition.bus();
        let head = bus.head_seq().map_err(internal)?;
        let incarnation = bus.source_incarnation().map_err(internal)?;
        let source = &brain.canonical;
        let local = source.localize(&self.origin);
        // The lowered blob and the position it was lowered from.
        let lowered = |blob: &[u8]| -> Option<(i64, Vec<u8>)> {
            let cursor = Cursor::decode(blob).ok()?;
            let pos = cursor.position(source);
            (cursor.incarnation(source) == Some(incarnation.as_str()) && pos > head).then(|| {
                let next = cursor.with_recovery_position(source, head, &incarnation);
                (pos, next.encode())
            })
        };
        let mut groups: Vec<(String, i64)> = Vec::new();
        self.load_groups()?;
        {
            let mut guard = self.groups.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(reg) = guard.as_mut() {
                for name in reg.group_names() {
                    if let Some(from) = reg.clamp_to_head(&name, source, &incarnation, head) {
                        groups.push((name, from));
                    }
                }
            }
        }
        for (name, _) in &groups {
            self.persist_group(name)?;
        }
        let mut repaired = !groups.is_empty();
        for restored in self.registry.restore_all().map_err(internal)? {
            let session = crate::state::session_from_restored(&restored);
            let mut from = None;
            if let Some(blob) = session.cursor_blob.as_deref() {
                if let Some((pos, next)) = lowered(blob) {
                    if self
                        .rewrite_checkpoint(&restored.session_id, blob, &next)
                        .map_err(internal)?
                    {
                        from = Some(pos);
                    }
                }
            }
            if let Some(role) = &restored.role {
                if let Some(blob) = self
                    .registry
                    .role_state(role)
                    .map_err(internal)?
                    .and_then(|state| state.cursor_blob)
                {
                    if let Some((pos, next)) = lowered(&blob) {
                        if self
                            .registry
                            .rewrite_role_cursor(role, &blob, &next)
                            .map_err(internal)?
                        {
                            from = from.max(Some(pos));
                        }
                    }
                }
            }
            // A group member hears of its group's lost tail too.
            if let Ok(specs) = parse_group_specs(&session.subscriptions) {
                let subscribed: Vec<String> = specs.iter().filter_map(group_spec_name).collect();
                for (name, pos) in &groups {
                    if subscribed.contains(name) {
                        from = from.max(Some(*pos));
                    }
                }
            }
            let Some(checkpoint) = from else {
                continue;
            };
            repaired = true;
            self.bus_sessions().note_lost_tail(
                &restored.session_id,
                &agent_key(&restored.session_id, &session),
                source,
                LostTail {
                    local: local.clone(),
                    checkpoint,
                    head,
                    streamed: false,
                },
            );
        }
        if repaired {
            // Evidence for the lost slots cannot settle their reuse.
            self.bus_sessions().forget_source(source);
            tracing::warn!(brain = %local, head, "checkpoints ahead of the log head lowered to it");
        }
        Ok(())
    }

    /// [`Self::repair_lost_tail`] at a fresh open, where a failure is
    /// reported and left for the next pull to retry.
    pub(crate) fn repair_lost_tail_logged(&self, brain: &OpenBrain) {
        if let Err(e) = self.repair_lost_tail(brain) {
            tracing::error!(brain = %brain.canonical, error = %e, "could not repair checkpoints ahead of the log head");
        }
    }

    /// Repair any source this session's checkpoint is ahead of, before
    /// a collection reads the checkpoint.
    async fn repair_lost_tails_of(&self, session_id: &str) -> Result<(), BusError> {
        let stored = stored_cursor(&self.session_snapshot(session_id))?;
        for (source, pos) in stored.positions() {
            let local = source.localize(&self.origin);
            if !self.partition_exists(&local).await {
                continue;
            }
            let brain = self
                .brain(&local)
                .await
                .map_err(|e| BusError::Internal(e.to_string()))?;
            let bus = brain.partition.bus();
            if bus.head_seq().is_ok_and(|head| *pos > head)
                && bus.source_incarnation().ok().as_deref() == stored.incarnation(source)
            {
                self.repair_lost_tail(&brain)?;
            }
        }
        Ok(())
    }

    /// The daemon's retention pass over one brain's log (A7): events
    /// past the live window are archived, except those a durable
    /// checkpoint has not passed; one the count half forces out is
    /// named to its owner by an overrun notice. `consumers` is filled
    /// on first need and reused across brains.
    pub(crate) fn sweep_retention(
        &self,
        local: &BrainName,
        brain: &OpenBrain,
        consumers: &mut Option<DurableConsumers>,
    ) -> Result<usize, String> {
        let caps = self.config.bus.caps();
        let now = chrono::Utc::now();
        let bus = brain.partition.bus();
        if !bus
            .has_sweep_candidates(now, &caps)
            .map_err(|e| e.to_string())?
        {
            return Ok(0);
        }
        // Holds that cannot be read archive nothing.
        if consumers.is_none() {
            *consumers = Some(self.durable_consumers().map_err(|e| e.to_string())?);
        }
        let consumers = consumers.as_ref().expect("filled above");
        let mut holds = Vec::with_capacity(consumers.sessions.len() + consumers.groups.len());
        for c in &consumers.sessions {
            let eligible =
                self.delivery_eligibility(&c.session, &c.subs, c.session.covers(local), true);
            holds.push(brain_store::RetentionHold {
                target: c.target.clone(),
                cursor: c.cursor.clone(),
                agents: receipt_agents(&c.session_id, &c.session),
                owes: Box::new(move |ev: &SourcedEvent| {
                    if brain_store::is_retention_notice(&ev.event) {
                        let to = ev.event.recipient_agent_id.as_deref();
                        notice_is_for(&c.session_id, &c.session, to)
                    } else {
                        ev.event.class != brain_store::EventClass::PresenceDelta && eligible(ev)
                    }
                }),
            });
        }
        for group in &consumers.groups {
            holds.push(brain_store::RetentionHold {
                target: brain_store::SettlementTarget::Group {
                    name: group.name.clone(),
                },
                cursor: group.checkpoint.clone(),
                agents: Vec::new(),
                // The same events a group ack settles.
                owes: Box::new(move |ev: &SourcedEvent| {
                    ev.event.class != brain_store::EventClass::PresenceDelta
                        && ev.event.recipient_agent_id.is_none()
                        && ev.matches_any_on_host(&group.filters, &self.origin)
                }),
            });
        }
        let report = bus
            .archive_sweep_held(now, &caps, &holds)
            .map_err(|e| e.to_string())?;
        for overrun in &report.overruns {
            tracing::warn!(
                brain = %local,
                target = %overrun.target.key(),
                needed_seq = overrun.needed_seq,
                window_floor_seq = overrun.window_floor_seq,
                "durable checkpoint overran the live window; notice appended"
            );
        }
        Ok(report.moved)
    }

    /// What this session is still OWED from one source (item 69 F3):
    /// [`AppState::delivery_eligibility`], minus ARCHIVED events a
    /// resync notice already covered (`seq` at or below the told
    /// floor of the live incarnation). The pull's pre-window check
    /// and gap report, and the ack's crossable-slot rule, all ask
    /// THIS predicate: a told archived event no longer re-refuses
    /// the replay and may be crossed by an ack; an archived eligible
    /// event never surfaced still resyncs the pull and still blocks
    /// the ack as a gap.
    fn owed_events<'a>(
        &'a self,
        session_id: &str,
        session: &'a Session,
        subs: &'a [NameSpec],
        brain: &OpenBrain,
        attached: bool,
        addressed: bool,
        surface: Surface,
    ) -> impl Fn(&SourcedEvent) -> bool + 'a {
        let key = agent_key(session_id, session);
        self.bus_sessions()
            .align_scope(session_id, &key, &eligibility_scope(session));
        let incarnation = brain.partition.bus().source_incarnation().ok();
        let (told, announced) = self.bus_sessions().surfaced(
            session_id,
            &key,
            &brain.canonical,
            incarnation.as_deref(),
            surface,
        );
        let eligible = self.delivery_eligibility(session, subs, attached, addressed);
        let session_id = session_id.to_string();
        move |ev: &SourcedEvent| {
            let owed = if brain_store::is_retention_notice(&ev.event) {
                notice_is_for(&session_id, session, ev.event.recipient_agent_id.as_deref())
            } else {
                eligible(ev)
            };
            owed && !(ev.event.archived_at.is_some()
                && (told.contains(&ev.event.seq) || announced.contains(&ev.event.seq)))
        }
    }

    /// Merged unacked eligible events from `scanned` after `base`:
    /// subscription-matched (source or tag), plus — when
    /// `addressed` — events addressed to the session's agent in
    /// attached brains. Read-only: no cursor ever moves here. The
    /// merged order is brain-store's `(source, seq)`. Replay reads
    /// after `base`; a resync cursor is built on `requested`, the
    /// caller's position before any lowering for its groups and
    /// before a live tail raised it past what it has merely read,
    /// which a later request could not lawfully present.
    #[allow(clippy::too_many_arguments)] // session id + snapshot ride together for receipt keys
    fn collect_unacked(
        &self,
        session_id: &str,
        session: &Session,
        scanned: &[ScannedBrain],
        base: &Cursor,
        requested: &Cursor,
        stored: &Cursor,
        subs: &[NameSpec],
        ungated: &[NameSpec],
        addressed: bool,
        surface: Surface,
    ) -> Result<Vec<SourcedEvent>, BusError> {
        let agents = receipt_agents(session_id, session);
        let mut pages = Vec::with_capacity(scanned.len());
        let mut gaps: Vec<(BrainName, brain_store::ArchiveGap)> = Vec::new();
        let obligations = self.obligations(session, requested, ungated)?;
        let key = agent_key(session_id, session);
        let scope = eligibility_scope(session);
        for sb in scanned {
            // The same predicate the filter below applies to
            // this source's events (its `attached` flag is the
            // per-source half of the addressed route): only an
            // archived event this predicate accepts may resync
            // the whole merged collection.
            let owed = self.owed_events(
                session_id,
                session,
                subs,
                &sb.brain,
                sb.attached,
                addressed,
                surface,
            );
            let eligible = |ev: &SourcedEvent| {
                owed(ev) && (ev.event.archived_at.is_none() || obligations.open(ev))
            };
            // Eligibility filters BEFORE the merge (b149 turn-5
            // F4): the merge's cross-source identity check only
            // ever sees rows this subscriber could be delivered,
            // so one event_id conflicting across two UNMATCHED
            // sources cannot block a subscription that reaches
            // neither copy. Conflict detection across eligible
            // rows — and against the session's sent evidence at
            // registration — is unchanged.
            // Paging from a reconciled base (2f7b turn-2 F5):
            // the store now resyncs EVERY direct replay of a
            // retired/legacy-unproven position, but the
            // daemon's own collection has already surfaced
            // that discontinuity at the subscribe gate (for a
            // supplied cursor) or owns the stored checkpoint
            // it is collecting the unacked remainder for (the
            // inbox) — so per source it reconciles first and
            // pages from the usable recovery position.
            let base_sb = sb
                .brain
                .partition
                .bus()
                .reconciled_cursor_for(base, &agents)
                .map_err(|e| map_store_err(e, stored))?;
            let incarnation = sb
                .brain
                .partition
                .bus()
                .source_incarnation()
                .map_err(|e| map_store_err(e, stored))?;
            let mut proof = Probed {
                passed: obligations.passed(&sb.brain.canonical, &incarnation),
                incarnation,
                filters: (subs.to_vec(), ungated.to_vec()),
                clear: brain_store::ClearArchive {
                    after: 0,
                    through: 0,
                },
            };
            let registry = self.bus_sessions();
            let known = registry.probed(session_id, &key, &sb.brain.canonical, &proof);
            let mut clear = known;
            let replayed = all_after(&sb.brain, &base_sb, &eligible, &agents, &mut clear);
            // What the stream rejected only because it had pointed at
            // it is still owed to a pull, so it proves nothing.
            let pointed_at = surface == Surface::Stream
                && !registry
                    .surfaced(
                        session_id,
                        &key,
                        &sb.brain.canonical,
                        Some(&proof.incarnation),
                        surface,
                    )
                    .1
                    .is_empty();
            if let Some(clear) = clear.filter(|_| clear != known && !pointed_at) {
                proof.clear = clear;
                registry.note_probed(session_id, &key, &scope, &sb.brain.canonical, proof);
            }
            let mut page = match replayed {
                Ok(page) => page,
                // An ELIGIBLE event past this position was archived:
                // not a refusal to repeat but a gap to reconcile.
                // Every affected source is collected (one converging
                // Resync), never just the first.
                Err(refusal @ StoreError::ResyncRequired { .. }) => {
                    let gap = sb
                        .brain
                        .partition
                        .bus()
                        .archive_gap_for(&base_sb, &agents, &eligible, FOLLOWABLE_IDS_MAX)
                        .map_err(|e| map_store_err(e, stored))?;
                    match gap {
                        Some(gap) => {
                            gaps.push((sb.local.clone(), gap));
                            continue;
                        }
                        None => return Err(map_store_err(refusal, stored)),
                    }
                }
                Err(e) => return Err(map_store_err(e, stored)),
            };
            self.bus_sessions()
                .count(|s| s.rows_read += page.len() as u64);
            page.retain(&eligible);
            pages.push(page);
        }
        let tails = self
            .bus_sessions()
            .take_lost_tails(session_id, &key, surface);
        if !gaps.is_empty() || !tails.is_empty() {
            // Only a pull hands the agent the ids, so only a pull
            // records them as told (see `owed_events`); it names what
            // the notice has room for and replays no further than the
            // first it could not.
            let mut id_budget = FOLLOWABLE_IDS_MAX;
            for (_, gap) in &mut gaps {
                gap.followable_ids.truncate(id_budget);
                let named = gap.followable_ids.len();
                id_budget -= named;
                match surface {
                    Surface::Pull => {
                        self.bus_sessions().note_told(
                            session_id,
                            &key,
                            &scope,
                            &gap.source,
                            &gap.incarnation,
                            &gap.eligible_seqs[..named],
                        );
                        if let Some(unnamed) = gap.eligible_seqs.get(named) {
                            gap.resume_seq = gap.resume_seq.min(unnamed - 1);
                        }
                    }
                    Surface::Stream => self.bus_sessions().note_announced(
                        session_id,
                        &key,
                        &scope,
                        &gap.source,
                        &gap.incarnation,
                        &gap.eligible_seqs,
                    ),
                    Surface::Envelope => {}
                }
            }
            return Err(resync_refusal(requested, &gaps, &tails));
        }
        // Every page was already filtered by its own source's
        // `eligible` above; the merge only orders.
        brain_store::merge_pages(pages).map_err(|e| map_store_err(e, stored))
    }

    /// Where this collection and the session's groups stand, read
    /// once per collection.
    fn obligations<'a>(
        &'a self,
        session: &'a Session,
        requested: &'a Cursor,
        ungated: &'a [NameSpec],
    ) -> Result<Obligations<'a>, BusError> {
        // By name, so that [`Obligations::passed`] lists them in the
        // same order however the subscriptions are spelled.
        let mut specs = parse_group_specs(&session.subscriptions)?;
        specs.sort_by_key(group_spec_name);
        let guard = self.groups.lock().unwrap_or_else(|p| p.into_inner());
        let groups = specs
            .iter()
            .filter_map(|spec| {
                let name = group_spec_name(spec)?;
                let checkpoint = guard.as_ref().and_then(|reg| reg.checkpoint(&name));
                let filters = spec
                    .filters
                    .iter()
                    .filter_map(|f| NameSpec::parse(f).ok())
                    .collect();
                Some((filters, checkpoint.unwrap_or_default()))
            })
            .collect();
        Ok(Obligations {
            origin: &self.origin,
            session,
            requested,
            ungated,
            groups,
        })
    }

    fn load_groups(&self) -> Result<(), BusError> {
        let mut guard = self.groups.lock().unwrap_or_else(|p| p.into_inner());
        if guard.is_some() {
            return Ok(());
        }
        let mut reg = brain_store::GroupRegistry::new();
        for row in self
            .registry
            .list_group_states()
            .map_err(|e| BusError::Internal(e.to_string()))?
        {
            let v: serde_json::Value =
                serde_json::from_str(&row.scope_json).unwrap_or(serde_json::json!({}));
            let filters: Vec<String> = v
                .get("filters")
                .and_then(|f| serde_json::from_value(f.clone()).ok())
                .unwrap_or_default();
            let durability = v
                .get("durability")
                .and_then(|d| d.as_str())
                .unwrap_or("durable");
            // Ephemeral groups are never restored (A11): rows written
            // by older builds are ignored, not replayed from seq 0.
            if durability == "ephemeral" {
                continue;
            }
            let spec = brain_store::SubscriptionSpec::new(
                filters,
                brain_store::DeliveryMode::Group(row.name.clone()),
                if durability == "ephemeral" {
                    brain_store::Durability::Ephemeral
                } else {
                    brain_store::Durability::Durable
                },
            )
            .map_err(|e| BusError::Internal(e.to_string()))?;
            let scope = spec.group_scope().expect("group");
            let checkpoint = Cursor::decode_opt(row.checkpoint_blob.as_deref())
                .map_err(|e| BusError::Internal(e.to_string()))?;
            reg.restore(brain_store::GroupSnapshot {
                scope,
                checkpoint,
                next_generation: row.next_generation,
                // Compat: rows written before last_settled was
                // persisted carry NULL — no shortcut, old behaviour.
                // A present-but-undecodable value is loud, like the
                // checkpoint blob above.
                last_settled: match row.last_settled_json.as_deref() {
                    None => None,
                    Some(s) => {
                        let id: brain_store::DeliveryIdentity = serde_json::from_str(s)
                            .map_err(|e| BusError::Internal(e.to_string()))?;
                        if id.target
                            != (brain_store::SettlementTarget::Group {
                                name: row.name.clone(),
                            })
                        {
                            return Err(BusError::Internal(format!(
                                "group {} last_settled targets {:?}",
                                row.name, id.target
                            )));
                        }
                        if id.seq < 1 || id.incarnation.is_empty() || id.generation.is_none() {
                            return Err(BusError::Internal(format!(
                                "group {} last_settled is malformed: {id:?}",
                                row.name
                            )));
                        }
                        Some(id)
                    }
                },
            });
        }
        // Re-seed volatile members from rehydrated live sessions so
        // a post-restart (or attach-only) digest/inbox sees the same
        // live set subscribe would have built, without the digest
        // path itself joining anything. Lease rides the session's
        // durable heartbeat (+ member window), never a fresh 24h.
        if let Ok(restored) = self.registry.restore_all() {
            let now = chrono::Utc::now().timestamp();
            for r in &restored {
                let (Some(agent), Some(state)) = (&r.agent, &r.state) else {
                    continue;
                };
                if agent.ended_at.is_some() {
                    continue;
                }
                let Ok(specs) = parse_group_specs(&state.subscriptions) else {
                    continue;
                };
                // Ephemeral groups are never re-seeded: they do not
                // survive a restart, and a later join recreates them
                // at the live tail (A11).
                let specs: Vec<_> = specs
                    .into_iter()
                    .filter(|s| s.durability == brain_store::Durability::Durable)
                    .collect();
                let lease = agent
                    .last_heartbeat_at
                    .timestamp()
                    .saturating_add(MEMBER_LEASE_SECS);
                for spec in &specs {
                    let _ = reg.join(&agent.agent_id, spec, lease, &Cursor::new());
                }
            }
            reg.prune_expired_members(now);
        }
        *guard = Some(reg);
        Ok(())
    }

    fn persist_group(&self, name: &str) -> Result<(), BusError> {
        self.persist_group_expected(name, None)
    }

    /// Persist one group with CAS against `expected` — the checkpoint
    /// blob as it was BEFORE the in-memory mutation being persisted
    /// (`None` = use the currently stored blob, for claim/join paths
    /// that re-read under the groups lock). Checkpoint, generation
    /// and `last_settled` land in ONE registry transaction, so the
    /// durable settled identity is the settlement receipt: a crash
    /// before it leaves nothing settled (redelivery), after it the
    /// settlement is complete and replayable idempotently.
    fn persist_group_expected(
        &self,
        name: &str,
        expected: Option<Option<Vec<u8>>>,
    ) -> Result<(), BusError> {
        // Hold the groups lock across snapshot + CAS publish so a
        // concurrent persist cannot interleave a stale snapshot
        // over a newer checkpoint/last_settled.
        let guard = self.groups.lock().unwrap_or_else(|p| p.into_inner());
        let snap = guard.as_ref().and_then(|g| g.snapshot(name));
        let Some(snap) = snap else { return Ok(()) };
        self.persist_snapshot_expected(name, &snap, expected)
    }

    /// Publish one caller-supplied snapshot with CAS against
    /// `expected`. Takes NO groups lock: callers that already hold
    /// it (claim/settlement commit paths) publish the exact snapshot
    /// they committed in memory, with no lock-drop window in which
    /// the unpersisted state could be observed or rolled back over
    /// a concurrent commit.
    fn persist_snapshot_expected(
        &self,
        name: &str,
        snap: &brain_store::GroupSnapshot,
        expected: Option<Option<Vec<u8>>>,
    ) -> Result<(), BusError> {
        // Ephemeral groups are volatile only (A11): never persisted.
        if snap.scope.durability == brain_store::Durability::Ephemeral {
            return Ok(());
        }
        let spec = brain_store::SubscriptionSpec::new(
            snap.scope.filters.clone(),
            brain_store::DeliveryMode::Group(snap.scope.name.clone()),
            snap.scope.durability,
        )
        .map_err(|e| BusError::Internal(e.to_string()))?;
        let current = self
            .registry
            .group_state(name)
            .map_err(|e| BusError::Internal(e.to_string()))?;
        // Test seam (cfg(test) only): land a concurrent persist
        // between the read above and the CAS below, so the CAS-loser
        // landed branch is exercised deterministically.
        #[cfg(test)]
        {
            let hook = PERSIST_SNAPSHOT_HOOK.lock().unwrap().remove(name);
            if let Some(hook) = hook {
                hook(self, name);
            }
        }
        let expected = match &expected {
            Some(exp) => exp.clone(),
            None => current.as_ref().and_then(|r| r.checkpoint_blob.clone()),
        };
        let last_settled_json = match &snap.last_settled {
            Some(id) => {
                Some(serde_json::to_string(id).map_err(|e| BusError::Internal(e.to_string()))?)
            }
            None => None,
        };
        // Encode the checkpoint ONCE: the already-durable check,
        // the CAS publish and the CAS-loser check all compare
        // against this one blob.
        let encoded = snap.checkpoint.encode();
        // Already durable (e.g. an idempotent replay re-publish):
        // skip the write entirely.
        if let Some(row) = &current {
            if row.checkpoint_blob.as_deref() == Some(&encoded[..])
                && row.last_settled_json == last_settled_json
                && row.next_generation == snap.next_generation
            {
                return Ok(());
            }
        }
        let ok = self
            .registry
            .publish_group_checkpoint(
                name,
                &group_scope_json(&spec),
                expected.as_deref(),
                &encoded,
                snap.next_generation,
                last_settled_json.as_deref(),
                chrono::Utc::now(),
            )
            .map_err(|e| BusError::Internal(e.to_string()))?;
        if !ok {
            // A concurrent persist may have already landed exactly
            // this snapshot (the CAS loser is then a no-op success);
            // anything else is a real conflict and refuses loudly.
            let now_row = self
                .registry
                .group_state(name)
                .map_err(|e| BusError::Internal(e.to_string()))?;
            let landed = now_row.as_ref().is_some_and(|row| {
                row.checkpoint_blob.as_deref() == Some(&encoded[..])
                    && row.last_settled_json == last_settled_json
                    && row.next_generation == snap.next_generation
            });
            if !landed {
                return Err(BusError::Internal(format!(
                    "group checkpoint CAS failed for {name}"
                )));
            }
        }
        Ok(())
    }

    /// Join this session (as its agent key) to every group it subscribes to.
    pub fn ensure_group_membership(
        &self,
        session_id: &str,
    ) -> Result<Vec<brain_store::SubscriptionSpec>, BusError> {
        let tail = self.group_live_tail_sync(session_id);
        self.ensure_group_membership_with_tail(session_id, &tail)
    }

    /// Sync live tail from the currently-open brains (best effort:
    /// an uncontended open-map read). Sync callers (inbox/digest
    /// gates) use this so even they never recreate an ephemeral
    /// group at seq 0; async entry points compute the full tail via
    /// [`AppState::group_live_tail`].
    fn group_live_tail_sync(&self, session_id: &str) -> Cursor {
        let session = self.session_snapshot(session_id);
        let Ok(specs) = parse_group_specs(&session.subscriptions) else {
            return Cursor::new();
        };
        if specs.is_empty() {
            return Cursor::new();
        }
        let filter_specs: Vec<NameSpec> = specs
            .iter()
            .flat_map(|s| s.filters.iter())
            .filter_map(|f| NameSpec::parse(f).ok())
            .collect();
        let open = self.open_brains_snapshot();
        let mut tail = Cursor::new();
        for brain in &open {
            if !filter_specs
                .iter()
                .any(|ns| brain_store::matches_on_host(ns, &brain.canonical, &[], &self.origin))
            {
                continue;
            }
            if let (Ok(head), Ok(inc)) = (
                brain.partition.bus().head_seq(),
                brain.partition.bus().source_incarnation(),
            ) {
                tail = tail.with_recovery_position(&brain.canonical, head, &inc);
            }
        }
        tail
    }

    /// [`AppState::ensure_group_membership`] with the live-tail cursor
    /// a (re)created EPHEMERAL group starts from (A11). All specs are
    /// scope-checked BEFORE any join mutates the registry, so a
    /// conflicting later entry leaves earlier groups untouched.
    pub fn ensure_group_membership_with_tail(
        &self,
        session_id: &str,
        live_tail: &Cursor,
    ) -> Result<Vec<brain_store::SubscriptionSpec>, BusError> {
        Ok(self
            .ensure_group_membership_with_tail_joins(session_id, live_tail)?
            .0)
    }

    /// Like [`AppState::ensure_group_membership_with_tail`] but also
    /// reports each group's join outcome (name, created,
    /// starts_at_live_tail) so subscribe surfaces can state A11 on
    /// the wire instead of discarding it.
    pub fn ensure_group_membership_with_tail_joins(
        &self,
        session_id: &str,
        live_tail: &Cursor,
    ) -> Result<(Vec<brain_store::SubscriptionSpec>, GroupJoins), BusError> {
        let session = self.session_snapshot(session_id);
        let specs = parse_group_specs(&session.subscriptions)?;
        if specs.is_empty() {
            return Ok((specs, Vec::new()));
        }
        self.load_groups()?;
        let member = agent_key(session_id, &session);
        let now = chrono::Utc::now().timestamp();
        let mut created: Vec<String> = Vec::new();
        let mut joins: GroupJoins = Vec::new();
        {
            let mut guard = self.groups.lock().unwrap_or_else(|p| p.into_inner());
            let reg = guard.as_mut().expect("loaded");
            reg.prune_expired_members(now);
            for spec in &specs {
                reg.check_scope(spec)
                    .map_err(|e| BusError::Internal(e.to_string()))?;
            }
            for spec in &specs {
                let join = reg
                    .join(&member, spec, now + MEMBER_LEASE_SECS, live_tail)
                    .map_err(|e| BusError::Internal(e.to_string()))?;
                if join.created {
                    created.push(group_spec_name(spec).expect("group"));
                }
                joins.push((group_spec_name(spec).expect("group"), join));
            }
        }
        for name in created {
            self.persist_group(&name)?;
        }
        Ok((specs, joins))
    }

    /// Async live-tail variant of
    /// [`AppState::ensure_group_membership_with_tail_joins`].
    pub async fn ensure_group_membership_at_tail_joins(
        &self,
        session_id: &str,
    ) -> Result<(Vec<brain_store::SubscriptionSpec>, GroupJoins), BusError> {
        let tail = self.group_live_tail(session_id).await;
        self.ensure_group_membership_with_tail_joins(session_id, &tail)
    }

    /// Validate subscription strings (syntax + group scope conflict
    /// against the live registry) WITHOUT persisting or joining
    /// anything — the refusal-at-subscribe pre-check every subscribe
    /// surface runs before it commits durable session state.
    pub fn precheck_subscriptions(&self, raw: &[String]) -> Result<(), BusError> {
        parse_specs(raw)?;
        let specs = parse_group_specs(raw)?;
        if specs.is_empty() {
            return Ok(());
        }
        self.load_groups()?;
        let guard = self.groups.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(reg) = guard.as_ref() {
            for spec in &specs {
                reg.check_scope(spec)
                    .map_err(|e| BusError::Internal(e.to_string()))?;
            }
        }
        Ok(())
    }

    /// Live tail across every source the session's group filters can
    /// reach: each scanned source positioned at its current head,
    /// incarnation-bound. Async entry points compute this before the
    /// sync join so ephemeral groups start at the tail, not seq 0.
    pub async fn group_live_tail(&self, session_id: &str) -> Cursor {
        let session = self.session_snapshot(session_id);
        let Ok(specs) = parse_group_specs(&session.subscriptions) else {
            return Cursor::new();
        };
        if specs.is_empty() {
            return Cursor::new();
        }
        let mut filter_specs: Vec<NameSpec> = Vec::new();
        for spec in &specs {
            for f in &spec.filters {
                if let Ok(ns) = NameSpec::parse(f) {
                    if !filter_specs.contains(&ns) {
                        filter_specs.push(ns);
                    }
                }
            }
        }
        let Ok(scanned) = self.scanned_brains(&session, &filter_specs).await else {
            return Cursor::new();
        };
        let mut tail = Cursor::new();
        for sb in &scanned {
            if let (Ok(head), Ok(inc)) = (
                sb.brain.partition.bus().head_seq(),
                sb.brain.partition.bus().source_incarnation(),
            ) {
                tail = tail.with_recovery_position(&sb.brain.canonical, head, &inc);
            }
        }
        tail
    }

    /// Ensure membership starting ephemeral groups at the live tail.
    pub async fn ensure_group_membership_at_tail(
        &self,
        session_id: &str,
    ) -> Result<Vec<brain_store::SubscriptionSpec>, BusError> {
        let tail = self.group_live_tail(session_id).await;
        self.ensure_group_membership_with_tail(session_id, &tail)
    }

    /// Disconnect this session's member from every group (unsubscribe,
    /// stream exit, agent end): dissolved ephemeral groups vanish;
    /// durable checkpoints are untouched.
    pub fn disconnect_group_member(&self, session_id: &str) {
        let session = self.session_snapshot(session_id);
        let member = agent_key(session_id, &session);
        self.disconnect_member_everywhere(&member);
    }

    pub fn disconnect_member_everywhere(&self, member: &str) {
        if self.load_groups().is_err() {
            return;
        }
        let mut guard = self.groups.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(reg) = guard.as_mut() {
            reg.disconnect_everywhere(member);
        }
    }

    /// An ended member releases what it holds and leaves every group,
    /// so another member is offered the event at once. A dropped
    /// stream only disconnects: its assignment runs out its lease.
    pub(crate) fn end_group_member(&self, member: &str) {
        if self.load_groups().is_err() {
            return;
        }
        {
            let mut guard = self.groups.lock().unwrap_or_else(|p| p.into_inner());
            let Some(reg) = guard.as_mut() else {
                return;
            };
            for name in reg.group_names() {
                let held = reg
                    .outstanding(&name)
                    .filter(|a| a.assignee == member)
                    .and_then(|a| a.identity.generation);
                if let Some(generation) = held {
                    if let Err(e) = reg.release(&name, member, generation) {
                        tracing::warn!(group = %name, error = %e, "could not release an ended member's assignment");
                    }
                }
            }
        }
        self.disconnect_member_everywhere(member);
    }

    /// Disconnect this session's member from groups it no longer
    /// subscribes to (a subscription replacement that dropped them).
    pub fn leave_unsubscribed_groups(&self, session_id: &str, keep: &[String]) {
        let session = self.session_snapshot(session_id);
        let member = agent_key(session_id, &session);
        if self.load_groups().is_err() {
            return;
        }
        let mut guard = self.groups.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(reg) = guard.as_mut() {
            let names = reg.group_names();
            for name in names {
                if !keep.contains(&name) {
                    reg.disconnect(&name, &member);
                }
            }
        }
    }

    /// Every group whose filters match `ev` (multi-group overlap:
    /// each matching group is an independent obligation, A9).
    fn group_matches(
        &self,
        session: &Session,
        ev: &SourcedEvent,
    ) -> Vec<brain_store::SubscriptionSpec> {
        // An overrun notice is addressed to the group's members, never
        // work one of them claims for the group.
        if brain_store::is_retention_notice(&ev.event) {
            return Vec::new();
        }
        let Ok(specs) = parse_group_specs(&session.subscriptions) else {
            return Vec::new();
        };
        specs
            .into_iter()
            .filter(|spec| {
                let ns: Vec<NameSpec> = spec
                    .filters
                    .iter()
                    .filter_map(|f| NameSpec::parse(f).ok())
                    .collect();
                !ns.is_empty() && ev.matches_any_on_host(&ns, &self.origin)
            })
            .collect()
    }

    fn broadcast_match(&self, session: &Session, ev: &SourcedEvent) -> bool {
        let Ok(subs) = parse_specs(&session.subscriptions) else {
            return false;
        };
        ev.matches_any_on_host(&subs, &self.origin)
    }

    /// Assignment gate for ONE named group: deliver=true with the
    /// generation iff this member is (or becomes) the assignee.
    /// Broadcast overlap is the caller's concern: it delivers the
    /// broadcast copy independently (A9), never instead of this gate.
    fn group_gate_for_inner(
        &self,
        session_id: &str,
        session: &Session,
        ev: &SourcedEvent,
        name: &str,
        membership_ensured: bool,
    ) -> Result<(bool, Option<u64>), BusError> {
        if ev.event.class == brain_store::EventClass::PresenceDelta {
            return Ok((false, None));
        }
        // Addressed events are owed to their addressee only, as
        // addressed work: they are never group work (for anyone), so
        // the group checkpoint never has to cross or claim them.
        if ev.event.recipient_agent_id.is_some() {
            return Ok((false, None));
        }
        // A4 routing fence: a superseded role holder claims no
        // group assignment (digest-only reads stay exempt).
        if self.role_fenced(session_id) {
            return Ok((false, None));
        }
        if !membership_ensured {
            self.ensure_group_membership(session_id)?;
        }
        let member = agent_key(session_id, session);
        let now = chrono::Utc::now().timestamp();
        // Fast-path settled and already-assigned checks under the groups
        // lock before touching SQLite or isolating rollback state.
        let mut guard = self.groups.lock().unwrap_or_else(|p| p.into_inner());
        let reg = guard.as_mut().expect("loaded");
        // Re-fence under the groups lock (closes the entry TOCTOU).
        if self.role_fenced(session_id) {
            return Ok((false, None));
        }
        if reg.is_settled(name, ev) {
            return Ok((false, None));
        }
        if let Some(out) = reg.outstanding(name) {
            // Mirror peek_deliverable: a live lease and the full
            // (source, incarnation, event_id) identity must match;
            // an expired lease falls through to a fresh claim.
            if out.lease_until > now {
                if out.assignee == member
                    && out.identity.event_id == ev.event.event_id
                    && out.identity.source == ev.source
                    && out.identity.incarnation == ev.incarnation.clone().unwrap_or_default()
                {
                    return Ok((true, out.identity.generation));
                }
                return Ok((false, None));
            }
        }
        // Pre-claim durable state for the CAS expected blob (read
        // under the groups lock, so no settlement can land between
        // the read and the claim), and a single-group backup so a
        // failed claim-persist rolls the in-memory assignment back
        // instead of leaking an unpersisted generation.
        let pre_blob = self
            .registry
            .group_state(name)
            .map_err(|e| BusError::Internal(e.to_string()))?
            .and_then(|r| r.checkpoint_blob);
        let backup = reg.isolate_group(name);
        match reg
            .claim_assignment(name, ev, &member, now, now + ASSIGNMENT_LEASE_SECS)
            .map_err(|e| BusError::Internal(e.to_string()))?
        {
            Some(a) => {
                // Persist the bumped generation before delivery so a
                // restart cannot reissue the same generation to a new
                // holder — WITHOUT dropping the groups lock, so the
                // unpersisted assignment is never observable through
                // the fast path and a failure rolls back in place.
                let gen = a.identity.generation;
                let snap = reg.snapshot(name).expect("claimed group");
                if let Err(e) = self.persist_snapshot_expected(name, &snap, Some(pre_blob)) {
                    reg.restore_from(&backup, name);
                    return Err(e);
                }
                Ok((true, gen))
            }
            None => Ok((false, None)),
        }
    }

    /// Digest visibility gate (DESIGN 15.5a): a group-only event is
    /// visible in a digest only to its current assignee (or the
    /// deterministic would-be assignee when unassigned). Read-only
    /// peek — digest is presentation, never a handoff: it claims
    /// nothing and settles nothing. Broadcast-matched and
    /// non-group events are unaffected.
    fn digest_group_visible(
        &self,
        session_id: &str,
        session: &Session,
        ev: &SourcedEvent,
    ) -> Result<bool, BusError> {
        let matches = self.group_matches(session, ev);
        if matches.is_empty() {
            return Ok(true);
        }
        if self.broadcast_match(session, ev) {
            return Ok(true);
        }
        // Addressed events reach a digest as group work for nobody:
        // group-only subscribers see them only when addressed to
        // them (broadcast/addressed subscribers already returned
        // true above, exactly as inbox delivery delivers them).
        if ev.event.recipient_agent_id.is_some() {
            return Ok(addressed_to(
                session,
                ev.event.recipient_agent_id.as_deref(),
            ));
        }
        // Presence deltas are broadcast-only and never delivered as
        // group work in inbox_page or subscribe.
        if ev.event.class == brain_store::EventClass::PresenceDelta {
            return Ok(false);
        }
        let member = agent_key(session_id, session);
        let now = chrono::Utc::now().timestamp();
        // Load persisted group state on first use (restart / attach-only
        // subscribe): without this, every group event is hidden until
        // some other path happens to load the registry. Membership
        // itself is seeded from rehydrated sessions in load_groups and
        // refreshed for this caller by digest_material's ensure.
        self.load_groups()?;
        let guard = self.groups.lock().unwrap_or_else(|p| p.into_inner());
        let Some(reg) = guard.as_ref() else {
            return Ok(false);
        };
        Ok(matches.iter().any(|spec| {
            let name = group_spec_name(spec).expect("group");
            reg.peek_deliverable(&name, ev, &member, now)
        }))
    }

    /// Whether group `name`'s delivery of `ev` is still owed to this
    /// member: the read-only counterpart of
    /// [`AppState::group_gate_for_inner`], claiming nothing.
    fn group_still_owes(
        &self,
        session_id: &str,
        session: &Session,
        ev: &SourcedEvent,
        name: &str,
    ) -> Result<bool, BusError> {
        if ev.event.class == brain_store::EventClass::PresenceDelta
            || ev.event.recipient_agent_id.is_some()
            || self.role_fenced(session_id)
        {
            return Ok(false);
        }
        self.load_groups()?;
        let member = agent_key(session_id, session);
        let now = chrono::Utc::now().timestamp();
        let guard = self.groups.lock().unwrap_or_else(|p| p.into_inner());
        Ok(guard
            .as_ref()
            .is_some_and(|reg| reg.peek_deliverable(name, ev, &member, now)))
    }

    /// Target-aware ack (A9/A12): group target settles the durable group
    /// checkpoint via CAS; legacy (no target) delegates to the session ack.
    pub async fn ack_targeted(
        &self,
        session_id: &str,
        ack: TargetedAck,
    ) -> Result<OpaqueCursor, BusError> {
        let Some(target_str) = ack.target.clone() else {
            if ack.generation.is_some() {
                return Err(BusError::StaleGeneration(
                    "generation without settlement target".into(),
                ));
            }
            return EventSource::ack(self, session_id, &ack.event_ids).await;
        };
        let target = brain_store::SettlementTarget::parse(&target_str)
            .map_err(|e| BusError::Internal(e.to_string()))?;
        let brain_store::SettlementTarget::Group { name } = target else {
            // Broadcast target: the owner must be the acking member
            // and no assignment generation may ride on it (A9).
            let brain_store::SettlementTarget::Broadcast { owner } = target else {
                unreachable!("two target kinds");
            };
            if ack.generation.is_some() {
                return Err(BusError::StaleGeneration(
                    "broadcast ack must not name an assignment generation".into(),
                ));
            }
            let session0 = self.session(session_id);
            if owner != agent_key(session_id, &session0) {
                return Err(BusError::Internal(format!(
                    "broadcast target owner {owner:?} is not the acking member"
                )));
            }
            return self
                .ack_broadcast_explicit(session_id, &ack.event_ids)
                .await;
        };
        if ack.event_ids.is_empty() {
            return Err(BusError::Internal("group ack requires event_ids".into()));
        }
        // Group acks must name their assignment generation (A10):
        // omitting it must never fall back to the server's current
        // generation. Generations are 1-based; 0 is equally stale.
        if ack.generation.is_none_or(|g| g == 0) {
            return Err(BusError::StaleGeneration(
                "group ack requires the assignment generation".into(),
            ));
        }
        // A4 settlement fence: a superseded role holder settles nothing.
        if self.role_fenced(session_id) {
            return Err(BusError::Internal(format!(
                "role fenced for session {session_id}: group ack refused"
            )));
        }
        let session = self.session(session_id);
        self.ensure_group_membership_at_tail(session_id).await?;
        self.load_groups()?;
        let member = agent_key(session_id, &session);
        let resolved = self
            .resolve_for_session(session_id, &session, &ack.event_ids, false, true)
            .await?;
        let now = chrono::Utc::now().timestamp();
        // ── Atomic-or-recoverable settlement ─────────────────────
        // Validate + settle the WHOLE batch on a trial registry
        // first: any refusal (stale generation, group-owed gap,
        // incarnation mismatch) settles nothing, in memory or on
        // disk. Only a fully validated trial is swapped in and then
        // published ONCE with CAS against the pre-settlement blob;
        // checkpoint+generation+last_settled land in one registry
        // transaction (the durable receipt). A publish failure rolls
        // the in-memory group back to its pre-settlement state, and
        // a crash before the publish simply redelivers — settlement
        // is never half-visible.
        let group_filters: Vec<String> = {
            let from_session = parse_group_specs(&session.subscriptions)?
                .into_iter()
                .find(|s| group_spec_name(s).as_deref() == Some(name.as_str()))
                .and_then(|s| s.group_scope())
                .map(|sc| sc.filters);
            match from_session {
                Some(f) => f,
                None => {
                    let guard = self.groups.lock().unwrap_or_else(|p| p.into_inner());
                    guard
                        .as_ref()
                        .and_then(|g| g.snapshot(&name))
                        .map(|snap| snap.scope.filters)
                        .unwrap_or_default()
                }
            }
        };
        let filter_specs: Vec<NameSpec> = group_filters
            .iter()
            .filter_map(|f| NameSpec::parse(f).ok())
            .collect();
        let origin = self.origin.clone();
        let eligible = move |e: &SourcedEvent| {
            // Group-owed = group-filter-matched work that is neither
            // a presence notification nor addressed work (addressed
            // events settle on their addressee's personal cursor,
            // never the group checkpoint — same rule as the claim gate).
            e.event.class != brain_store::EventClass::PresenceDelta
                && e.event.recipient_agent_id.is_none()
                && e.matches_any_on_host(&filter_specs, &origin)
        };
        let live_sources: Vec<(BrainName, Arc<OpenBrain>)> = resolved
            .iter()
            .map(|(_, brain, local)| (local.clone(), brain.clone()))
            .collect();
        let open = self.settlement_guard().await;
        // Re-fence under the settlement guard (closes the TOCTOU
        // between the entry check and settlement).
        if self.role_fenced(session_id) {
            return Err(BusError::Internal(format!(
                "role fenced for session {session_id}: group ack refused"
            )));
        }
        if !Self::handles_still_live(&open, &live_sources) {
            return Err(BusError::Internal(format!(
                "stale group ack for session {session_id}: a source was retired"
            )));
        }
        // Delivery evidence: every named event must have been
        // delivered to THIS session (registered at inbox/stream
        // handoff), or be the persisted last-settled replay, or
        // already sit at/below the group checkpoint in the same
        // incarnation. An undelivered group ack refuses here.
        {
            let delivered = self
                .bus_sessions()
                .delivered_for(session_id, &member, &ack.event_ids);
            let guard = self.groups.lock().unwrap_or_else(|p| p.into_inner());
            let reg = guard.as_ref().expect("loaded");
            for (ev, _brain, _local) in &resolved {
                if delivered.contains_key(ev.event.event_id.as_str()) {
                    continue;
                }
                let replay = reg
                    .last_settled(&name)
                    .is_some_and(|s| settled_identity_matches(&s, ev))
                    || reg.is_settled(&name, ev);
                if !replay {
                    return Err(BusError::ForeignEvent(ev.event.event_id.clone()));
                }
            }
        }
        // The groups lock is held across trial + swap (the trial's
        // DB reads are sync), so no concurrent claim can interleave
        // between validation and the in-memory commit; the durable
        // publish follows under the settlement guard above.
        let mut groups_guard = self.groups.lock().unwrap_or_else(|p| p.into_inner());
        // CAS expected blob read under the groups lock: no claim or
        // settlement can land between this read and the commit below.
        let pre_blob = self
            .registry
            .group_state(&name)
            .map_err(|e| BusError::Internal(e.to_string()))?
            .and_then(|r| r.checkpoint_blob);
        let backup = groups_guard.as_ref().expect("loaded").isolate_group(&name);
        let mut trial = backup.clone();
        for (ev, brain, local) in &resolved {
            let map_err = |e: StoreError| match e {
                StoreError::StaleGeneration { .. } => BusError::StaleGeneration(e.to_string()),
                StoreError::AckGap { .. } => BusError::Internal(e.to_string()),
                other => BusError::Internal(other.to_string()),
            };
            // A checkpoint earned against a retired incarnation of
            // this source retires to zero before anything else: the
            // replacement log redelivers from its start.
            if let Some(inc) = &ev.incarnation {
                trial.retire_mismatched_source(&name, &ev.source, inc);
            }
            // Persisted replay (15.5b): identity built from the
            // resolved event, equality against the stored settled
            // identity verifies target/source/incarnation/seq/gen.
            if let Some(settled) = trial.last_settled(&name) {
                // The replay gate keys on the full non-generation
                // identity (source, incarnation, event_id, seq): an
                // event_id duplicated on another source/incarnation
                // is NOT this settled delivery and must fall through
                // to the live-outstanding path below, not refuse here.
                if settled_identity_matches(&settled, ev) {
                    let constructed = brain_store::DeliveryIdentity::for_event(
                        brain_store::SettlementTarget::Group { name: name.clone() },
                        ev,
                        ack.generation,
                    )
                    .map_err(|e| BusError::Internal(e.to_string()))?;
                    if constructed != settled {
                        return Err(BusError::StaleGeneration(format!(
                            "group {name} settled identity {settled:?}, ack names {constructed:?}"
                        )));
                    }
                    trial
                        .settle_ack(&name, ev, &constructed, &member, now)
                        .map_err(map_err)?;
                    continue;
                }
            }
            // Only the LAST settled identity is journaled, so only
            // its replay (handled above) is verifiable: an ack for an
            // older settled event cannot have its generation checked
            // and refuses as stale below (settles nothing; the event
            // is already settled, so no work is lost).
            let Some(out) = trial.outstanding(&name) else {
                return Err(BusError::StaleGeneration(format!(
                    "group {name} has no outstanding assignment"
                )));
            };
            if out.identity.event_id != ev.event.event_id {
                return Err(BusError::StaleGeneration(format!(
                    "outstanding assignment is for {}, not {}",
                    out.identity.event_id, ev.event.event_id
                )));
            }
            let identity = brain_store::DeliveryIdentity::for_event(
                brain_store::SettlementTarget::Group { name: name.clone() },
                ev,
                ack.generation,
            )
            .map_err(|e| BusError::Internal(e.to_string()))?;
            // Skip slots proven against the GROUP's own scope on the
            // event's own source: a group-owed slot is never in this
            // set, so it still refuses as a gap inside settle.
            let from = trial
                .checkpoint(&name)
                .map(|c| c.position(&ev.source))
                .unwrap_or(0);
            let crossable = brain
                .partition
                .bus()
                .skippable_between(from, ev.event.seq, &eligible)
                .map_err(|e| BusError::Internal(e.to_string()))?;
            let mut skip = brain_store::SkipSlots::new();
            if !crossable.is_empty() {
                skip.insert(ev.source.clone(), crossable);
            }
            match trial.settle_ack_skipping(&name, ev, &identity, &member, now, &skip) {
                Ok(_) => {}
                // A gap at an ARCHIVED slot can never be delivered
                // again: the refusal names it and moves the group
                // checkpoint past it (see `surface_group_gap`).
                Err(StoreError::AckGap { expected, .. }) => {
                    // Verify the gapped slot itself is archived (a
                    // live slot below the floor keeps the plain gap).
                    let archived = brain
                        .partition
                        .bus()
                        .is_archived_seq(expected)
                        .map_err(|e| BusError::Internal(e.to_string()))?;
                    if !archived {
                        return Err(map_err(StoreError::AckGap {
                            source_brain: ev.source.to_string(),
                            event_id: ev.event.event_id.clone(),
                            expected,
                            found: ev.event.seq,
                        }));
                    }
                    return Err(self.surface_group_gap(
                        groups_guard.as_mut().expect("loaded"),
                        &name,
                        (local, brain),
                        ev,
                        &eligible,
                        pre_blob,
                    ));
                }
                Err(e) => return Err(map_err(e)),
            }
        }
        let trial_snap = trial.snapshot(&name);
        {
            let reg = groups_guard.as_mut().expect("loaded");
            reg.restore_from(&trial, &name);
            // Publish the exact trial snapshot WITHOUT dropping the
            // groups lock: no concurrent claim can observe the
            // unpersisted settlement, and a failure rolls back in
            // place (still under the lock, so the guard is exact).
            let snap = trial_snap.clone().expect("trial group");
            if let Err(e) = self.persist_snapshot_expected(&name, &snap, Some(pre_blob)) {
                if reg.snapshot(&name) == trial_snap {
                    reg.restore_from(&backup, &name);
                }
                return Err(e);
            }
        }
        drop(groups_guard);
        drop(open);
        self.release_settled(session_id, &session, &stored_cursor(&session)?);
        let cp = {
            let guard = self.groups.lock().unwrap_or_else(|p| p.into_inner());
            guard
                .as_ref()
                .and_then(|g| g.checkpoint(&name))
                .unwrap_or_default()
        };
        Ok(OpaqueCursor(cp.encode()))
    }

    /// The refusal for a group ack of `ev` that an archived, group-owed
    /// event stands behind. It names the archived events after the
    /// group checkpoint, oldest first and at most one notice's worth,
    /// and publishes the checkpoint past exactly the ones named: they
    /// are past the live window and will never be delivered, so a
    /// later ack crosses them and no restart refuses over them again.
    /// It stops short of any owed event that is still live.
    fn surface_group_gap(
        &self,
        reg: &mut brain_store::GroupRegistry,
        name: &str,
        (local, brain): (&BrainName, &OpenBrain),
        ev: &SourcedEvent,
        eligible: &dyn Fn(&SourcedEvent) -> bool,
        pre_blob: Option<Vec<u8>>,
    ) -> BusError {
        let internal = |e: StoreError| BusError::Internal(e.to_string());
        let bus = brain.partition.bus();
        let incarnation = match bus.source_incarnation() {
            Ok(incarnation) => incarnation,
            Err(e) => return internal(e),
        };
        let backup = reg.isolate_group(name);
        reg.retire_mismatched_source(name, &ev.source, &incarnation);
        let from = reg.checkpoint(name).map_or(0, |cp| cp.position(&ev.source));
        let at = Cursor::new().with_recovery_position(&ev.source, from, &incarnation);
        let found = bus
            .skippable_between(from, ev.event.seq, eligible)
            .and_then(|crossable| {
                let gap = bus.archive_gap_for(&at, &[], eligible, FOLLOWABLE_IDS_MAX)?;
                Ok((crossable, gap))
            });
        let (crossable, gap) = match found {
            Ok((crossable, Some(gap))) => (crossable, gap),
            Ok((_, None)) => {
                reg.restore_from(&backup, name);
                return BusError::Internal(format!(
                    "group {name} has no archived event behind {}",
                    ev.event.event_id
                ));
            }
            Err(e) => {
                reg.restore_from(&backup, name);
                return internal(e);
            }
        };
        let named: BTreeMap<i64, &str> = gap
            .eligible_seqs
            .iter()
            .copied()
            .zip(gap.followable_ids.iter().map(String::as_str))
            .collect();
        let mut floor = from;
        let mut refs = Vec::new();
        for slot in from + 1..ev.event.seq {
            if let Some(id) = named.get(&slot) {
                refs.push(format!("{local}:events:{id}"));
                floor = slot;
            } else if !crossable.contains(&slot) {
                break;
            }
        }
        reg.cross_archived(name, &ev.source, &incarnation, floor);
        let snap = reg.snapshot(name).expect("loaded group");
        if let Err(e) = self.persist_snapshot_expected(name, &snap, Some(pre_blob)) {
            reg.restore_from(&backup, name);
            return e;
        }
        let more = gap
            .eligible_seqs
            .iter()
            .filter(|seq| **seq > floor && **seq < ev.event.seq)
            .count();
        let more = match more {
            0 => "ack again to settle".to_string(),
            n => format!("ack again: {n} more archived events are not yet named"),
        };
        BusError::ResyncRequired {
            reason: format!(
                "group {name} checkpoint was behind {count} archived events in {local} \
                 (retention overrun, they will not replay) and now stands at seq {floor}, \
                 follow the refs: {refs}; {more}",
                count = refs.len(),
                refs = refs.join(", "),
            ),
            cursor: OpaqueCursor(snap.checkpoint.encode()),
        }
    }

    /// One merged page of the session's unacked inbox (see the E5
    /// region notes for the routing rule), at most `limit` items in
    /// merged `(source, seq)` order. A page NEVER advances the
    /// cursor. Returning the page IS the handoff to the agent, so
    /// the returned events are registered delivered+sent (marking
    /// sent never advances anything either) — that is what makes a
    /// later `ack` of exactly these ids lawful. Events beyond the
    /// page are not registered.
    pub async fn inbox_page(
        &self,
        session_id: &str,
        limit: usize,
    ) -> Result<Vec<InboxItem>, BusError> {
        let page = self.inbox_page_with_remaining(session_id, limit).await?;
        Ok(page.items)
    }

    /// [`AppState::inbox_page`] with the count of what the page left
    /// behind.
    pub async fn inbox_page_with_remaining(
        &self,
        session_id: &str,
        limit: usize,
    ) -> Result<InboxPage, BusError> {
        self.repair_lost_tails_of(session_id).await?;
        let session = self.session(session_id);
        let key = agent_key(session_id, &session);
        // Cold-session identity first: the page is registered
        // against evidence seeded from the WHOLE checkpoint, so a
        // restarted session's first pull cannot deliver (and then
        // ack) a second copy of a committed id.
        let stored = stored_cursor(&session)?;
        self.seed_checkpoint_evidence(session_id, &key, &stored)
            .await?;
        let CollectedInbox {
            items: collected,
            scanned,
            ..
        } = match self
            .collect_inbox_scanned(session_id, &session, Surface::Pull)
            .await
        {
            Ok(got) => got,
            // The notice IS this pull's answer; the recovery
            // positions it names become the replay base of the
            // next pull, so the refusal is never the same twice.
            Err(BusError::ResyncRequired { reason, cursor }) => {
                if let Ok(surfaced) = Cursor::decode(cursor.as_bytes()) {
                    self.bus_sessions().note_recovery(
                        session_id,
                        &key,
                        &eligibility_scope(&session),
                        &surfaced,
                    );
                }
                return Err(BusError::ResyncRequired { reason, cursor });
            }
            Err(e) => return Err(e),
        };
        let has_groups = parse_group_specs(&session.subscriptions)
            .map(|g| !g.is_empty())
            .unwrap_or(false);
        let mut group_membership_ensured = false;
        let mut page: Vec<(SourcedEvent, InboxItem)> = Vec::new();
        let mut remaining = 0;
        for (ev, item) in collected.into_iter() {
            // One logical delivery per matching target (A9): a
            // broadcast copy (no group target) AND one copy per
            // matching group this member is assigned to. Presence
            // deltas are broadcast-only, never group work.
            let matches = self.group_matches(&session, &ev);
            let is_presence = ev.event.class == brain_store::EventClass::PresenceDelta;
            if !is_presence && !matches.is_empty() {
                if has_groups && !group_membership_ensured && !self.role_fenced(session_id) {
                    self.ensure_group_membership(session_id)?;
                    group_membership_ensured = true;
                }
                for spec in &matches {
                    let name = group_spec_name(spec).expect("group");
                    // A full page claims no further assignment.
                    if page.len() < limit {
                        let (deliver, generation) = self.group_gate_for_inner(
                            session_id,
                            &session,
                            &ev,
                            &name,
                            group_membership_ensured,
                        )?;
                        if deliver {
                            let mut group_item = item.clone();
                            group_item.settlement_target = Some(format!("group:{name}"));
                            group_item.generation = generation;
                            page.push((ev.clone(), group_item));
                            continue;
                        }
                    }
                    if self.group_still_owes(session_id, &session, &ev, &name)? {
                        remaining += 1;
                    }
                }
            }
            // Broadcast/addressed copy: owed independently of any
            // group obligation on the same event.
            let broadcast_owed = matches.is_empty()
                || self.broadcast_match(&session, &ev)
                || addressed_to(&session, ev.event.recipient_agent_id.as_deref());
            if broadcast_owed {
                // Withhold a broadcast copy already settled for this
                // session (personal checkpoint past it) when it was
                // only replayed for its group obligation. Only an
                // incarnation-BOUND position counts: a legacy v1
                // position spends as zero and must redeliver.
                let personally_settled = ev.event.seq >= 1
                    && stored.position(&ev.source) >= ev.event.seq
                    && stored
                        .incarnation(&ev.source)
                        .is_some_and(|inc| Some(inc) == ev.incarnation.as_deref());
                if !personally_settled {
                    if page.len() < limit {
                        page.push((ev, item));
                    } else {
                        remaining += 1;
                    }
                }
            }
        }
        // The handoff registration is serialized with retirement
        // (b149 turn-5 F3): delivered+sent evidence is registered
        // under the retirement read guard, against the very
        // handles the page was collected from, so a delete cannot
        // sweep this session's evidence for a source and then
        // watch this in-flight page restore the dead
        // incarnation's slots. A page whose source retired since
        // collection registers nothing — the events redeliver
        // from the recreated log on the next pull.
        let live_sources: Vec<(BrainName, Arc<OpenBrain>)> = page
            .iter()
            .filter_map(|(ev, _)| {
                scanned
                    .iter()
                    .find(|sb| sb.brain.canonical == ev.source)
                    .map(|sb| (sb.local.clone(), sb.brain.clone()))
            })
            .collect();
        let open = self.retirement_read_guard().await;
        #[cfg(test)]
        run_before_register_pause(session_id).await;
        if !Self::handles_still_live(&open, &live_sources) {
            return Err(BusError::Internal(format!(
                "stale inbox page for session {session_id}: a source was retired"
            )));
        }
        let sourced: Vec<SourcedEvent> = page.iter().map(|(ev, _)| ev.clone()).collect();
        let pairs: Vec<(SourcedEvent, Arc<OpenBrain>)> = sourced
            .iter()
            .filter_map(|ev| {
                scanned
                    .iter()
                    .find(|sb| sb.brain.canonical == ev.source)
                    .map(|sb| (ev.clone(), sb.brain.clone()))
            })
            .collect();
        let registry = self.bus_sessions();
        registry.register_delivered(session_id, &key, &pairs)?;
        registry.with(session_id, &key, |d| {
            d.sent
                .mark_sent_events(&sourced)
                .map_err(|e| BusError::Internal(e.to_string()))
        })?;
        drop(open);
        let mut page = page;
        self.resolve_read_states(
            &scanned,
            &key,
            page.iter_mut().map(|(ev, item)| (&ev.source, item)),
        )?;
        Ok(InboxPage {
            items: page.into_iter().map(|(_, item)| item).collect(),
            remaining,
        })
    }

    /// Mark the `Read` items among those about to be shown, under the
    /// session's exact agent key: one query per source, whatever the
    /// backlog behind them.
    fn resolve_read_states<'a>(
        &self,
        scanned: &[ScannedBrain],
        key: &str,
        shown: impl Iterator<Item = (&'a BrainName, &'a mut InboxItem)>,
    ) -> Result<(), BusError> {
        let mut by_source: BTreeMap<&BrainName, Vec<&mut InboxItem>> = BTreeMap::new();
        for (source, item) in shown {
            by_source.entry(source).or_default().push(item);
        }
        for (source, items) in by_source {
            let sb = scanned
                .iter()
                .find(|sb| &sb.brain.canonical == source)
                .ok_or_else(|| {
                    BusError::Internal(format!("event from unscanned source {source}"))
                })?;
            let ids: Vec<&str> = items.iter().map(|i| i.event_id.as_str()).collect();
            let read = sb
                .brain
                .partition
                .bus()
                .read_among(&ids, key)
                .map_err(|e| BusError::Internal(e.to_string()))?;
            self.bus_sessions().count(|s| s.read_state_queries += 1);
            for item in items {
                if read.contains(&item.event_id) {
                    item.state = InboxState::Read;
                }
            }
        }
        Ok(())
    }

    /// Lower `base` toward THIS session's own groups' checkpoints:
    /// per source, `min(base, effective group checkpoint)` where the
    /// effective checkpoint is 0 when its position is legacy-unbound
    /// or was earned against an incarnation the live source no
    /// longer has (retired: the replacement log replays from 0).
    /// Sources absent from `base` stay absent — a positive group
    /// checkpoint must never RAISE a replay base and skip events.
    /// The base cursor's own bindings/legacy marks ride verbatim
    /// (`Cursor::lowered_to` clones it), so legacy v1 receipt checks
    /// in reconciliation still run on the lowered result.
    fn group_lowered_base(
        &self,
        session: &Session,
        base: &Cursor,
        scanned: &[ScannedBrain],
    ) -> Cursor {
        let Ok(specs) = parse_group_specs(&session.subscriptions) else {
            return base.clone();
        };
        if specs.is_empty() {
            return base.clone();
        }
        let live_inc: HashMap<BrainName, String> = scanned
            .iter()
            .filter_map(|sb| {
                sb.brain
                    .partition
                    .bus()
                    .source_incarnation()
                    .ok()
                    .map(|inc| (sb.brain.canonical.clone(), inc))
            })
            .collect();
        let guard = self.groups.lock().unwrap_or_else(|p| p.into_inner());
        let Some(reg) = guard.as_ref() else {
            return base.clone();
        };
        let mut lowered = base.clone();
        for spec in &specs {
            let Some(name) = group_spec_name(spec) else {
                continue;
            };
            let Some(cp) = reg.checkpoint(&name) else {
                continue;
            };
            // Effective floor: positions the live log can still
            // spend. A bound position from a retired incarnation, or
            // an unbound legacy position, is effective 0 — as is any
            // base source this group has never settled.
            let mut floor = cp.clone();
            // Every source is a candidate: a filter is one namespace
            // over brain names and tags, so a group's events can live
            // anywhere. Delivery gating re-checks names and tags per
            // event and withholds personally settled copies.
            for (source, seq) in base.positions() {
                let spendable = match cp.incarnation(source) {
                    Some(bound) => live_inc
                        .get(source)
                        .is_some_and(|live| live.as_str() == bound),
                    None => false,
                };
                let effective = if spendable { cp.position(source) } else { 0 };
                if effective < *seq {
                    let live = live_inc.get(source).cloned().unwrap_or_default();
                    floor = floor.with_recovery_position(source, effective, &live);
                }
            }
            lowered = lowered.lowered_to(&floor);
        }
        lowered
    }

    /// All unacked inbox items for the session, read states not yet
    /// resolved, plus the scanned source handles they were collected
    /// from — the inbox handoff proves those exact handles still live
    /// before it registers delivery evidence under the retirement
    /// guard (F3).
    async fn collect_inbox_scanned(
        &self,
        session_id: &str,
        session: &Session,
        surface: Surface,
    ) -> Result<CollectedInbox, BusError> {
        let (expand, subs) = Self::inbox_specs(session)?;
        let mut skipped = Vec::new();
        let scanned = self
            .scanned_brains_with_sources(session, &expand, &[], &mut skipped)
            .await?;
        let stored = stored_cursor(session)?;
        let key = agent_key(session_id, session);
        // An archive resync this session was already told about
        // (and whose recovery positions it now pulls from) moves
        // the REPLAY base only; the checkpoint stays put.
        let requested = self.recovery_base(session_id, &key, session, &stored);
        let mut base = requested.clone();
        // Group replay base: a group event this session already
        // settled on its personal (broadcast) cursor is still owed
        // to the group until the GROUP checkpoint passes it, so
        // collection replays from the lower of the two. Callers
        // withhold personally-settled non-group copies downstream.
        if !parse_group_specs(&session.subscriptions)?.is_empty() {
            self.ensure_group_membership_at_tail(session_id).await?;
            base = self.group_lowered_base(session, &base, &scanned);
        }
        let ungated = parse_specs(&session.subscriptions)?;
        let events = self.collect_unacked(
            session_id, session, &scanned, &base, &requested, &stored, &subs, &ungated, true,
            surface,
        )?;
        let by_source: HashMap<&BrainName, &ScannedBrain> =
            scanned.iter().map(|sb| (&sb.brain.canonical, sb)).collect();
        let mut out = Vec::with_capacity(events.len());
        for ev in events {
            let sb = by_source.get(&ev.source).ok_or_else(|| {
                BusError::Internal(format!("event from unscanned source {}", ev.source))
            })?;
            let item = inbox_item(&sb.local, &ev);
            out.push((ev, item));
        }
        Ok(CollectedInbox {
            items: out,
            scanned,
            skipped,
        })
    }

    /// Complete per-class counts + every unacked item in preview
    /// priority order (stable: merged order within a class) — the
    /// shared input both digest paths bound differently.
    async fn digest_material(
        &self,
        session_id: &str,
        surface: Surface,
    ) -> Result<DigestMaterial, BusError> {
        self.repair_lost_tails_of(session_id).await?;
        // Snapshot, not `session()`: a digest is a pure read and
        // must not write through a heartbeat touch (the dispatch
        // already recorded this call's activity; item 37).
        let session = self.session_snapshot(session_id);
        // Assignment-gated digest (15.5a): refresh THIS caller's
        // volatile membership via ensure_group_membership_at_tail
        // (an accepted membership refresh — it joins/rejoins the
        // caller and may persist a newly created group, so this is
        // NOT a pure read for group subscribers; it never claims,
        // generates or settles), then drop group-only events this
        // member is not the assignee for — from counts AND previews.
        if !parse_group_specs(&session.subscriptions)?.is_empty() {
            // Join/refresh THIS caller's volatile membership (no
            // claim, no generation, no settlement) so a post-restart
            // or attach-only digest is not hidden by an empty member
            // set; other members ride load_groups' rehydrated seed.
            self.ensure_group_membership_at_tail(session_id).await?;
        }
        let CollectedInbox {
            items: collected,
            scanned,
            skipped,
        } = self
            .collect_inbox_scanned(session_id, &session, surface)
            .await?;
        let stored = stored_cursor(&session)?;
        let collected: Vec<(SourcedEvent, InboxItem)> = {
            let mut kept = Vec::with_capacity(collected.len());
            for (ev, item) in collected {
                if !self.digest_group_visible(session_id, &session, &ev)? {
                    continue;
                }
                // A personally-settled event replayed only for its
                // group obligation counts in the digest only while
                // this member can still see that obligation.
                let personally_settled = ev.event.seq >= 1
                    && stored.position(&ev.source) >= ev.event.seq
                    && stored
                        .incarnation(&ev.source)
                        .is_some_and(|inc| Some(inc) == ev.incarnation.as_deref());
                if personally_settled {
                    // Addressed and presence events can never be
                    // group-claimed, so a lagging group checkpoint
                    // never keeps an already-acked one in the digest.
                    if ev.event.class == brain_store::EventClass::PresenceDelta
                        || ev.event.recipient_agent_id.is_some()
                    {
                        continue;
                    }
                    let member = agent_key(session_id, &session);
                    let now = chrono::Utc::now().timestamp();
                    let group_visible = {
                        let guard = self.groups.lock().unwrap_or_else(|p| p.into_inner());
                        guard.as_ref().is_some_and(|reg| {
                            self.group_matches(&session, &ev).iter().any(|spec| {
                                let name = group_spec_name(spec).expect("group");
                                reg.peek_deliverable(&name, &ev, &member, now)
                            })
                        })
                    };
                    if !group_visible {
                        continue;
                    }
                }
                kept.push((ev, item));
            }
            kept
        };
        let mut counts: Vec<(EventClass, u64)> = Vec::new();
        for class in EventClass::ALL {
            let n = collected.iter().filter(|(_, i)| i.class == class).count() as u64;
            if n > 0 {
                counts.push((class, n));
            }
        }
        let mut ordered = collected;
        ordered.sort_by_key(|(_, i)| class_rank(i.class));
        Ok(DigestMaterial {
            counts,
            ordered,
            scanned,
            skipped,
            key: agent_key(session_id, &session),
        })
    }

    /// The PULL digest (explicit bus `digest` verb): the bounded
    /// digest over the session's whole unacked inbox under the
    /// `[bus]` `digest_max_items` / `digest_token_budget` caps
    /// alone (blocker and delegation bypass both — never evicted,
    /// the E5 rule), counts always complete. Digest inclusion is
    /// not a handoff: nothing is registered sent and no cursor
    /// moves. NOT the envelope path — see
    /// [`AppState::envelope_digest`].
    pub async fn pull_digest(&self, session_id: &str) -> Result<InboxDigest, BusError> {
        let DigestMaterial {
            counts,
            ordered,
            scanned,
            skipped,
            key,
        } = self.digest_material(session_id, Surface::Pull).await?;
        let total = ordered.len();
        let mut shown: Vec<(SourcedEvent, InboxItem)> = Vec::new();
        let mut tokens = 0usize;
        for (ev, item) in ordered {
            let cost = brain_core::chunk::est_tokens(item.preview.text()) + 8;
            let priority = matches!(item.class, EventClass::Blocker | EventClass::Delegation);
            if !priority
                && (shown.len() >= self.config.bus.digest_max_items
                    || tokens + cost > self.config.bus.digest_token_budget)
            {
                continue;
            }
            tokens += cost;
            shown.push((ev, item));
        }
        self.resolve_read_states(
            &scanned,
            &key,
            shown.iter_mut().map(|(ev, item)| (&ev.source, item)),
        )?;
        let items: Vec<InboxItem> = shown.into_iter().map(|(_, item)| item).collect();
        let truncated = items.len() < total;
        Ok(InboxDigest {
            counts,
            items,
            truncated,
            notices: skipped_brains_notice(&skipped).into_iter().collect(),
        })
    }

    /// The ENVELOPE digest (terminal-envelope / `content[1]`
    /// piggyback): the same complete counts, previews clamped to
    /// `min([bus] digest config, seam cap)` — at most
    /// [`SEAM_MAX_ITEMS`] items rendering inside
    /// [`ENVELOPE_TOKEN_BUDGET`] (the seam pointer's tokens are
    /// already counted against the [`SEAM_TOKEN_BUDGET`] total),
    /// priority previews evicting chat first, via the one
    /// [`clamp_digest_for_envelope`]. Render with
    /// [`render_envelope_digest`]; never a handoff (no cursor
    /// move, nothing registered sent). The render carries no read
    /// state, so none is looked up: every item reads `Unread`. NOT the
    /// pull path — see [`AppState::pull_digest`].
    pub async fn envelope_digest(&self, session_id: &str) -> Result<InboxDigest, BusError> {
        let DigestMaterial {
            counts,
            ordered,
            skipped,
            ..
        } = self.digest_material(session_id, Surface::Envelope).await?;
        let full = InboxDigest {
            counts,
            items: ordered.into_iter().map(|(_, item)| item).collect(),
            truncated: false, // recomputed by the clamp from counts
            notices: skipped_brains_notice(&skipped).into_iter().collect(),
        };
        Ok(clamp_digest_for_envelope(
            &full,
            self.config.bus.digest_max_items.min(SEAM_MAX_ITEMS),
            envelope_budget(self.config.bus.digest_token_budget),
        ))
    }

    /// Resolve event ids for ack/read/mark_sent: the session's
    /// delivered set first, then every scanned (attached +
    /// subscription-expanded + already-open) brain. An id found
    /// nowhere is `UnknownEvent`; one found but neither delivered,
    /// subscription-matched, nor addressed-to-this-agent is
    /// `ForeignEvent`. Returns sourced events + their local brains
    /// in input order, plus the scanned set for settlement.
    ///
    /// `committed_retry` (the ack path only) first resolves
    /// already-committed ids against the durable checkpoint: its
    /// sources join the scan even when unsubscribed and unopened,
    /// and an id at/below its source position skips CURRENT
    /// delivery eligibility — settlement still verifies its
    /// durable `presented` row, so a committed ack whose reply was
    /// lost retries after an unsubscribe + restart, while every
    /// newly advancing slot keeps needing current sent evidence.
    async fn resolve_for_session(
        &self,
        session_id: &str,
        session: &Session,
        event_ids: &[String],
        require_delivered: bool,
        committed_retry: bool,
    ) -> Result<Vec<(SourcedEvent, Arc<OpenBrain>, BrainName)>, BusError> {
        let key = agent_key(session_id, session);
        let delivered = self
            .bus_sessions()
            .delivered_for(session_id, &key, event_ids);
        #[cfg(test)]
        run_after_snapshot_pause(session_id).await;
        let (mut expand, subs) = Self::inbox_specs(session)?;
        for name in self.open_brain_names().await {
            expand.push(NameSpec::Exact(name));
        }
        let checkpoint = if committed_retry {
            let stored = stored_cursor(session)?;
            for source in stored.positions().keys() {
                expand.push(NameSpec::Exact(source.localize(&self.origin)));
            }
            Some(stored)
        } else {
            None
        };
        let scanned = self.scanned_brains(session, &expand).await?;
        let by_source: HashMap<BrainName, (Arc<OpenBrain>, BrainName, bool)> = scanned
            .iter()
            .map(|sb| {
                (
                    sb.brain.canonical.clone(),
                    (sb.brain.clone(), sb.local.clone(), sb.attached),
                )
            })
            .collect();
        let mut out = Vec::with_capacity(event_ids.len());
        for id in event_ids {
            // A committed retry resolves against the checkpoint
            // BEFORE any other source's copy of the id (turn-6
            // F5): an unmatched copy scanned first must not veto
            // the exact slot this session already settled.
            // Turn-7 F3: the cutoff is the checkpoint's EFFECTIVE
            // position against each live incarnation, and the
            // copy must carry THIS session's durable `presented`
            // receipt at that slot — a recreated source's fresh
            // copy sitting under the retired raw position has
            // neither, so the scan continues to the settled copy
            // instead of shadowing it.
            let agents = receipt_agents(session_id, session);
            let committed_hit: Option<SourcedEvent> = checkpoint.as_ref().and_then(|c| {
                scanned.iter().find_map(|sb| {
                    let bus = sb.brain.partition.bus();
                    let pos = bus.effective_position(c, &agents).ok()?;
                    if pos < 1 {
                        return None;
                    }
                    let ev = bus
                        .sourced(id)
                        .ok()
                        .flatten()
                        .filter(|ev| ev.event.seq >= 1 && ev.event.seq <= pos)?;
                    let presented = agents.iter().any(|a| {
                        bus.acks(id, a)
                            .map(|states| states.contains(&brain_store::AckState::Presented))
                            .unwrap_or(false)
                    });
                    presented.then_some(ev)
                })
            });
            let committed_slot = committed_hit
                .as_ref()
                .map(|h| (h.source.clone(), h.event.seq));
            let delivered_hit = delivered.get(id.as_str());
            let found: Option<SourcedEvent> = delivered_hit
                .map(|(ev, _)| ev.clone())
                .or(committed_hit)
                .or_else(|| {
                    scanned
                        .iter()
                        .find_map(|sb| sb.brain.partition.bus().sourced(id).ok().flatten())
                });
            let Some(ev) = found else {
                return Err(BusError::UnknownEvent(id.clone()));
            };
            let was_delivered = delivered.contains_key(id.as_str());
            if require_delivered && !was_delivered {
                return Err(BusError::ForeignEvent(id.clone()));
            }
            if !was_delivered {
                let attached = by_source
                    .get(&ev.source)
                    .map(|(_, _, attached)| *attached)
                    .unwrap_or(false);
                // Already committed at/below the checkpoint: its
                // eligibility was settled when it first acked, and
                // settlement re-verifies the durable row — current
                // subscriptions must not veto the retry. Only the
                // copy the effective-position + receipt proof
                // above selected counts (turn-7 F3): a raw
                // at/below comparison would bless a recreated
                // source's unpresented copy the same way.
                let committed = committed_slot
                    .as_ref()
                    .is_some_and(|(src, seq)| src == &ev.source && *seq == ev.event.seq);
                let eligible = committed
                    || ev.matches_any_on_host(&subs, &self.origin)
                    || (addressed_to(session, ev.event.recipient_agent_id.as_deref()) && attached);
                if !eligible {
                    return Err(BusError::ForeignEvent(id.clone()));
                }
            }
            let (brain, local, _) = by_source.get(&ev.source).cloned().ok_or_else(|| {
                BusError::Internal(format!("event source {} not scanned", ev.source))
            })?;
            // Delivered evidence keeps its ORIGINAL handle
            // (turn-6 F2): if the source retired and was
            // recreated since delivery, downstream liveness
            // proofs must see the dead handle and refuse — a
            // rescan must never silently re-pair the old event
            // with the replacement log.
            let brain = match delivered_hit {
                Some((_, original)) => original.clone(),
                None => brain,
            };
            out.push((ev, brain, local));
        }
        Ok(out)
    }

    /// The read-ack (inherent form of [`EventSource::read`]): record
    /// `event_ids` read for this session's agent and return them as
    /// bus events. Never advances the replay cursor.
    pub async fn read_ack(
        &self,
        session_id: &str,
        event_ids: &[String],
    ) -> Result<Vec<BusEvent>, BusError> {
        let session = self.session(session_id);
        let key = agent_key(session_id, &session);
        let resolved = match self
            .resolve_for_session(session_id, &session, event_ids, false, false)
            .await
        {
            // An ack releases the delivered entry: what it settled
            // still resolves against the checkpoint it settled under.
            Err(BusError::ForeignEvent(_)) => {
                self.resolve_for_session(session_id, &session, event_ids, false, true)
                    .await?
            }
            resolved => resolved?,
        };
        let stored = stored_cursor(&session)?;
        self.seed_checkpoint_evidence(session_id, &key, &stored)
            .await?;
        // The read rows and the delivered registration are ONE
        // retirement-free span (turn-6 F2): the resolved handles
        // are proven still-live under the guard before either
        // lands, so a source retired since resolution refuses
        // here instead of watching this in-flight read restore
        // the dead incarnation's evidence after its sweep.
        let live_sources: Vec<(BrainName, Arc<OpenBrain>)> = resolved
            .iter()
            .map(|(_, brain, local)| (local.clone(), brain.clone()))
            .collect();
        let open = self.retirement_read_guard().await;
        if !Self::handles_still_live(&open, &live_sources) {
            return Err(BusError::Internal(format!(
                "stale read for session {session_id}: a source was retired"
            )));
        }
        for (ev, brain, _) in &resolved {
            brain
                .partition
                .bus()
                .ack_read(&key, &ev.event.event_id)
                .map_err(|e| map_store_err(e, &stored))?;
        }
        let pairs: Vec<(SourcedEvent, Arc<OpenBrain>)> = resolved
            .iter()
            .map(|(ev, brain, _)| (ev.clone(), brain.clone()))
            .collect();
        #[cfg(test)]
        run_before_register_pause(session_id).await;
        self.bus_sessions()
            .register_delivered(session_id, &key, &pairs)?;
        drop(open);
        Ok(resolved
            .iter()
            .map(|(ev, _, local)| bus_event(local, ev))
            .collect())
    }
}

impl AppState {
    #[cfg(test)]
    /// The log incarnation `event_id` was delivered from to
    /// this session, if it is currently delivered (2f7b t1
    /// F2): the stream pump captures this token when it queues
    /// a frame and presents it back at `mark_sent` time.
    pub(crate) fn delivery_incarnation(&self, session_id: &str, event_id: &str) -> Option<String> {
        let session = self.session_snapshot(session_id);
        let key = agent_key(session_id, &session);
        self.bus_sessions()
            .delivery_incarnation(session_id, &key, event_id)
    }

    /// [`EventSource::subscribe`], reading only past `scan` when one is
    /// given: the stream pump's live tail keeps it across polls.
    pub(crate) async fn subscribe_scan(
        &self,
        session_id: &str,
        prefixes: &[String],
        cursor: Option<&OpaqueCursor>,
        scan: Option<&mut ScanPosition>,
    ) -> Result<BusEventReceiver, BusError> {
        // A snapshot, not `session()`: the stream pump re-subscribes
        // on a ~50 ms poll, and a read-touch would commit session
        // state plus a heartbeat row per poll (item 65 F9). Liveness
        // refreshes on real requests or the pump's paced heartbeat.
        self.repair_lost_tails_of(session_id).await?;
        let session = self.session_snapshot(session_id);
        let key = agent_key(session_id, &session);
        self.bus_sessions().count(|s| s.replays += 1);
        let stored = stored_cursor(&session)?;
        let supplied = match cursor {
            None => None,
            Some(c) => Some(Cursor::decode(c.as_bytes()).map_err(|e| map_store_err(e, &stored))?),
        };
        let mut specs = parse_specs(prefixes)?;
        let group_specs = parse_group_specs(prefixes)?;
        // A group filter the session does not subscribe as a group
        // delivers as a plain filter.
        let joined = parse_group_specs(&session.subscriptions)?;
        let mut ungated = specs.clone();
        for spec in &group_specs {
            let gated = joined
                .iter()
                .any(|g| group_spec_name(g) == group_spec_name(spec));
            for f in &spec.filters {
                let ns = NameSpec::parse(f)
                    .map_err(|e| BusError::Internal(format!("invalid group filter {f:?}: {e}")))?;
                if !gated && !ungated.contains(&ns) {
                    ungated.push(ns.clone());
                }
                if !specs.contains(&ns) {
                    specs.push(ns);
                }
            }
        }
        let cursor_sources: Vec<BrainName> = supplied
            .as_ref()
            .map(|c| c.positions().keys().cloned().collect())
            .unwrap_or_default();
        let scanned = self
            .scanned_brains_with_sources(&session, &specs, &cursor_sources, &mut Vec::new())
            .await?;
        let base = match supplied {
            None => Cursor::new(),
            Some(decoded) => {
                // A position past the checkpoint is lawful ONLY as
                // an archive-resync recovery point: bound to the
                // live incarnation and at or below the window
                // floor, so every slot it skips is archived (the
                // notice that issued it said so) and nothing live
                // is jumped (item 63, de0a F2).
                let recovery_point = |src: &BrainName, n: i64| {
                    scanned
                        .iter()
                        .find(|sb| &sb.brain.canonical == src)
                        .is_some_and(|sb| {
                            let bus = sb.brain.partition.bus();
                            decoded.incarnation(src) == bus.source_incarnation().ok().as_deref()
                                && bus.window_floor_seq().is_ok_and(|floor| n <= floor)
                        })
                };
                if let Some((src, n)) = decoded
                    .positions()
                    .iter()
                    .find(|(src, n)| **n > stored.position(src) && !recovery_point(src, **n))
                {
                    return Err(BusError::ResyncRequired {
                        reason: format!(
                            "cursor position {n} for {src} is ahead of session checkpoint {}",
                            stored.position(src)
                        ),
                        cursor: OpaqueCursor(stored.encode()),
                    });
                }
                decoded
            }
        };
        // Turn-7 F1: the raw-seq comparison above is not enough
        // across a source recreation — equal seqs in DIFFERENT
        // incarnations are incomparable. Both cursors are
        // compared again through brain-store against each live
        // source, under THIS session's receipt keys: a supplied
        // cursor effectively ahead of the checkpoint there (the
        // checkpoint bound to the retired log, the supplied
        // cursor bound to its replacement) resyncs instead of
        // silently skipping the replacement log's prefix.
        if cursor.is_some() {
            let agents = receipt_agents(session_id, &session);
            // 2f7b t1 F5: a positive SUPPLIED position whose
            // continuity the live log cannot prove — bound to
            // a retired incarnation, or a legacy v1 position
            // with no receipt here — is a discontinuity the
            // consumer must see as an explicit Resync, even
            // when the supplied and stored positions agree
            // (the session's own retired v1 cursor, which the
            // stream Register path supplies from its durable
            // checkpoint). Supplied-only: the stored
            // checkpoint is not rewritten by subscribe, so
            // keying on it would loop on the replay point.
            // The replay point resets only each affected
            // source (bound to the live incarnation at zero);
            // every other source rides verbatim. It is built
            // from the validated SUPPLIED cursor (`base`),
            // never the stored checkpoint (2f7b turn-2 F1):
            // rebuilding from stored resurrects stored
            // positions the client did not supply — over two
            // recreated sources the refusals then alternate
            // (reset A keeping stored B, reset B keeping
            // stored A) until the stream gives up, and a
            // surviving source jumps from the client's
            // requested replay position to the newer stored
            // one, losing requested redelivery.
            let mut replay = base.clone();
            let mut discontinued: Vec<String> = Vec::new();
            for sb in &scanned {
                let bus = sb.brain.partition.bus();
                let supplied_eff = bus
                    .effective_position(&base, &agents)
                    .map_err(|e| map_store_err(e, &stored))?;
                let stored_eff = bus
                    .effective_position(&stored, &agents)
                    .map_err(|e| map_store_err(e, &stored))?;
                // The same recovery-point law as the raw guard above:
                // a position at or below the window floor in the
                // LIVE incarnation skips archived slots only.
                let recovery_point = supplied_eff
                    <= bus
                        .window_floor_seq()
                        .map_err(|e| map_store_err(e, &stored))?;
                if supplied_eff > stored_eff && !recovery_point {
                    return Err(BusError::ResyncRequired {
                        reason: format!(
                            "cursor position {supplied_eff} for {} is ahead of session \
                             checkpoint {stored_eff} in the live source incarnation",
                            sb.brain.canonical
                        ),
                        cursor: OpaqueCursor(stored.encode()),
                    });
                }
                let canon = &sb.brain.canonical;
                if base.position(canon) > supplied_eff {
                    discontinued.push(canon.to_string());
                    replay = bus
                        .reconciled_cursor_for(&replay, &agents)
                        .map_err(|e| map_store_err(e, &stored))?;
                }
            }
            if !discontinued.is_empty() {
                return Err(BusError::ResyncRequired {
                    reason: format!(
                        "cursor continuity cannot be proved for {}: source history ended",
                        discontinued.join(", ")
                    ),
                    cursor: OpaqueCursor(replay.encode()),
                });
            }
        }
        // Cross-restart identity: seed sent evidence from the
        // durable rows of EVERY checkpoint source before delivery
        // (shared with the inbox path).
        self.seed_checkpoint_evidence(session_id, &key, &stored)
            .await?;
        // Ephemeral groups (re)created here start at the live tail,
        // derived directly from the sources already scanned above.
        let group_membership_ensured = if !group_specs.is_empty() {
            let mut tail = Cursor::new();
            for sb in &scanned {
                if let (Ok(head), Ok(inc)) = (
                    sb.brain.partition.bus().head_seq(),
                    sb.brain.partition.bus().source_incarnation(),
                ) {
                    tail = tail.with_recovery_position(&sb.brain.canonical, head, &inc);
                }
            }
            self.ensure_group_membership_with_tail(session_id, &tail)
                .is_ok()
        } else {
            false
        };
        // A live tail additionally skips what it has already read. The
        // log heads are sampled before the read, so a row appended
        // during it is read again by the next poll.
        let mut requested_base = base;
        let mut heads: Vec<(BrainName, String, i64)> = Vec::new();
        let mut scan = scan;
        if let Some(scan) = scan.as_deref_mut() {
            scan.align_scope(format!("{}|{prefixes:?}", eligibility_scope(&session)));
            for sb in &scanned {
                let bus = sb.brain.partition.bus();
                if let (Ok(inc), Ok(head)) = (bus.source_incarnation(), bus.head_seq()) {
                    heads.push((sb.brain.canonical.clone(), inc, head));
                }
            }
            if scan.started {
                for (source, inc, _) in &heads {
                    if stored.incarnation(source) == Some(inc.as_str()) {
                        requested_base =
                            raised(requested_base, source, inc, stored.position(source));
                    }
                }
            }
        }
        // Same group replay base as the inbox: an unsettled group
        // copy below the personal cursor still delivers on stream.
        let mut base = self.group_lowered_base(&session, &requested_base, &scanned);
        if let Some(scan) = scan.as_deref() {
            for (source, inc, _) in &heads {
                if let Some((read_inc, seq)) = scan.read_through.get(source) {
                    if read_inc == inc {
                        base = raised(base, source, inc, *seq);
                    }
                }
            }
        }
        // The resync cursor is built on the requested position: neither
        // the group lowering nor what this tail has merely read past is
        // a position a later request could lawfully present.
        let raw_events = self.collect_unacked(
            session_id,
            &session,
            &scanned,
            &base,
            &requested_base,
            &stored,
            &specs,
            &ungated,
            true,
            Surface::Stream,
        )?;
        // A row one of this session's groups has not settled can still
        // become deliverable here (an assignment expires or moves), so
        // the tail never reads past it.
        if !group_specs.is_empty() && scan.is_some() {
            let guard = self.groups.lock().unwrap_or_else(|p| p.into_inner());
            for ev in &raw_events {
                if ev.event.class == brain_store::EventClass::PresenceDelta
                    || ev.event.recipient_agent_id.is_some()
                {
                    continue;
                }
                let owed = self.group_matches(&session, ev).iter().any(|spec| {
                    let name = group_spec_name(spec).expect("group");
                    !guard.as_ref().is_some_and(|reg| reg.is_settled(&name, ev))
                });
                if !owed {
                    continue;
                }
                for (source, _, head) in heads.iter_mut() {
                    if *source == ev.source {
                        *head = (*head).min(ev.event.seq - 1);
                    }
                }
            }
        }
        // One logical delivery per matching target (A9): broadcast
        // copy plus one copy per assigned matching group.
        let mut deliveries: Vec<(SourcedEvent, Option<String>, Option<u64>)> = Vec::new();
        for ev in raw_events {
            let matches = self.group_matches(&session, &ev);
            let is_presence = ev.event.class == brain_store::EventClass::PresenceDelta;
            if !is_presence {
                for spec in &matches {
                    let name = group_spec_name(spec).expect("group");
                    let (deliver, generation) = self.group_gate_for_inner(
                        session_id,
                        &session,
                        &ev,
                        &name,
                        group_membership_ensured,
                    )?;
                    if deliver {
                        deliveries.push((ev.clone(), Some(format!("group:{name}")), generation));
                    }
                }
            }
            // Withhold a broadcast copy ONLY when it is being
            // replayed solely because the group lowering dropped the
            // base below the requested one, and the personal
            // checkpoint already settled it (bound incarnation). An
            // intentionally older requested cursor still replays.
            let personally_settled = ev.event.seq >= 1
                && requested_base.position(&ev.source) >= ev.event.seq
                && stored.position(&ev.source) >= ev.event.seq
                && stored
                    .incarnation(&ev.source)
                    .is_some_and(|inc| Some(inc) == ev.incarnation.as_deref());
            if !personally_settled
                && (matches.is_empty()
                    || self.broadcast_match(&session, &ev)
                    || addressed_to(&session, ev.event.recipient_agent_id.as_deref()))
            {
                deliveries.push((ev, None, None));
            }
        }
        let mut listed: HashSet<&str> = HashSet::new();
        let events: Vec<SourcedEvent> = deliveries
            .iter()
            .filter(|(ev, _, _)| listed.insert(ev.event.event_id.as_str()))
            .map(|(ev, _, _)| ev.clone())
            .collect();

        // Registration under the retirement guard, like the
        // inbox handoff (F3): no dead incarnation's delivered
        // evidence can be restored after its sweep.
        let live_sources: Vec<(BrainName, Arc<OpenBrain>)> = events
            .iter()
            .filter_map(|ev| {
                scanned
                    .iter()
                    .find(|sb| sb.brain.canonical == ev.source)
                    .map(|sb| (sb.local.clone(), sb.brain.clone()))
            })
            .collect();
        let open = self.retirement_read_guard().await;
        if !Self::handles_still_live(&open, &live_sources) {
            return Err(BusError::Internal(format!(
                "stale subscribe page for session {session_id}: a source was retired"
            )));
        }
        let pairs: Vec<(SourcedEvent, Arc<OpenBrain>)> = events
            .iter()
            .filter_map(|ev| {
                scanned
                    .iter()
                    .find(|sb| sb.brain.canonical == ev.source)
                    .map(|sb| (ev.clone(), sb.brain.clone()))
            })
            .collect();
        self.bus_sessions()
            .register_delivered(session_id, &key, &pairs)?;
        // Capture each frame's delivery token BEFORE the
        // handoff, still under the retirement guard (2f7b
        // turn-2 F2): the incarnation of the exact handle the
        // event was registered from, carried with the frame
        // through the channel. The pump must never look it up
        // afterwards — a replacement registered before the
        // pump consumes the old frame would lend it a fresh
        // token.
        let mut tokens: HashMap<String, String> = HashMap::new();
        for (ev, brain) in &pairs {
            let inc = brain
                .partition
                .bus()
                .source_incarnation()
                .map_err(|e| map_store_err(e, &stored))?;
            tokens.insert(ev.event.event_id.clone(), inc);
        }
        drop(open);
        let by_source: HashMap<&BrainName, &BrainName> = scanned
            .iter()
            .map(|sb| (&sb.brain.canonical, &sb.local))
            .collect();
        let frames: Vec<DeliveredBusEvent> = deliveries
            .iter()
            .map(|(ev, target, generation)| {
                let mut event = bus_event(by_source[&ev.source], ev);
                // A9: each logical delivery carries its own target.
                match target {
                    Some(t) => {
                        event.settlement_target = Some(t.clone());
                        event.generation = *generation;
                    }
                    None => {
                        event.settlement_target = Some(format!("broadcast:{key}"));
                    }
                }
                if event.incarnation.is_none() {
                    event.incarnation = tokens.get(&ev.event.event_id).cloned();
                    event.delivery_id = event
                        .incarnation
                        .as_ref()
                        .map(|inc| format!("{inc}:{}", event.event_id));
                }
                DeliveredBusEvent {
                    event,
                    incarnation: tokens.get(&ev.event.event_id).cloned(),
                }
            })
            .collect();
        if let Some(scan) = scan {
            scan.started = true;
            for (source, inc, seq) in heads {
                scan.read_through.insert(source, (inc, seq));
            }
        }
        let (tx, rx) = mpsc::channel(64);
        tokio::spawn(async move {
            for frame in frames {
                if tx.send(Ok(frame)).await.is_err() {
                    break;
                }
            }
        });
        Ok(rx)
    }

    /// Release the delivered entries an ack has settled: acked in the
    /// same log at or below the session's own `checkpoint` (when a copy
    /// is owed there), and settled by every group of the session that
    /// owes it.
    fn release_settled(&self, session_id: &str, session: &Session, checkpoint: &Cursor) {
        let grouped = parse_group_specs(&session.subscriptions).is_ok_and(|g| !g.is_empty());
        let groups = self.groups.lock().unwrap_or_else(|p| p.into_inner());
        let key = agent_key(session_id, session);
        self.bus_sessions()
            .release_delivered(session_id, &key, |ev| {
                let acked = checkpoint.position(&ev.source) >= ev.event.seq
                    && checkpoint
                        .incarnation(&ev.source)
                        .is_some_and(|inc| Some(inc) == ev.incarnation.as_deref());
                let group_work = grouped
                    && ev.event.class != brain_store::EventClass::PresenceDelta
                    && ev.event.recipient_agent_id.is_none();
                let matches = if group_work {
                    self.group_matches(session, ev)
                } else {
                    Vec::new()
                };
                if matches.is_empty() {
                    return acked;
                }
                let group_settled = matches.iter().all(|spec| {
                    let name = group_spec_name(spec).expect("group");
                    groups.as_ref().is_some_and(|reg| reg.is_settled(&name, ev))
                });
                group_settled && (acked || !self.broadcast_match(session, ev))
            });
    }

    /// Incarnation-bound `mark_sent` for one streamed frame
    /// (2f7b t1 F2): the mark lands only when `incarnation` is
    /// the incarnation the session's current delivered entry
    /// for the id was registered from. A delayed mark carrying
    /// a retired log's incarnation refuses, and a bare mark
    /// (`None`, the trait form) refuses for any id whose
    /// incarnation was superseded — replacement-log events
    /// need fresh, bound authorization.
    #[cfg(test)]
    pub(crate) async fn mark_sent_incarnation(
        &self,
        session_id: &str,
        event_id: &str,
        incarnation: Option<&str>,
    ) -> Result<(), BusError> {
        self.mark_sent_bound(
            session_id,
            &[(event_id.to_string(), incarnation.map(str::to_string))],
        )
        .await
    }

    /// Mark a run of written frames, each bound to the incarnation it
    /// was delivered from, in one registry pass. A frame that cannot be
    /// marked is returned and does not hold back the others.
    #[cfg(feature = "grpc")]
    pub(crate) async fn mark_sent_frames(
        &self,
        session_id: &str,
        frames: &[(String, Option<String>)],
    ) -> Vec<(String, BusError)> {
        if self.mark_sent_bound(session_id, frames).await.is_ok() {
            return Vec::new();
        }
        let mut failed = Vec::new();
        for frame in frames {
            if let Err(e) = self
                .mark_sent_bound(session_id, std::slice::from_ref(frame))
                .await
            {
                failed.push((frame.0.clone(), e));
            }
        }
        failed
    }

    /// Mark every `(event_id, incarnation)` sent, or none of them.
    async fn mark_sent_bound(
        &self,
        session_id: &str,
        frames: &[(String, Option<String>)],
    ) -> Result<(), BusError> {
        // A snapshot, not `session()`: writing a frame is not session
        // activity (the pump heartbeats at its own pace) and must not
        // commit a registry row per frame.
        let session = self.session_snapshot(session_id);
        let key = agent_key(session_id, &session);
        let ids: Vec<String> = frames.iter().map(|(id, _)| id.clone()).collect();
        let delivered = self.bus_sessions().delivered_for(session_id, &key, &ids);
        #[cfg(test)]
        run_after_snapshot_pause(session_id).await;
        let mut marks: Vec<(SourcedEvent, Option<&str>)> = Vec::with_capacity(frames.len());
        let mut live_sources: Vec<(BrainName, Arc<OpenBrain>)> = Vec::new();
        for (id, incarnation) in frames {
            let incarnation = incarnation.as_deref();
            if let Some((ev, brain)) = delivered.get(id) {
                marks.push((ev.clone(), incarnation));
                live_sources.push((brain.name.clone(), brain.clone()));
            } else if !self
                .bus_sessions()
                .sent_from(session_id, &key, id, incarnation)
            {
                // An entry an ack released is already evidence. Anything
                // else was never delivered here: refuse, by name.
                self.resolve_for_session(
                    session_id,
                    &session,
                    std::slice::from_ref(id),
                    true,
                    false,
                )
                .await?;
                return Err(BusError::ForeignEvent(id.clone()));
            }
        }
        let open = self.retirement_read_guard().await;
        if !Self::handles_still_live(&open, &live_sources) {
            return Err(BusError::Internal(format!(
                "stale mark_sent for session {session_id}: a source was retired"
            )));
        }
        let marked = self.bus_sessions().with(session_id, &key, |d| {
            // The incarnation check lands AT the mark, against
            // the registry's current entry (2f7b t1 F2).
            let mut sourced = Vec::with_capacity(marks.len());
            for (ev, want) in &marks {
                let id = &ev.event.event_id;
                match *want {
                    Some(want) => {
                        let current = d
                            .delivered_inc
                            .get(id)
                            .map(String::as_str)
                            .or_else(|| d.sent.incarnation_for(id));
                        if current != Some(want) {
                            return Err(BusError::Internal(format!(
                                "stale mark_sent for session {session_id}: event {id} \
                                 was not delivered from the marked incarnation"
                            )));
                        }
                    }
                    None if d.superseded.contains(id) => {
                        return Err(BusError::Internal(format!(
                            "stale mark_sent for session {session_id}: event {id} \
                             incarnation superseded, fresh authorization required"
                        )));
                    }
                    None => {}
                }
                sourced.push(ev.clone());
            }
            d.sent
                .mark_sent_events(&sourced)
                .map_err(|e| BusError::Internal(e.to_string()))
        });
        drop(open);
        marked
    }
}

#[allow(clippy::double_must_use)] // async_trait boxes futures (cf. grpc.rs pb)
#[async_trait::async_trait]
impl EventSource for AppState {
    /// Finite replay from `cursor` over `prefixes` (source- or
    /// tag-matched, E2 merge order), then the channel closes: live
    /// tail/wake is the T3b pump's concern (item 30), out of E5.
    /// Delivered events are registered (queued evidence only —
    /// never sent) so a later `mark_sent`/`ack` classifies exactly.
    async fn subscribe(
        &self,
        session_id: &str,
        prefixes: &[String],
        cursor: Option<&OpaqueCursor>,
    ) -> Result<BusEventReceiver, BusError> {
        self.subscribe_scan(session_id, prefixes, cursor, None)
            .await
    }

    async fn mark_sent(&self, session_id: &str, event_ids: &[String]) -> Result<(), BusError> {
        // Bare (id-only) form: incarnation-superseded ids refuse
        // in `mark_sent_bound` (2f7b t1 F2); the stream pump
        // uses the incarnation-bound inherent form.
        let frames: Vec<(String, Option<String>)> =
            event_ids.iter().map(|id| (id.clone(), None)).collect();
        self.mark_sent_bound(session_id, &frames).await
    }

    async fn ack(&self, session_id: &str, event_ids: &[String]) -> Result<OpaqueCursor, BusError> {
        // CAS retry: a disjoint concurrent ack that lands first
        // changes the checkpoint, never the semantics — recompute
        // the advance from the fresh blob through brain-store.
        let mut last_stale: Option<BusError> = None;
        for _ in 0..3 {
            match self.ack_once(session_id, event_ids, false).await {
                Err(BusError::Internal(msg)) if msg.starts_with("stale cursor") => {
                    last_stale = Some(BusError::Internal(msg));
                }
                other => return other,
            }
        }
        Err(last_stale.expect("the loop recorded a stale failure"))
    }

    async fn read(
        &self,
        session_id: &str,
        event_ids: &[String],
    ) -> Result<Vec<BusEvent>, BusError> {
        self.read_ack(session_id, event_ids).await
    }
}

#[cfg(test)]
type AfterSettlePause = std::collections::BTreeMap<
    String,
    (
        tokio::sync::oneshot::Sender<()>,
        tokio::sync::oneshot::Receiver<()>,
    ),
>;

#[cfg(test)]
static AFTER_SETTLE_PAUSE: std::sync::Mutex<AfterSettlePause> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

/// Install a one-shot pause for one session's next ack, fired
/// after settlement (`record_presented`) and before the
/// checkpoint publish; returns (fires once paused, release to
/// resume). Keyed BY SESSION ID so parallel tests driving
/// different sessions cannot interfere (cf. attach.rs).
#[cfg(test)]
fn install_after_settle_pause(
    session_id: &str,
) -> (
    tokio::sync::oneshot::Receiver<()>,
    tokio::sync::oneshot::Sender<()>,
) {
    let (paused_tx, paused_rx) = tokio::sync::oneshot::channel();
    let (resume_tx, resume_rx) = tokio::sync::oneshot::channel();
    let prior = AFTER_SETTLE_PAUSE
        .lock()
        .unwrap()
        .insert(session_id.to_string(), (paused_tx, resume_rx));
    assert!(
        prior.is_none(),
        "an after-settle pause is already installed for {session_id}"
    );
    (paused_rx, resume_tx)
}

/// One-shot test seam: pause one named session's ack between
/// settlement and checkpoint publish, so a test can complete a
/// source retirement (delete + recreate) in between. Removes
/// ONLY the matching session's entry.
#[cfg(test)]
async fn run_after_settle_pause(session_id: &str) {
    let pair = AFTER_SETTLE_PAUSE.lock().unwrap().remove(session_id);
    if let Some((paused, resume)) = pair {
        let _ = paused.send(());
        let _ = resume.await;
    }
}

#[cfg(test)]
static BEFORE_RECOVER_PAUSE: std::sync::Mutex<AfterSettlePause> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

/// Install a one-shot pause for one session's next ack, fired
/// after resolution and before the ack's journaled-settlement
/// recovery (2f7b t3 F2 seam); keyed BY SESSION ID like
/// [`install_after_settle_pause`].
#[cfg(test)]
fn install_before_recover_pause(
    session_id: &str,
) -> (
    tokio::sync::oneshot::Receiver<()>,
    tokio::sync::oneshot::Sender<()>,
) {
    let (paused_tx, paused_rx) = tokio::sync::oneshot::channel();
    let (resume_tx, resume_rx) = tokio::sync::oneshot::channel();
    let prior = BEFORE_RECOVER_PAUSE
        .lock()
        .unwrap()
        .insert(session_id.to_string(), (paused_tx, resume_rx));
    assert!(
        prior.is_none(),
        "a before-recover pause is already installed for {session_id}"
    );
    (paused_rx, resume_tx)
}

/// One-shot test seam: pause one named session's ack between
/// resolution and settlement recovery, so a test can put a
/// different ack in flight (settled, not yet published) in
/// between. Removes ONLY the matching session's entry.
#[cfg(test)]
async fn run_before_recover_pause(session_id: &str) {
    let pair = BEFORE_RECOVER_PAUSE.lock().unwrap().remove(session_id);
    if let Some((paused, resume)) = pair {
        let _ = paused.send(());
        let _ = resume.await;
    }
}

#[cfg(test)]
type BeforeRegisterPause = std::collections::BTreeMap<
    String,
    (
        tokio::sync::oneshot::Sender<()>,
        tokio::sync::oneshot::Receiver<()>,
    ),
>;

#[cfg(test)]
static BEFORE_REGISTER_PAUSE: std::sync::Mutex<BeforeRegisterPause> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

/// Install a one-shot pause for one session's next inbox handoff,
/// fired after collection and before the delivered+sent
/// registration (b149 turn-5 F3 barrier); keyed BY SESSION ID
/// like [`install_after_settle_pause`].
#[cfg(test)]
fn install_before_register_pause(
    session_id: &str,
) -> (
    tokio::sync::oneshot::Receiver<()>,
    tokio::sync::oneshot::Sender<()>,
) {
    let (paused_tx, paused_rx) = tokio::sync::oneshot::channel();
    let (resume_tx, resume_rx) = tokio::sync::oneshot::channel();
    let prior = BEFORE_REGISTER_PAUSE
        .lock()
        .unwrap()
        .insert(session_id.to_string(), (paused_tx, resume_rx));
    assert!(
        prior.is_none(),
        "a before-register pause is already installed for {session_id}"
    );
    (paused_rx, resume_tx)
}

/// One-shot test seam: pause one named session's inbox handoff
/// between collection and registration, so a test can attempt a
/// source retirement in between. Removes ONLY the matching
/// session's entry.
#[cfg(test)]
async fn run_before_register_pause(session_id: &str) {
    let pair = BEFORE_REGISTER_PAUSE.lock().unwrap().remove(session_id);
    if let Some((paused, resume)) = pair {
        let _ = paused.send(());
        let _ = resume.await;
    }
}

#[cfg(test)]
static AFTER_SNAPSHOT_PAUSE: std::sync::Mutex<BeforeRegisterPause> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

/// Install a one-shot pause for one session's next resolution,
/// fired after its delivered-evidence snapshot and before the
/// source scan (b149 turn-6 F2); keyed BY SESSION ID like
/// [`install_before_register_pause`].
#[cfg(test)]
fn install_after_snapshot_pause(
    session_id: &str,
) -> (
    tokio::sync::oneshot::Receiver<()>,
    tokio::sync::oneshot::Sender<()>,
) {
    let (paused_tx, paused_rx) = tokio::sync::oneshot::channel();
    let (resume_tx, resume_rx) = tokio::sync::oneshot::channel();
    let prior = AFTER_SNAPSHOT_PAUSE
        .lock()
        .unwrap()
        .insert(session_id.to_string(), (paused_tx, resume_rx));
    assert!(
        prior.is_none(),
        "an after-snapshot pause is already installed for {session_id}"
    );
    (paused_rx, resume_tx)
}

/// One-shot test seam: pause one named session's resolution
/// between the delivered snapshot and the source lookup, so a
/// test can retire + recreate a source in between. Removes ONLY
/// the matching session's entry.
#[cfg(test)]
async fn run_after_snapshot_pause(session_id: &str) {
    let pair = AFTER_SNAPSHOT_PAUSE.lock().unwrap().remove(session_id);
    if let Some((paused, resume)) = pair {
        let _ = paused.send(());
        let _ = resume.await;
    }
}

impl AppState {
    /// Finish every journaled settlement attempt in `brain`'s
    /// partition (2f7b turn-2 F4): an attempt whose session
    /// checkpoint (the durable registry blob, retained rows
    /// included) stands at/past the attempt's next cursor for
    /// this source published — its receipts stand and the
    /// journal drops; behind it (or with no durable checkpoint
    /// at all), the attempt failed and the receipts it
    /// introduced retract. Runs at fresh brain open, before
    /// each ack settles, and at agent end, so a retraction
    /// that failed in-process (or a daemon exit between the
    /// settlement and checkpoint commits) still converges.
    ///
    /// Requires the EXCLUSIVE settlement guard (2f7b t3 F2): an
    /// ack holds it from its first receipt through checkpoint
    /// publish, so recovery can never observe an in-flight
    /// attempt's committed receipt + journal next to its
    /// not-yet-published checkpoint and retract a receipt that
    /// is about to stand.
    ///
    /// Never guesses (2f7b t3 F4): a checkpoint that cannot be
    /// READ, or a position that cannot be computed, refuses —
    /// the error returns and that attempt's receipts and
    /// journal stay untouched for the next pass. Only a
    /// genuinely absent checkpoint counts as unpublished. An
    /// undecodable checkpoint or a failed settle still logs
    /// loudly and keeps its journal row for the next pass.
    pub(crate) fn recover_pending_presented_for_brain(
        &self,
        _settlement: &tokio::sync::RwLockWriteGuard<'_, HashMap<BrainName, Arc<OpenBrain>>>,
        brain: &OpenBrain,
    ) -> Result<(), StoreError> {
        let bus = brain.partition.bus();
        let pending = bus.pending_presented()?;
        for attempt in pending {
            let blob = self
                .registry
                .restore(&attempt.session_id)?
                .and_then(|r| r.state)
                .and_then(|s| s.cursor_blob);
            let checkpoint = match Cursor::decode_opt(blob.as_deref()) {
                Ok(c) => c,
                Err(e) => {
                    tracing::error!(session = %attempt.session_id, error = %e, "checkpoint undecodable during settlement recovery; journal kept");
                    continue;
                }
            };
            let legacy_key = format!("session:{}", attempt.session_id);
            let agents = if legacy_key == attempt.agent_id {
                vec![attempt.agent_id.clone()]
            } else {
                vec![attempt.agent_id.clone(), legacy_key]
            };
            let at = bus.effective_position(&checkpoint, &agents)?;
            let want = bus.effective_position(&attempt.next_cursor, &agents)?;
            let published = want >= 1 && at >= want;
            match bus.settle_pending_presented(&attempt.attempt_id, published) {
                Ok(()) => {
                    tracing::warn!(
                        session = %attempt.session_id,
                        brain = %brain.canonical,
                        published,
                        "recovered incomplete bus settlement from journal"
                    );
                }
                Err(e) => {
                    tracing::error!(session = %attempt.session_id, error = %e, "settlement recovery failed; journal kept");
                }
            }
        }
        Ok(())
    }

    /// One ack attempt: resolve, validate the WHOLE batch at the
    /// brain-store ack boundary, verify every source, settle every
    /// source, and only then persist the new cursor — a refusal
    /// surfaces before any of those writes move a position, and a
    /// crash between settle and persist is the idempotent re-ack
    /// brain-store is built for.
    /// Explicit `broadcast:<owner>` ack: the caller NAMED the
    /// broadcast target, so a live group assignment on the same
    /// event is not ambiguity — it settles only the personal cursor
    /// and leaves the group obligation untouched (A9).
    pub async fn ack_broadcast_explicit(
        &self,
        session_id: &str,
        event_ids: &[String],
    ) -> Result<OpaqueCursor, BusError> {
        let mut last_stale: Option<BusError> = None;
        for _ in 0..3 {
            match self.ack_once(session_id, event_ids, true).await {
                Err(BusError::Internal(msg)) if msg.starts_with("stale cursor") => {
                    last_stale = Some(BusError::Internal(msg));
                }
                other => return other,
            }
        }
        Err(last_stale.expect("the loop recorded a stale failure"))
    }

    async fn ack_once(
        &self,
        session_id: &str,
        event_ids: &[String],
        explicit_broadcast: bool,
    ) -> Result<OpaqueCursor, BusError> {
        // Touch first (the live session's heartbeat, as
        // always), then validate against the state publication
        // will seed from (turn-8 F1): an expired session's
        // retained checkpoint IS this ack's base, and an ended
        // agent refuses here — before resolution, before any
        // receipt — instead of at the publish persist.
        let _touched = self.session(session_id);
        let session = self
            .checkpoint_session(session_id)
            .map_err(|e| BusError::Internal(e.to_string()))?;
        let key = agent_key(session_id, &session);
        let expected = session.cursor_blob.clone();
        let stored = stored_cursor(&session)?;
        let resolved = self
            .resolve_for_session(session_id, &session, event_ids, false, true)
            .await?;
        // A12/A9: a legacy event_ids-only ack resolves through the
        // one target rule — valid only for a single non-generation
        // live target. A live group assignment on the same event
        // (broadcast overlap included) makes it ambiguous; an
        // already group-settled event keeps its broadcast target.
        // An explicit broadcast ack skips this inference entirely.
        if !explicit_broadcast && !parse_group_specs(&session.subscriptions)?.is_empty() {
            self.load_groups()?;
            for (ev, _, _) in &resolved {
                if ev.event.class == brain_store::EventClass::PresenceDelta {
                    continue;
                }
                let mut candidates: Vec<brain_store::DeliveryIdentity> = Vec::new();
                if self.broadcast_match(&session, ev)
                    || addressed_to(&session, ev.event.recipient_agent_id.as_deref())
                {
                    if let Ok(id) = brain_store::DeliveryIdentity::for_event(
                        brain_store::SettlementTarget::Broadcast {
                            owner: agent_key(session_id, &session),
                        },
                        ev,
                        None,
                    ) {
                        candidates.push(id);
                    }
                }
                {
                    let guard = self.groups.lock().unwrap_or_else(|p| p.into_inner());
                    if let Some(reg) = guard.as_ref() {
                        for name in reg.group_names() {
                            if let Some(out) = reg.outstanding(&name) {
                                // Only a delivery TO this member is a
                                // candidate for its legacy ack.
                                if out.identity.event_id == ev.event.event_id
                                    && out.assignee == agent_key(session_id, &session)
                                {
                                    candidates.push(out.identity.clone());
                                }
                            }
                        }
                    }
                }
                if candidates.len() > 1 {
                    return Err(BusError::AmbiguousAck(format!(
                        "legacy ack could match {} live targets for {}; name the settlement target",
                        candidates.len(),
                        ev.event.event_id
                    )));
                }
                if candidates
                    .iter()
                    .any(|c| matches!(c.target, brain_store::SettlementTarget::Group { .. }))
                {
                    return Err(BusError::AmbiguousAck(format!(
                        "legacy ack cannot settle group delivery {}; name settlement target group:<name> and its generation",
                        ev.event.event_id
                    )));
                }
                // No live target at all, yet the event matches one of
                // this session's groups and that group has not settled
                // it: a generation-sensitive obligation may exist
                // (assignment expired or not yet claimed), so a legacy
                // ack must not settle it personally either.
                if candidates.is_empty() {
                    let unsettled_group = {
                        let guard = self.groups.lock().unwrap_or_else(|p| p.into_inner());
                        guard.as_ref().is_some_and(|reg| {
                            self.group_matches(&session, ev).iter().any(|spec| {
                                let name = group_spec_name(spec).expect("group");
                                !reg.is_settled(&name, ev)
                            })
                        })
                    };
                    if unsettled_group {
                        return Err(BusError::AmbiguousAck(format!(
                            "legacy ack cannot settle group delivery {}; name settlement target group:<name> and its generation",
                            ev.event.event_id
                        )));
                    }
                }
            }
        }
        // Finish any journaled incomplete settlement in the
        // resolved sources first (2f7b turn-2 F4): a prior
        // attempt whose retraction failed converges against
        // the durable checkpoint before this ack validates.
        // Recovery runs under the exclusive settlement guard
        // (2f7b t3 F2), so it serializes behind any concurrent
        // ack's settle→publish span instead of reading that
        // ack's not-yet-published checkpoint; a recovery that
        // cannot read a checkpoint refuses this ack, receipt-free
        // (2f7b t3 F4). The guard drops before validation and is
        // re-taken for this ack's own settlement below.
        #[cfg(test)]
        run_before_recover_pause(session_id).await;
        {
            let settlement = self.settlement_guard().await;
            let mut recovered: Vec<BrainName> = Vec::new();
            for (_, brain, _) in &resolved {
                if !recovered.contains(&brain.canonical) {
                    recovered.push(brain.canonical.clone());
                    self.recover_pending_presented_for_brain(&settlement, brain)
                        .map_err(|e| map_store_err(e, &stored))?;
                }
            }
        }
        // Settle against the incarnations actually resolved:
        // brain-store reconciles the checkpoint per touched source
        // IN MEMORY (a position earned against a dead log retires,
        // a legacy position binds), and the token below carries
        // the stored checkpoint as the only blob it may replace —
        // so a refused ack still moves nothing, not even a rebind.
        let agents = receipt_agents(session_id, &session);
        let mut reconciled = stored.clone();
        for (_, brain, _) in &resolved {
            reconciled = brain
                .partition
                .bus()
                .reconciled_cursor_for(&reconciled, &agents)
                .map_err(|e| map_store_err(e, &stored))?;
        }
        let sourced: Vec<SourcedEvent> = resolved.iter().map(|(ev, _, _)| ev.clone()).collect();
        // Sent evidence for the boundary, refreshed from durable
        // presented rows (post-restart identity) under this key —
        // from EVERY checkpoint source, not only the resolved
        // ones: an id committed in A must conflict here when it
        // reappears in B.
        self.seed_checkpoint_evidence(session_id, &key, &stored)
            .await?;
        let sent = self
            .bus_sessions()
            .with(session_id, &key, |d| d.sent.clone());
        // Gap rule (item 63, de0a F1): between a source's position
        // and its highest acked slot, a slot this session was never
        // owed (ineligible under the SAME predicate the inbox
        // delivers by, or archived below the live window) is
        // crossable; an eligible unacked slot still refuses.
        // Broadcast settlement owes broadcast/addressed slots only:
        // group-only slots are owed to the group checkpoint, never
        // to this session's personal cursor, so they are crossable
        // here and can never strand a broadcast ack behind them.
        let subs = parse_specs(&session.subscriptions)?;
        let mut highest: BTreeMap<&BrainName, (i64, &Arc<OpenBrain>, &BrainName)> = BTreeMap::new();
        for (ev, brain, local) in &resolved {
            let entry = highest
                .entry(&ev.source)
                .or_insert((ev.event.seq, brain, local));
            if ev.event.seq > entry.0 {
                entry.0 = ev.event.seq;
            }
        }
        let mut skip = brain_store::SkipSlots::new();
        for (source, (upto, brain, local)) in highest {
            // What no pull has named is not crossable.
            let owed = self.owed_events(
                session_id,
                &session,
                &subs,
                brain,
                session.covers(local),
                true,
                Surface::Pull,
            );
            // Presence deltas are never ack-owed: always crossable.
            let eligible = |e: &SourcedEvent| {
                e.event.class != brain_store::EventClass::PresenceDelta && owed(e)
            };
            let crossable = brain
                .partition
                .bus()
                .skippable_between(reconciled.position(source), upto, &eligible)
                .map_err(|e| map_store_err(e, &stored))?;
            if !crossable.is_empty() {
                skip.insert(source.clone(), crossable);
            }
        }
        let validated = stored
            .validate_ack_reconciled_skipping(&reconciled, &sourced, &sent, &skip)
            .map_err(|e| map_store_err(e, &stored))?;
        let by_source: HashMap<BrainName, Arc<OpenBrain>> = resolved
            .iter()
            .map(|(ev, brain, _)| (ev.source.clone(), brain.clone()))
            .collect();
        for source in validated.sources() {
            let brain = by_source.get(source).ok_or_else(|| {
                BusError::Internal(format!("validated source {source} unresolved"))
            })?;
            brain
                .partition
                .bus()
                .verify_presented(&validated)
                .map_err(|e| map_store_err(e, &stored))?;
        }
        // Settlement and publish are ONE retirement-free span
        // (b149 turn-5 F2): the guard lands BEFORE the first
        // `presented` receipt is written and is held through the
        // checkpoint publish, so a multi-source ack can never be
        // refused at publish with one source's durable receipt
        // already committed and its checkpoint still at zero.
        // The guard is the EXCLUSIVE settlement guard (turn-6
        // F3): a first registration commits under a shared
        // open-map read, which the old read guard could not
        // exclude — a registration landing mid-span refused the
        // publish on the binding check and stranded the receipt.
        // Every handle is proven still-live under the guard
        // first, and the session's agent binding is re-checked
        // against the token before any receipt writes — a
        // binding that changed since validation refuses here,
        // receipt-free, and the CAS retry above re-resolves
        // against current reality.
        let live_sources: Vec<(BrainName, Arc<OpenBrain>)> = resolved
            .iter()
            .map(|(_, brain, local)| (local.clone(), brain.clone()))
            .collect();
        let open = self.settlement_guard().await;
        if !Self::handles_still_live(&open, &live_sources) {
            return Err(BusError::Internal(format!(
                "stale cursor for session {session_id}"
            )));
        }
        // Turn-8 F1: the comparison reads the state publication
        // will seed from, not the cache alone — a session that
        // expired (or whose agent ended) since validation
        // compares against its retained checkpoint here, or
        // refuses receipt-free on the end, exactly as the
        // publish under this same guard will.
        let current = self
            .checkpoint_session(session_id)
            .map_err(|e| BusError::Internal(e.to_string()))?;
        // Turn-7 F2: the checkpoint comparison runs HERE, under
        // the settlement guard, before the first receipt — a
        // disjoint ack that moved the blob between this attempt's
        // snapshot and guard acquisition loses receipt-free, and
        // checkpoint publication stays serialized under this
        // same guard through `ack_cursor_validated_live_under`
        // below, so the comparison cannot be lost after it wins.
        // A speculative `presented` row behind a refused ack is
        // never written.
        if current.cursor_blob != expected {
            return Err(BusError::Internal(format!(
                "stale cursor for session {session_id}"
            )));
        }
        // A4: generation fence under the settlement guard, BEFORE
        // any presented receipt is written.
        if let (Some(role), Some(gen), Some(agent)) =
            (&current.role, current.role_generation, &current.agent_id)
        {
            self.registry
                .check_role_generation(role, agent, gen, chrono::Utc::now())
                .map_err(|e| BusError::Internal(e.to_string()))?;
        }
        let current_agent = current.agent_id;
        if validated
            .check_checkpoint_target(session_id, current_agent.as_deref())
            .is_err()
        {
            return Err(BusError::Internal(format!(
                "stale cursor for session {session_id}"
            )));
        }
        // 2f7b t1 F1: presented receipts exist only with a
        // durably written checkpoint. Snapshot pre-existing
        // presented rows, then settle + publish as one
        // recoverable boundary: any failure after the first
        // settlement retracts exactly the rows this attempt
        // introduced (preserving the snapshot), so a refused
        // ack — a later source's settle failure or the
        // registry checkpoint write failing — leaves no
        // presented receipt behind.
        let mut preserve: HashMap<BrainName, Vec<String>> = HashMap::new();
        for source in validated.sources() {
            let ids = by_source[source]
                .partition
                .bus()
                .presented_slot_ids(&validated)
                .map_err(|e| map_store_err(e, &stored))?;
            preserve.insert(source.clone(), ids);
        }
        let mut attempted: Vec<BrainName> = Vec::new();
        let mut failure: Option<BusError> = None;
        for source in validated.sources() {
            attempted.push(source.clone());
            if let Err(e) = by_source[source]
                .partition
                .bus()
                .record_presented(&validated)
            {
                failure = Some(map_store_err(e, &stored));
                break;
            }
        }
        if failure.is_none() {
            #[cfg(test)]
            run_after_settle_pause(session_id).await;
            // Publish under the same guard, against the very handles
            // this ack resolved and settled: no source can have been
            // retired — or retired and recreated — since settlement.
            if let Err(e) = self.ack_cursor_validated_live_under(
                &open,
                session_id,
                expected.as_deref(),
                &validated,
                &live_sources,
            ) {
                failure = Some(match e {
                    StoreError::StaleCursor(_) => {
                        BusError::Internal(format!("stale cursor for session {session_id}"))
                    }
                    other => map_store_err(other, &stored),
                });
            }
        }
        if let Some(err) = failure {
            for source in &attempted {
                let keep = preserve.get(source).map_or(&[][..], |v| &v[..]);
                if let Err(re) = by_source[source]
                    .partition
                    .bus()
                    .retract_presented(&validated, keep)
                {
                    tracing::error!(session = %session_id, source = %source, error = %re, "failed to retract presented receipts after refused ack");
                }
            }
            return Err(err);
        }
        // The checkpoint is durable: confirm the journaled
        // attempts (2f7b turn-2 F4). A failed confirm is not
        // an ack failure — recovery sees the published
        // checkpoint and drops the journal then.
        for source in validated.sources() {
            if let Err(e) = by_source[source]
                .partition
                .bus()
                .confirm_presented(&validated)
            {
                tracing::error!(session = %session_id, source = %source, error = %e, "failed to confirm settlement journal after published ack");
            }
        }
        self.release_settled(session_id, &session, validated.next_cursor());
        Ok(OpaqueCursor(validated.next_cursor().encode()))
    }
}

// ── D2 docket (item 36): daemon transition + lazy expiry sweep ──────
//
// The daemon-side half of the docket: the store's
// `Ledger::transition_guarded` owns the claim CAS, guards, and gate
// revalidation; this layer owns the WALL CLOCK (lease computation
// from `[bus] docket_lease_secs`), the guard values (from `[bus]`),
// proposal-evidence RESOLUTION (the store checks pointer shape
// only), and the completion emit the store writes atomically on
// accept/cancel. Epic 13 M3 calls this from the plan verb; there is
// no other caller yet and no wire op here.
//
// EXPIRY CONTRACT (v1, no background timer): expiry is LAZY. The
// sweep runs when a brain freshly opens (`AppState::brain`) and at
// the top of every `docket_transition` for its brain, so any path
// that reports or mutates claim state through this layer sweeps
// first. A lease that elapsed while nothing touched the brain
// releases at the next touch — never silently mid-read elsewhere.

use brain_store::ledger::{DocketExtras, Transition};
use brain_store::{Item, Pointer};
use chrono::Utc;

/// The actor stamped on item_events rows the expiry sweep appends.
pub(crate) const EXPIRY_ACTOR: &str = "braind-expiry";

impl AppState {
    /// Run the docket `Expire` row over every open brain once,
    /// returning the `(brain, item)` pairs actually released. One
    /// brain's failure is logged and never blocks the others.
    pub async fn expire_dockets_once(&self) -> Vec<(BrainName, i64)> {
        let now = Utc::now().to_rfc3339();
        let mut released = Vec::new();
        for (name, brain) in self.open_brains().await {
            match brain.partition.ledger().expire_leases(EXPIRY_ACTOR, &now) {
                Ok(ids) => released.extend(ids.into_iter().map(|id| (name.clone(), id))),
                Err(e) => {
                    tracing::warn!(brain = %name, error = %e, "docket expiry sweep failed")
                }
            }
        }
        released
    }

    /// One docket transition against `brain`'s item `id`, with the
    /// daemon's clock, guards, evidence resolution, and completion
    /// emission applied. A claim whose `lease_until` is EMPTY gets
    /// `now + [bus] docket_lease_secs`; a propose's evidence pointers
    /// must RESOLVE (live record / existing row / bus event, the E4
    /// evidence path) and are rewritten to their canonical spellings
    /// before the store binds them; accept and cancel queue their
    /// completion event in the transition's own transaction and
    /// drain the outbox before returning. No actor identity is
    /// checked anywhere here (trusted-local).
    pub async fn docket_transition(
        &self,
        brain: &BrainName,
        id: i64,
        t: Transition,
        actor: &str,
    ) -> Result<Item, StoreError> {
        self.docket_transition_with(brain, id, t, actor, &DocketExtras::default())
            .await
    }

    /// [`AppState::docket_transition`] with the [`DocketExtras`] that
    /// commit or roll back in the transition's own transaction (item
    /// 64 F4): the propose epoch check and a claim/propose checklist.
    pub async fn docket_transition_with(
        &self,
        brain: &BrainName,
        id: i64,
        t: Transition,
        actor: &str,
        extras: &DocketExtras,
    ) -> Result<Item, StoreError> {
        let b = self.brain(brain).await?;
        let now_dt = Utc::now();
        let now = now_dt.to_rfc3339();
        let t = match t {
            Transition::Claim {
                agent_id,
                lease_until,
                mode,
                gate_agent_id,
                worktree,
                expected_epoch,
            } => Transition::Claim {
                agent_id,
                lease_until: if lease_until.trim().is_empty() {
                    (now_dt
                        + chrono::Duration::seconds(
                            i64::try_from(self.config.bus.docket_lease_secs)
                                .unwrap_or(i64::MAX)
                                .max(1),
                        ))
                    .to_rfc3339()
                } else {
                    lease_until
                },
                mode,
                gate_agent_id,
                worktree,
                expected_epoch,
            },
            Transition::Propose { evidence } => Transition::Propose {
                evidence: self.resolve_proposal_evidence(id, &evidence).await?,
            },
            other => other,
        };
        let emit = match &t {
            Transition::Accept => Some(self.completion_emit(brain, id, "accept", actor)),
            Transition::Cancel => Some(self.completion_emit(brain, id, "cancel", actor)),
            _ => None,
        };
        let completes = emit.is_some();
        let item = {
            let _guard = b.write_lock().await;
            // Lazy expiry first: the transition (and the claim state
            // it returns) never observes an unreleased stale lease
            // in this brain.
            b.partition.ledger().expire_leases(EXPIRY_ACTOR, &now)?;
            b.partition.ledger().transition_with(
                id,
                t,
                actor,
                &now,
                &self.config.bus.guards(),
                emit.as_ref(),
                extras,
            )?
        };
        if completes {
            // Same cadence as every mutating dispatch: the row the
            // transition queued is drained before the caller reads
            // the result (backlog, if any, is the report's, reported
            // inside publish_outbox_once — never fatal here).
            self.publish_outbox_once().await;
        }
        Ok(item)
    }

    /// The completion emit for accept/cancel: completion class,
    /// targeted at the item's own brain (the space whose log carries
    /// it — subscriptions match at read time, as in the plan verb's
    /// transition emits). The ledger fills `item_id`, `item_ref`
    /// (`space:items:id`), `actor`, and `title` into `data` inside
    /// the transition transaction.
    ///
    /// M3 (item 42): a delegation item's completion is ADDRESSED to
    /// its delegator (`data.delegator_agent_id`, stamped by
    /// `bus delegate` at creation) — the delegator waits on exactly
    /// this event. Addressing is routing only: space subscribers
    /// still see it via their subscription, and an item with no
    /// delegator in `data` (every non-delegation docket) keeps the
    /// unaddressed D2 shape byte-for-byte.
    ///
    /// The recipient is NOT looked up here (item 64 F7): this emit is
    /// built before the transition lock, so a lookup here could fail
    /// (or race) independently of the transition and silently
    /// downgrade the completion to unaddressed. The ledger derives
    /// the recipient from the item row it reads INSIDE the
    /// transition transaction and propagates any read/decode error,
    /// refusing the accept/cancel instead of committing a downgrade.
    fn completion_emit(
        &self,
        brain: &BrainName,
        id: i64,
        transition: &'static str,
        actor: &str,
    ) -> brain_store::OutboxEmit {
        let mut emit = brain_store::OutboxEmit::new(
            ulid::Ulid::new().to_string(),
            brain.as_str(),
            brain_store::EventClass::Completion,
            format!("item {transition} in {brain}: {brain}:items:{id}"),
        );
        emit.data = serde_json::json!({"transition": transition, "actor": actor});
        emit
    }

    /// Proposal evidence must resolve, mirroring the learn path's
    /// record-evidence rule (the E4-extended one: an `events` row
    /// cites the bus): a live record, an in-bounds chunk, an
    /// existing row. Each pointer is rewritten to the canonical
    /// spelling of what it resolved to. Refusals name the pointer.
    async fn resolve_proposal_evidence(
        &self,
        id: i64,
        evidence: &[String],
    ) -> Result<Vec<String>, StoreError> {
        let refused = |p: &str, why: String| StoreError::TransitionRefused {
            id,
            reason: format!("proposal evidence {p:?} does not resolve: {why}"),
        };
        let mut out = Vec::with_capacity(evidence.len());
        for raw in evidence {
            let p = Pointer::parse(raw)?;
            let local = p.brain().localize(&self.origin);
            let b = self
                .brain(&local)
                .await
                .map_err(|e| refused(raw, e.to_string()))?;
            let resolved = match &p {
                Pointer::Record { entity, .. } | Pointer::Chunk { entity, .. } => {
                    let shadow = b
                        .partition
                        .resolve(entity)?
                        .filter(|s| !s.tombstoned)
                        .ok_or_else(|| refused(raw, "no live record".into()))?;
                    match &p {
                        Pointer::Chunk { range, .. } => {
                            let n = b
                                .knowledge
                                .version_chunk_count(&shadow.current_version_id)
                                .await? as u32;
                            if range.end >= n {
                                return Err(refused(
                                    raw,
                                    format!("chunk range out of bounds (record has {n} chunks)"),
                                ));
                            }
                            Pointer::chunk(b.canonical.clone(), &shadow.entity_id, *range)
                        }
                        _ => Pointer::record(b.canonical.clone(), &shadow.entity_id),
                    }
                }
                Pointer::Row {
                    collection, key, ..
                } => {
                    let bus_event = if collection == brain_store::collections::EVENTS {
                        b.partition.bus().get(key)?
                    } else {
                        None
                    };
                    let key = if collection == brain_store::collections::ITEMS {
                        let item_id = key
                            .parse::<i64>()
                            .ok()
                            .filter(|i| b.partition.ledger().get(*i).is_ok())
                            .ok_or_else(|| refused(raw, "no such row".into()))?;
                        item_id.to_string()
                    } else if let Some(event) = bus_event {
                        event.event_id
                    } else {
                        b.partition
                            .collections()
                            .get(collection, key)?
                            .ok_or_else(|| refused(raw, "no such row".into()))?;
                        key.clone()
                    };
                    Pointer::row(b.canonical.clone(), collection, key)
                }
            };
            out.push(resolved.to_string());
        }
        Ok(out)
    }
}

// ── M4 presence_delta (item 43) ─────────────────────────────────────
//
// The ONE new behavior of the epic-13 closing gate. On a successful
// registry register/end the daemon appends ONE `presence_delta`
// event to each SPACE brain the session is attached to at that
// moment: a plain brain is its own space; a bundle attachment emits
// to its `bundle_space` instead (exactly one hop, deduped against a
// direct attachment to that space). Presence truth stays DERIVED
// (`AgentRow::is_present`) — deltas are notifications, never truth.
//
// Deltas are NOT routed through `bus_outbox`: the registry and the
// partitions are different databases, so there is no shared
// transaction to queue in. The registry commit lands FIRST (the
// caller's transaction), deltas append directly afterwards; a crash
// (or a failed append) between the two loses deltas while the
// roster remains correct. Every failure here is logged loudly and
// swallowed: a delta failure never fails a registration or an end.
// Heartbeats emit no deltas — nothing on the heartbeat path calls
// this.

/// Which registry lifecycle edge a presence delta reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresenceChange {
    Registered,
    Ended,
}

impl PresenceChange {
    pub fn as_str(&self) -> &'static str {
        match self {
            PresenceChange::Registered => "registered",
            PresenceChange::Ended => "ended",
        }
    }
}

impl AppState {
    /// Append the `presence_delta` for one committed register/end
    /// to every space `session` is attached to right now (see the
    /// module note above). Fire-after-commit: the caller invokes
    /// this only after the registry transaction landed. Infallible
    /// by contract — per-space failures log at error level and the
    /// remaining spaces still get their delta.
    pub async fn emit_presence_delta(
        &self,
        session_id: &str,
        session: &Session,
        change: PresenceChange,
    ) {
        let Some(agent_id) = session.agent_id.clone() else {
            tracing::error!(
                session = %session_id,
                change = change.as_str(),
                "presence_delta: session has no agent_id; delta not emitted"
            );
            return;
        };
        // Attached candidates: exact brains plus every brain a
        // prefix attachment currently covers.
        let mut candidates: Vec<BrainName> = Vec::new();
        for att in &session.attachments {
            match &att.spec {
                NameSpec::Exact(name) => candidates.push(name.clone()),
                NameSpec::Prefix(prefix) => match self.catalog.expand_prefix(prefix) {
                    Ok(names) => candidates.extend(names),
                    Err(e) => tracing::error!(
                        session = %session_id,
                        prefix = %prefix,
                        error = %e,
                        "presence_delta: prefix expansion failed; its spaces get no delta"
                    ),
                },
            }
        }
        // Resolve each candidate to its ONE space (bundle -> its
        // bundle_space, one hop only; plain/space -> itself),
        // deduped in attachment order.
        let mut spaces: Vec<BrainName> = Vec::new();
        for name in candidates {
            let brain = match self.brain(&name).await {
                Ok(b) => b,
                Err(e) => {
                    tracing::error!(
                        session = %session_id,
                        brain = %name,
                        error = %e,
                        "presence_delta: cannot open attached brain; delta lost for it"
                    );
                    continue;
                }
            };
            let target = match brain.partition.partition_kind() {
                Ok(brain_store::partition::PartitionKind::Bundle { space }) => {
                    space.localize(&self.origin)
                }
                Ok(_) => name.clone(),
                Err(e) => {
                    tracing::error!(
                        session = %session_id,
                        brain = %name,
                        error = %e,
                        "presence_delta: partition kind unreadable; delta lost for it"
                    );
                    continue;
                }
            };
            if !spaces.contains(&target) {
                spaces.push(target);
            }
        }
        if spaces.is_empty() {
            return;
        }
        // Labels ride as provenance on the ONE body line (present
        // labels only, JSON-quoted so the line stays parseable and
        // preview-sized); the sender column carries the agent_id
        // like every other event. NOT the outbox data footer —
        // presence is a direct append, never outbox-published, and
        // must not masquerade as one.
        let mut body = format!("presence {}: {}", change.as_str(), agent_id);
        for (key, value) in [
            ("harness", &session.harness),
            ("model", &session.model),
            ("harness_session", &session.harness_session),
            ("cwd", &session.cwd),
            ("persona", &session.persona),
            ("parent_agent_id", &session.parent_agent_id),
        ] {
            if let Some(value) = value {
                body.push_str(&format!(
                    " {key}={}",
                    serde_json::to_string(value).unwrap_or_else(|_| "\"\"".into())
                ));
            }
        }
        body.push_str(&format!(
            " session_id={}",
            serde_json::to_string(session_id).unwrap_or_else(|_| "\"\"".into())
        ));
        for space in spaces {
            let brain = match self.brain(&space).await {
                Ok(b) => b,
                Err(e) => {
                    tracing::error!(
                        session = %session_id,
                        space = %space,
                        agent = %agent_id,
                        change = change.as_str(),
                        error = %e,
                        "presence_delta: cannot open space; delta lost (roster remains authoritative)"
                    );
                    continue;
                }
            };
            let mut event = brain_store::NewEvent::new(
                ulid::Ulid::new().to_string(),
                brain_store::EventClass::PresenceDelta,
                body.clone(),
            );
            event.agent_id = Some(agent_id.clone());
            // Deliberately NO brain write lock: a bus append is one
            // atomic store transaction (the partition connection
            // serializes it, exactly like the D3 closeout append),
            // while the daemon write lock exists for multi-step
            // invariants. Taking it here would let an unrelated
            // in-flight writer block — or, when the caller itself
            // holds that lock across a re-register, DEADLOCK — the
            // registration ack this emission follows.
            if let Err(e) = brain
                .partition
                .bus()
                .append_with_caps_now(&event, &self.config.bus.caps())
            {
                tracing::error!(
                    session = %session_id,
                    space = %space,
                    agent = %agent_id,
                    change = change.as_str(),
                    error = %e,
                    "presence_delta append failed; delta lost (roster remains authoritative)"
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(id: &str, class: EventClass, tag: &str) -> BusEvent {
        BusEvent {
            incarnation: None,
            delivery_id: None,
            settlement_target: None,
            generation: None,
            sender_agent_id: None,
            wake_eligible: false,
            event_id: id.into(),
            class,
            tag: tag.into(),
            preview: EventPreview::new(&format!("body of {id}")),
            follow_ref: format!("space:events:{id}"),
            at: "2026-11-27T00:00:00Z".into(),
        }
    }

    #[test]
    fn preview_elides_at_the_cap_on_char_boundaries() {
        let body = "é".repeat(PREVIEW_MAX_CHARS + 50);
        let p = EventPreview::new(&body);
        assert!(p.truncated());
        assert_eq!(p.text().chars().count(), PREVIEW_MAX_CHARS);
        let short = EventPreview::new("hi");
        assert!(!short.truncated());
        assert_eq!(short.text(), "hi");
        // Exactly at the cap: nothing elided.
        let exact = EventPreview::new(&"é".repeat(PREVIEW_MAX_CHARS));
        assert!(!exact.truncated());
        assert_eq!(exact.text().chars().count(), PREVIEW_MAX_CHARS);
    }

    #[test]
    fn preview_from_wire_checks_the_cap_and_preserves_the_flag() {
        // 200 multibyte chars: accepted, flag preserved either way.
        for flag in [true, false] {
            let p = EventPreview::from_wire("é".repeat(200), flag).unwrap();
            assert_eq!(p.text().chars().count(), 200);
            assert_eq!(p.truncated(), flag);
        }
        // 201 multibyte chars: refused, flag notwithstanding.
        assert_eq!(
            EventPreview::from_wire("é".repeat(201), true),
            Err(BusError::PreviewTooLong(201))
        );
        assert_eq!(
            EventPreview::from_wire(String::new(), false)
                .unwrap()
                .text(),
            ""
        );
    }

    #[test]
    fn project_tag_is_deterministic_and_match_independent() {
        // No stored tags: the implicit source brain name.
        assert_eq!(project_tag("space", &[]), "space");
        // Smallest stored tag wins, whatever order storage (or the
        // delivering subscription match) presents them in.
        let tags: Vec<String> = vec!["topic/build".into(), "alerts".into(), "topic/ci".into()];
        let mut reversed = tags.clone();
        reversed.reverse();
        assert_eq!(project_tag("space", &tags), "alerts");
        assert_eq!(project_tag("space", &reversed), "alerts");
        assert_eq!(project_tag("space", &["only".into()]), "only");
    }

    #[test]
    fn digest_construction_enforces_bounds_counts_and_flag() {
        let ids = |n: usize| (0..n).map(|i| format!("e{i}")).collect::<Vec<String>>();
        // At the cap, complete: 20 listed of 20 unacked.
        let d = BusDigest::new(vec![(EventClass::Chat, 20)], ids(20), false).unwrap();
        assert_eq!(d.counts(), [(EventClass::Chat, 20)]);
        assert_eq!(d.oldest_unacked_event_ids().len(), 20);
        assert!(!d.truncated());
        // 21 listed ids refuse outright.
        assert_eq!(
            BusDigest::new(vec![(EventClass::Chat, 21)], ids(21), false),
            Err(BusError::DigestTooLong(21))
        );
        // At the cap with more behind: counts stay complete (21),
        // truncated says the 21st exists.
        let d = BusDigest::new(vec![(EventClass::Chat, 21)], ids(20), true).unwrap();
        assert!(d.truncated());
        assert_eq!(d.counts(), [(EventClass::Chat, 21)]);
        // The same shape lying about the flag refuses, both ways.
        assert!(matches!(
            BusDigest::new(vec![(EventClass::Chat, 21)], ids(20), false),
            Err(BusError::InvalidDigest(_))
        ));
        assert!(matches!(
            BusDigest::new(vec![(EventClass::Chat, 20)], ids(20), true),
            Err(BusError::InvalidDigest(_))
        ));
        // More ids listed than the counts account for refuses.
        assert!(matches!(
            BusDigest::new(vec![(EventClass::Chat, 1)], ids(2), false),
            Err(BusError::InvalidDigest(_))
        ));
        // Duplicate class counts refuse (counts are per class).
        assert!(matches!(
            BusDigest::new(
                vec![(EventClass::Chat, 1), (EventClass::Chat, 1)],
                ids(2),
                false
            ),
            Err(BusError::InvalidDigest(_))
        ));
        // Empty digest (absent digest = empty) is valid.
        assert!(BusDigest::new(vec![], vec![], false).is_ok());
        // Wire classes: 0 and 999 refuse, never default to chat.
        assert_eq!(
            BusDigest::from_wire(vec![(0, 1)], ids(1), false),
            Err(BusError::UnknownClass(0))
        );
        assert_eq!(
            BusDigest::from_wire(vec![(999, 1)], ids(1), false),
            Err(BusError::UnknownClass(999))
        );
    }

    #[test]
    fn wire_class_values_round_trip_and_unknown_refuses() {
        for class in EventClass::ALL {
            assert_eq!(
                EventClass::from_wire_value(class.to_wire_value()).unwrap(),
                class
            );
        }
        // 0 = unspecified, 999 = from the future: both refuse,
        // never default to Chat.
        assert_eq!(
            EventClass::from_wire_value(0),
            Err(BusError::UnknownClass(0))
        );
        assert_eq!(
            EventClass::from_wire_value(999),
            Err(BusError::UnknownClass(999))
        );
    }

    // Turn-2 finding 3: a digest listing the same id twice (or an
    // empty id) must not claim completeness against its counts.
    #[test]
    fn digest_construction_rejects_empty_or_repeated_ids() {
        assert!(matches!(
            BusDigest::new(
                vec![(EventClass::Chat, 2)],
                vec!["e1".into(), "e1".into()],
                false
            ),
            Err(BusError::InvalidDigest(_))
        ));
        assert!(matches!(
            BusDigest::new(vec![(EventClass::Chat, 1)], vec![String::new()], false),
            Err(BusError::InvalidDigest(_))
        ));
    }

    // T3c: the rendered digest text — one definition for envelope,
    // shim content[1] and the stream fallback. Empty renders empty
    // (absent contract); one event renders header + one line
    // naming class/tag/event_id/ref through BOTH entry points.
    #[test]
    fn rendered_digest_empty_is_absent_and_lines_match_across_surfaces() {
        let empty = InboxDigest {
            counts: Vec::new(),
            items: Vec::new(),
            truncated: false,
            notices: Vec::new(),
        };
        assert_eq!(render_envelope_digest(&empty), "");
        assert_eq!(render_stream_digest(&[], &[], &[], &[], 0), "");

        let preview = EventPreview::new("two\nlines");
        let inbox = InboxDigest {
            counts: vec![(EventClass::Blocker, 1)],
            items: vec![InboxItem {
                event_id: "e9".into(),
                class: EventClass::Blocker,
                tag: "space/topic".into(),
                from: Some("writer".into()),
                follow_ref: "space:events:e9".into(),
                item_ref: None,
                preview: preview.clone(),
                state: InboxState::Unread,
                at: "2026-11-27T00:00:00Z".into(),
                settlement_target: None,
                generation: None,
            }],
            truncated: false,
            notices: Vec::new(),
        };
        let from_inbox = render_envelope_digest(&inbox);
        let from_stream = render_stream_digest(
            &[BusEvent {
                incarnation: None,
                delivery_id: None,
                settlement_target: None,
                generation: None,
                sender_agent_id: None,
                wake_eligible: false,
                event_id: "e9".into(),
                class: EventClass::Blocker,
                tag: "space/topic".into(),
                preview,
                follow_ref: "space:events:e9".into(),
                at: "2026-11-27T00:00:00Z".into(),
            }],
            &[],
            &[],
            &[],
            0,
        );
        assert_eq!(from_inbox, from_stream, "one digest definition");
        assert!(
            from_inbox.starts_with("braind-digest: 1 unacked (blocker=1)"),
            "{from_inbox}"
        );
        let line = from_inbox.lines().nth(1).unwrap();
        for needle in [
            "blocker",
            "tag=space/topic",
            "event_id=e9",
            "ref=space:events:e9",
        ] {
            assert!(line.contains(needle), "line names {needle}: {line}");
        }
        assert_eq!(from_inbox.lines().count(), 2, "preview stays one line");

        // Truncation and resync are loud lines, never a silent gap.
        let mut truncated = inbox.clone();
        truncated.truncated = true;
        assert!(render_envelope_digest(&truncated).contains("truncated"));
        let notices = render_stream_notices(&[], &["cursor pre-window".into()], &[]);
        assert!(
            notices.contains("RESYNC REQUIRED: cursor pre-window"),
            "{notices}"
        );
    }

    // P1 (item 44): helpers for the seam-clamp tests.
    fn p1_item(id: &str, class: EventClass, body: &str) -> InboxItem {
        InboxItem {
            event_id: id.into(),
            class,
            tag: "space".into(),
            from: Some("writer".into()),
            follow_ref: format!("space:events:{id}"),
            item_ref: None,
            preview: EventPreview::new(body),
            state: InboxState::Unread,
            at: "2026-11-27T00:00:00Z".into(),
            settlement_target: None,
            generation: None,
        }
    }

    fn p1_event(item: &InboxItem) -> BusEvent {
        BusEvent {
            incarnation: None,
            delivery_id: None,
            settlement_target: None,
            generation: None,
            sender_agent_id: None,
            wake_eligible: false,
            event_id: item.event_id.clone(),
            class: item.class,
            tag: item.tag.clone(),
            preview: item.preview.clone(),
            follow_ref: item.follow_ref.clone(),
            at: item.at.clone(),
        }
    }

    /// 2 blockers + 1 owner question + 20 fat chats, counts complete
    /// at 502 (the bulk gate's shape in miniature).
    fn p1_digest() -> InboxDigest {
        let fat = "x".repeat(200);
        let mut items = vec![
            p1_item("b1", EventClass::Blocker, "blocked one"),
            p1_item("b2", EventClass::Blocker, "blocked two"),
            p1_item("q1", EventClass::OwnerQuestion, "owner, decide?"),
        ];
        for i in 0..20 {
            items.push(p1_item(&format!("c{i}"), EventClass::Chat, &fat));
        }
        InboxDigest {
            // EventClass::ALL (closed-list) order, as digest() builds.
            counts: vec![
                (EventClass::Chat, 499),
                (EventClass::Blocker, 2),
                (EventClass::OwnerQuestion, 1),
            ],
            items,
            truncated: true,
            notices: Vec::new(),
        }
    }

    // P1 (a, unit half): the envelope render clamps to the seam cap
    // — pointer tokens included in the SAME 300-token total —
    // priority previews evict chat first, counts stay complete.
    #[test]
    fn envelope_render_clamps_to_seam_budget_priority_first() {
        let rendered = render_envelope_digest(&p1_digest());
        let tokens = brain_core::chunk::est_tokens(&rendered);
        assert!(
            tokens + SEAM_POINTER_TOKENS <= SEAM_TOKEN_BUDGET,
            "pointer {SEAM_POINTER_TOKENS} + envelope {tokens} exceeds \
             the {SEAM_TOKEN_BUDGET}-token seam total:\n{rendered}"
        );
        let event_lines = rendered.lines().filter(|l| l.starts_with("- ")).count();
        assert!(
            event_lines <= SEAM_MAX_ITEMS,
            "envelope shows {event_lines} items over the seam cap:\n{rendered}"
        );
        for id in ["b1", "b2", "q1"] {
            assert!(
                rendered.contains(&format!("event_id={id}")),
                "priority preview {id} evicted:\n{rendered}"
            );
        }
        assert!(
            rendered
                .starts_with("braind-digest: 502 unacked (chat=499 blocker=2 owner_question=1)"),
            "counts must stay complete under the clamp:\n{rendered}"
        );
        assert!(rendered.contains("truncated"), "{rendered}");
        // The clamp is in the structured path too: the clamped
        // digest itself carries <= cap items and truncated=true.
        let clamped =
            clamp_digest_for_envelope(&p1_digest(), SEAM_MAX_ITEMS, ENVELOPE_TOKEN_BUDGET);
        assert!(clamped.items().len() <= SEAM_MAX_ITEMS);
        assert!(clamped.truncated());
        assert_eq!(clamped.counts(), p1_digest().counts());
        // Clamping is idempotent (AppState clamps, renderer re-clamps).
        assert_eq!(render_envelope_digest(&clamped), rendered);
    }

    // P1 (c): shim stream-path vs envelope-path byte identity for
    // the same session state, INCLUDING under the clamp.
    #[test]
    fn envelope_and_stream_renders_byte_identical_under_clamp() {
        let digest = p1_digest();
        let mut counts_digest = digest.clone();
        // The stream buffer knows only its own events: align the
        // counts to the buffered set for the identity check.
        counts_digest.counts = vec![
            (EventClass::Chat, 20),
            (EventClass::Blocker, 2),
            (EventClass::OwnerQuestion, 1),
        ];
        counts_digest.truncated = false;
        let events: Vec<BusEvent> = digest.items().iter().map(p1_event).collect();
        let from_envelope = render_envelope_digest(&counts_digest);
        let from_stream = render_stream_digest(&events, &[], &[], &[], 0);
        assert_eq!(from_envelope, from_stream, "one renderer, two paths");
        assert!(from_envelope.contains("truncated"), "{from_envelope}");
    }

    // P1 (3): the seam pointer is one daemon-owned constant,
    // counted INSIDE the 300-token total by a test constant.
    #[test]
    fn seam_pointer_text_is_bounded_and_counted_in_budget() {
        assert!(SEAM_POINTER_TEXT.is_ascii(), "len==chars accounting");
        assert!(
            brain_core::chunk::est_tokens(SEAM_POINTER_TEXT) < SEAM_POINTER_TOKENS,
            "the bus pointer is one part of the reserved hook output"
        );
        const { assert!(ENVELOPE_MIN_TOKENS <= ENVELOPE_TOKEN_BUDGET) };
        assert_eq!(
            SEAM_POINTER_TOKENS + ENVELOPE_TOKEN_BUDGET,
            SEAM_TOKEN_BUDGET,
            "pointer + envelope share ONE seam total"
        );
        assert_eq!(SEAM_TOKEN_BUDGET, 300);
        assert_eq!(SEAM_MAX_ITEMS, 5);
        for needle in ["digest", "inbox", "no delivery-time bound", "Subordinate"] {
            assert!(
                SEAM_POINTER_TEXT.contains(needle),
                "pointer must say {needle:?}: {SEAM_POINTER_TEXT}"
            );
        }
    }

    // P1 (e): copy lint — no language promising delivery. Queued
    // durably is the strongest claim any seam text may make.
    #[test]
    fn seam_copy_never_promises_delivery() {
        let rendered = render_envelope_digest(&p1_digest());
        let notices = render_stream_notices(&[], &["cursor pre-window".into()], &["boom".into()]);
        let stream = render_stream_digest(&[ev("e1", EventClass::Chat, "space")], &[], &[], &[], 3);
        for text in [SEAM_POINTER_TEXT, &rendered, &notices, &stream] {
            let lower = text.to_lowercase();
            for banned in [
                "reached",
                "delivered to recipient",
                "will be notified",
                "has been delivered",
            ] {
                assert!(
                    !lower.contains(banned),
                    "seam copy promises delivery ({banned:?}): {text}"
                );
            }
        }
        assert!(
            SEAM_POINTER_TEXT.contains("queued durably"),
            "{SEAM_POINTER_TEXT}"
        );
    }

    // ---- item 66 (review codex-20261204-060313-9026 F1-F3) ----

    fn est(s: &str) -> usize {
        brain_core::chunk::est_tokens(s)
    }

    /// Run one shipped hook script with `payload` on stdin and return
    /// the context text it injects (Claude/Codex/Muse
    /// `additionalContext`, agy `injectSteps` systemMessage).
    fn run_hook(script: &str, payload: &str) -> String {
        use std::io::Write;
        use std::process::{Command, Stdio};
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../clients")
            .join(script);
        let mut child = Command::new("bash")
            .arg(&path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap_or_else(|e| panic!("spawn {path:?}: {e} (hook tests need bash + jq)"));
        child
            .stdin
            .take()
            .unwrap()
            .write_all(payload.as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        let v: serde_json::Value = serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|e| panic!("{script} emitted no JSON ({e}); needs jq on PATH"));
        v.pointer("/hookSpecificOutput/additionalContext")
            .or_else(|| v.pointer("/injectSteps/0/systemMessage/systemMessage"))
            .and_then(|t| t.as_str())
            .unwrap_or_else(|| panic!("{script}: no injected context in {v}"))
            .to_string()
    }

    /// Every harness's FULL SessionStart seam output per branch: the
    /// sum of every hook that injects at that seam (Claude and agy
    /// each fire two). (label, estimated tokens of everything emitted)
    fn emitted_seam_costs() -> Vec<(&'static str, usize)> {
        let startup = r#"{"hook_event_name":"SessionStart","source":"startup"}"#;
        let compact = r#"{"hook_event_name":"SessionStart","source":"compact"}"#;
        let agy = r#"{"hookEventName":"SessionStart"}"#;
        let cost = |scripts: &[(&str, &str)]| -> usize {
            scripts.iter().map(|(s, p)| est(&run_hook(s, p))).sum()
        };
        let claude_s1 = "claude-code/hooks/scripts/braind-session-start.sh";
        let claude_cost = |payload: &str| -> usize {
            let out = crate::hook::claude::session_start(payload.as_bytes())
                .expect("claude session_start emitted no JSON");
            let v: serde_json::Value = serde_json::from_str(&out).unwrap();
            let ctx = v
                .pointer("/hookSpecificOutput/additionalContext")
                .and_then(|t| t.as_str())
                .unwrap_or_else(|| panic!("claude session_start: no injected context in {v}"));
            est(ctx)
        };
        let codex_cost = |payload: &str| -> usize {
            let out = crate::hook::codex::session_start(payload.as_bytes())
                .expect("codex session_start emitted no JSON");
            let v: serde_json::Value = serde_json::from_str(&out).unwrap();
            let ctx = v
                .pointer("/hookSpecificOutput/additionalContext")
                .and_then(|t| t.as_str())
                .unwrap_or_else(|| panic!("codex session_start: no injected context in {v}"));
            est(ctx)
        };
        vec![
            (
                "muse",
                cost(&[("muse/hooks/scripts/braind-session-start.sh", "{}")]),
            ),
            ("codex startup", codex_cost(startup)),
            ("codex compact", codex_cost(compact)),
            (
                "agy",
                cost(&[
                    ("agy/hooks/scripts/braind-session-start.sh", agy),
                    ("agy/hooks/scripts/braind-bus-pointer.sh", agy),
                ]),
            ),
            ("claude startup", claude_cost(startup)),
            ("claude compact", claude_cost(compact)),
            // Without the plugin, the script is the only Claude hook.
            ("claude script startup", cost(&[(claude_s1, startup)])),
            ("claude script compact", cost(&[(claude_s1, compact)])),
        ]
    }

    // F1: the renderer reserves what the hooks REALLY emit (measured
    // from the shipped scripts, not the bare pointer constant), and
    // every harness's seam output + a nonempty first-reply digest
    // stays inside the ONE 300-token total.
    #[test]
    fn emitted_seam_output_plus_digest_fits_300_per_harness() {
        let costs = emitted_seam_costs();
        let worst = costs.iter().map(|(_, c)| *c).max().unwrap();
        assert!(
            worst <= SEAM_POINTER_TOKENS,
            "the renderer reserves {SEAM_POINTER_TOKENS} tokens but a harness really \
             emits {worst}: {costs:?}"
        );
        assert!(
            SEAM_POINTER_TOKENS - worst < 12,
            "the reserve {SEAM_POINTER_TOKENS} is loose against the real worst case \
             {worst} (digest room wasted): {costs:?}"
        );
        // Ordinary first-reply digests: the recorded owner question,
        // and a clamp-filling heavy digest.
        let ordinary = render_envelope_digest(&InboxDigest {
            counts: vec![(EventClass::OwnerQuestion, 1)],
            items: vec![p1_item("q1", EventClass::OwnerQuestion, "owner, decide?")],
            truncated: false,
            notices: Vec::new(),
        });
        let heavy = render_envelope_digest(&p1_digest());
        // Item 71: the legacy HTTP envelope's archive-resync notice
        // (ten followable ids from one source).
        let resync = render_resync_envelope(&p6room_archive_resync_reason());
        assert!(!ordinary.is_empty());
        for (label, emitted) in &costs {
            for digest in [&ordinary, &heavy, &resync] {
                let total = emitted + est(digest);
                assert!(
                    total <= SEAM_TOKEN_BUDGET,
                    "{label}: hook output {emitted} + digest {} = {total} > \
                     {SEAM_TOKEN_BUDGET}:\n{digest}",
                    est(digest)
                );
            }
        }
    }

    /// Reviewer's F2 shape: ten chats tagged `space`, 26-char event
    /// ids, 49-char previews.
    fn f2_digest() -> InboxDigest {
        let items: Vec<InboxItem> = (0..10)
            .map(|i| {
                let mut it = p1_item(
                    &format!("01M8ZV9YBREAW194XVN9K{i:05}"),
                    EventClass::Chat,
                    &"p".repeat(49),
                );
                it.follow_ref = format!("space:events:{}", it.event_id);
                it
            })
            .collect();
        InboxDigest {
            counts: vec![(EventClass::Chat, 10)],
            items,
            truncated: false,
            notices: Vec::new(),
        }
    }

    // F2 (boundary 1): the clamp measures the EXACT serialized text
    // (newline separators included) before admitting each whole line,
    // at every budget that can hold the mandatory summary.
    #[test]
    fn clamp_measures_exact_serialized_text_including_separators() {
        let digest = f2_digest();
        for budget in ENVELOPE_MIN_TOKENS..=400 {
            let clamped = clamp_digest_for_envelope(&digest, 10, budget);
            let lines: Vec<String> = clamped
                .items()
                .iter()
                .map(|i| digest_event_line(i.class, &i.tag, &i.event_id, &i.follow_ref, &i.preview))
                .collect();
            let text = render_digest_lines(clamped.counts(), &lines, clamped.truncated());
            assert!(
                est(&text) <= budget,
                "budget {budget}: serialized digest is {} tokens:\n{text}",
                est(&text)
            );
        }
        // And through the real renderer at the shipped seam cap.
        let text = render_envelope_digest(&digest);
        assert!(
            est(&text) <= ENVELOPE_TOKEN_BUDGET,
            "{}:\n{text}",
            est(&text)
        );
    }

    // F2 (boundary 2): a configured budget too small for the
    // mandatory summary (header + truncation marker) is raised to the
    // documented floor, so the envelope never exceeds the budget it
    // actually uses; worst-case realistic counts fit the floor.
    #[test]
    fn tiny_configured_budget_is_floored_not_exceeded() {
        assert_eq!(envelope_budget(16), ENVELOPE_MIN_TOKENS);
        assert_eq!(envelope_budget(1), ENVELOPE_MIN_TOKENS);
        assert_eq!(envelope_budget(1024), ENVELOPE_TOKEN_BUDGET);
        assert_eq!(
            envelope_budget(ENVELOPE_TOKEN_BUDGET),
            ENVELOPE_TOKEN_BUDGET
        );
        let tiny = clamp_digest_for_envelope(&f2_digest(), 5, envelope_budget(16));
        let text = render_digest_lines(tiny.counts(), &[], tiny.truncated());
        assert!(tiny.truncated(), "{text}");
        assert!(
            est(&text) <= ENVELOPE_MIN_TOKENS,
            "{} tok:\n{text}",
            est(&text)
        );
        // Worst realistic counts: all six classes at 1e6 unacked, with
        // the minimal notice line riding along.
        let worst: Vec<(EventClass, u64)> =
            EventClass::ALL.iter().map(|c| (*c, 1_000_000)).collect();
        let summary = format!("{}\n{TRUNCATED_LINE}", digest_header(&worst));
        let minimal = minimal_notice_line(1_000_000, 1_000_000, 1_000_000, 1_000_000);
        assert!(
            est(&format!("{summary}\n{minimal}")) <= ENVELOPE_MIN_TOKENS,
            "mandatory summary + minimal notice exceeds the floor {ENVELOPE_MIN_TOKENS}"
        );
    }

    fn gap20() -> BusDigest {
        let ids: Vec<String> = (0..20)
            .map(|i| format!("01M8ZV9YBREAW194XVN9K{i:05}"))
            .collect();
        BusDigest::new(vec![(EventClass::Chat, 40)], ids, true).unwrap()
    }

    /// The recorded owner-question digest, as the daemon renders it
    /// into the terminal envelope.
    fn owner_terminal() -> String {
        render_envelope_digest(&InboxDigest {
            counts: vec![(EventClass::OwnerQuestion, 1)],
            items: vec![p1_item("q1", EventClass::OwnerQuestion, "owner, decide?")],
            truncated: false,
            notices: Vec::new(),
        })
    }

    // F3 (a): terminal digest + a 20-id coalescing gap + resync is
    // ONE budget at final composition; the gap/resync stay loud and
    // only whole event lines survive.
    #[test]
    fn terminal_digest_plus_gap_is_one_budget() {
        let terminal = owner_terminal();
        let out = compose_terminal_digest(
            &terminal,
            &[gap20()],
            &["cursor pre-window".into()],
            &["boom".into()],
            0,
        );
        assert!(
            est(&out) <= ENVELOPE_TOKEN_BUDGET,
            "final composition {} tok > {ENVELOPE_TOKEN_BUDGET}:\n{out}",
            est(&out)
        );
        assert!(out.starts_with("braind-digest: 1 unacked"), "{out}");
        assert!(out.contains("RESYNC REQUIRED"), "{out}");
        assert!(out.contains("coalesced"), "{out}");
        assert!(
            out.contains("event_id=q1"),
            "the owner-question preview outranks the long notice form: {out}"
        );
        for line in out.lines().filter(|l| l.starts_with("- ")) {
            assert!(
                terminal.contains(line),
                "event line must stay whole: {line}"
            );
        }
        // No notices: the daemon's compliant digest passes unchanged.
        assert_eq!(
            compose_terminal_digest(&terminal, &[], &[], &[], 0),
            terminal
        );
        // A fat terminal digest still yields to the notice (event
        // lines dropped whole, loudly truncated), counts intact.
        let fat = render_envelope_digest(&f2_digest());
        let out = compose_terminal_digest(&fat, &[gap20()], &["x".repeat(500)], &[], 7);
        assert!(
            est(&out) <= ENVELOPE_TOKEN_BUDGET,
            "{} tok:\n{out}",
            est(&out)
        );
        assert!(out.contains("RESYNC REQUIRED"), "{out}");
        assert!(out.contains("truncated"), "{out}");
        assert!(
            out.starts_with("braind-digest: 10 unacked (chat=10)"),
            "{out}"
        );
    }

    // F3 (b): the notices-only reply is clamped too (many ids, long
    // reasons, several errors) and still names the resync; so is the
    // stream fallback with events and notices.
    #[test]
    fn notices_only_reply_is_clamped() {
        let errors: Vec<String> = (0..6)
            .map(|i| format!("stream error {i} {}", "e".repeat(200)))
            .collect();
        let out = render_stream_digest(
            &[],
            &[gap20(), gap20()],
            &["cursor pre-window ".repeat(20), "second".into()],
            &errors,
            3,
        );
        assert!(
            est(&out) <= ENVELOPE_TOKEN_BUDGET,
            "notices-only reply {} tok:\n{out}",
            est(&out)
        );
        assert!(out.contains("RESYNC REQUIRED"), "{out}");
        let events: Vec<BusEvent> = (0..4)
            .map(|i| ev(&format!("e{i}"), EventClass::Chat, "space"))
            .collect();
        let out = render_stream_digest(&events, &[gap20()], &["cursor".into()], &errors, 5);
        assert!(
            est(&out) <= ENVELOPE_TOKEN_BUDGET,
            "{} tok:\n{out}",
            est(&out)
        );
        assert!(out.contains("RESYNC REQUIRED"), "{out}");
    }

    /// The reviewer's item-71 shape: one source `p6room` with ten
    /// archived events owed, rendered as the archive-resync refusal.
    fn p6room_archive_resync_reason() -> String {
        let source = BrainName::parse("p6room").unwrap();
        let gap = brain_store::ArchiveGap {
            source: source.clone(),
            incarnation: "inc".into(),
            from_seq: 0,
            floor_seq: 11,
            resume_seq: 11,
            eligible_archived: 10,
            eligible_seqs: (1..=10).collect(),
            followable_ids: (0..10)
                .map(|i| format!("01M8ZV9YBREAW194XVN9K{i:05}"))
                .collect(),
        };
        match archive_resync(&Cursor::new(), &[(source, gap)]) {
            BusError::ResyncRequired { reason, .. } => reason,
            other => panic!("expected a resync refusal, got {other:?}"),
        }
    }

    // Item 71 (472f F18): the HTTP envelope renders the archive-resync
    // reason through the SAME bounded composition the shim uses (not
    // the full-form line), so the notice fits the envelope budget and
    // the seam total (shipped pointer + envelope) stays inside 300 on
    // every harness.
    #[test]
    fn http_archive_resync_notice_is_bounded_and_matches_the_shim() {
        let reason = p6room_archive_resync_reason();
        assert!(
            reason.chars().count() > 500,
            "the unbounded form is the problem under test: {reason}"
        );
        let http = render_resync_envelope(&reason);
        assert_eq!(
            http,
            render_stream_digest(&[], &[], std::slice::from_ref(&reason), &[], 0),
            "HTTP and the shim's notices-only reply agree"
        );
        assert!(http.contains("RESYNC REQUIRED"), "stays loud: {http}");
        assert!(
            est(&http) <= ENVELOPE_TOKEN_BUDGET,
            "{} tok > {ENVELOPE_TOKEN_BUDGET}:\n{http}",
            est(&http)
        );
    }

    /// A digest row whose ids, tag and ref have production widths.
    fn wide_item(n: u32, class: EventClass, body: &str) -> InboxItem {
        let id = format!("01M8ZV9YBREAW194XVN9K{n:05}");
        let mut item = p1_item(&id, class, body);
        item.tag = "plan/braind-hooks".into();
        item.follow_ref = format!("plan/braind-hooks:events:{id}");
        item
    }

    // A higher-priority line that does not fit whole is shortened,
    // never skipped in favour of a smaller, lower-priority one.
    #[test]
    fn a_long_blocker_is_shortened_rather_than_displaced_by_chat() {
        let blocker = wide_item(1, EventClass::Blocker, &"b".repeat(250));
        let mut items = vec![blocker.clone()];
        for n in 2..6 {
            items.push(wide_item(n, EventClass::Chat, "ok"));
        }
        let digest = InboxDigest {
            counts: vec![(EventClass::Chat, 4), (EventClass::Blocker, 1)],
            items,
            truncated: false,
            notices: Vec::new(),
        };
        let named = format!("event_id={}", blocker.event_id);
        for budget in ENVELOPE_MIN_TOKENS..=ENVELOPE_TOKEN_BUDGET {
            let clamped = clamp_digest_for_envelope(&digest, SEAM_MAX_ITEMS, budget);
            assert!(
                clamped.items().first().map(|i| &i.event_id) == Some(&blocker.event_id)
                    || clamped.items().is_empty(),
                "budget {budget}: {:?}",
                clamped.items()
            );
            assert_eq!(
                clamp_digest_for_envelope(&clamped, SEAM_MAX_ITEMS, budget),
                clamped,
                "budget {budget}: the clamp is idempotent"
            );
        }
        let envelope = render_envelope_digest(&digest);
        assert!(envelope.contains(&named), "{envelope}");

        // The same rule when notices share the budget, on both the
        // stream render and the shim's recomposition of a rendered
        // terminal digest.
        let events: Vec<BusEvent> = digest
            .items()
            .iter()
            .map(|i| {
                let mut e = ev(&i.event_id, i.class, &i.tag);
                e.follow_ref = i.follow_ref.clone();
                e.preview = i.preview.clone();
                e
            })
            .collect();
        let resync = ["archive resync: 3 archived events; in plan/braind-hooks".to_string()];
        let errors = ["ack refused: gap below the acked event in plan/braind-hooks".to_string()];
        let stream = render_stream_digest(&events, &[gap20()], &resync, &errors, 7);
        let terminal = render_digest_lines(
            digest.counts(),
            &digest
                .items()
                .iter()
                .map(|i| digest_event_line(i.class, &i.tag, &i.event_id, &i.follow_ref, &i.preview))
                .collect::<Vec<_>>(),
            false,
        );
        let composed = compose_terminal_digest(&terminal, &[gap20()], &resync, &errors, 7);
        for out in [stream, composed] {
            assert!(out.contains(&named), "{out}");
            assert!(
                brain_core::chunk::est_tokens(&out) <= ENVELOPE_TOKEN_BUDGET,
                "{out}"
            );
        }
    }

    // A pointer line never shows part of an id: a long reason is cut
    // between words.
    #[test]
    fn resync_pointer_never_cuts_an_id() {
        let id = "tester/testhost/room:events:01M8ZV9YBREAW194XVN9K00000";
        for lead in 0..120 {
            let reason = format!("{}{id} is no longer replayable", "x ".repeat(lead / 2));
            let line = render_resync_envelope(&reason);
            assert!(
                line.contains(id) || !line.contains("tester/"),
                "lead {lead}: {line}"
            );
        }
    }

    // Item 71 (9026 F8/F10): tier selection prefers the tier that keeps
    // the higher-priority CLASSES, then the count. A 145-char blocker, a
    // 3-char chat and a 20-event coalescing gap: the long notice form
    // admits only the chat; the minimal one keeps the blocker.
    #[test]
    fn notice_tier_selection_keeps_the_blocker_over_a_chat() {
        // Real 26-char event ids and `p6room:events:` refs: with them
        // the blocker line (256 chars) no longer fits beside the long
        // coalesce notice, but does beside the minimal one.
        let blocker_id = "01M8ZV9YBREAW194XVN9KBLK01";
        let chat_id = "01M8ZV9YBREAW194XVN9KCHT01";
        let mut blocker = ev(blocker_id, EventClass::Blocker, "p6room");
        blocker.preview = EventPreview::new(&"b".repeat(145));
        blocker.follow_ref = format!("p6room:events:{blocker_id}");
        let mut chat = ev(chat_id, EventClass::Chat, "p6room");
        chat.preview = EventPreview::new("hey");
        chat.follow_ref = format!("p6room:events:{chat_id}");
        let out = render_stream_digest(&[blocker, chat], &[gap20()], &[], &[], 0);
        assert!(
            est(&out) <= ENVELOPE_TOKEN_BUDGET,
            "{} tok:\n{out}",
            est(&out)
        );
        assert!(out.contains("coalesced"), "the gap stays loud: {out}");
        assert!(
            out.contains(&format!("event_id={blocker_id}")),
            "the blocker outranks the chat in tier selection: {out}"
        );
    }

    // ── ack laws, against the daemon's own EventSource ──────────────

    const LAW: &str = "sess-law";

    /// `team/alpha` and `team/beta`, and one session subscribed to
    /// `subs`.
    async fn law_state(
        home: &std::path::Path,
        subs: &[&str],
    ) -> std::sync::Arc<crate::state::AppState> {
        let st = open_state(home);
        for name in ["team/alpha", "team/beta"] {
            st.create_brain(&BrainName::parse(name).unwrap(), "a")
                .await
                .unwrap();
        }
        b149_subscribe(&st, LAW, subs);
        st
    }

    /// The ids one finite subscription delivers from `cursor`.
    async fn replay(
        st: &crate::state::AppState,
        cursor: Option<&OpaqueCursor>,
    ) -> Result<Vec<String>, BusError> {
        let subs = st.session_snapshot(LAW).subscriptions;
        let mut rx = EventSource::subscribe(st, LAW, &subs, cursor).await?;
        let mut ids = Vec::new();
        while let Some(frame) = rx.recv().await {
            ids.push(frame?.event_id.clone());
        }
        Ok(ids)
    }

    /// Deliver everything unacked and report it all written.
    async fn deliver_and_send(st: &crate::state::AppState) -> Vec<String> {
        let ids = replay(st, None).await.unwrap();
        EventSource::mark_sent(st, LAW, &ids).await.unwrap();
        ids
    }

    fn checkpoint(st: &crate::state::AppState) -> Option<Vec<u8>> {
        st.session_snapshot(LAW).cursor_blob
    }

    /// A cursor that has delivered nothing.
    fn start() -> OpaqueCursor {
        OpaqueCursor(brain_store::Cursor::new().encode())
    }

    /// What is still unacked: a replay from the stored checkpoint.
    async fn unacked(st: &crate::state::AppState) -> Vec<String> {
        let held = checkpoint(st).map_or_else(start, OpaqueCursor);
        replay(st, Some(&held)).await.unwrap()
    }

    #[tokio::test]
    async fn subscribe_ack_advances_cursor() {
        let home = tempfile::tempdir().unwrap();
        let st = law_state(home.path(), &["team/"]).await;
        let e1 = b149_append(&st, "team/alpha", 1, vec![]).await;
        let e2 = b149_append(&st, "team/alpha", 2, vec![]).await;
        let ids = deliver_and_send(&st).await;
        assert_eq!(ids, [e1.clone(), e2.clone()]);

        let before = checkpoint(&st);
        let after = b149_ack(&st, LAW, &ids).await.unwrap();
        assert_ne!(before.as_ref(), Some(&after.0), "ack advances the cursor");
        assert_eq!(checkpoint(&st), Some(after.0.clone()));
        // Re-subscribing from the new cursor redelivers nothing…
        assert!(replay(&st, Some(&after)).await.unwrap().is_empty());
        // …while an older cursor still replays both.
        assert_eq!(replay(&st, Some(&start())).await.unwrap(), [e1, e2]);
    }

    #[tokio::test]
    async fn ack_of_unknown_or_foreign_ids_refuses_and_holds_cursor() {
        let home = tempfile::tempdir().unwrap();
        let st = law_state(home.path(), &["team/alpha"]).await;
        b149_append(&st, "team/alpha", 1, vec![]).await;
        let other = b149_append(&st, "team/beta", 2, vec![]).await;
        deliver_and_send(&st).await;
        let before = checkpoint(&st);
        let nope = b149_id(9999);
        assert_eq!(
            b149_ack(&st, LAW, std::slice::from_ref(&nope)).await,
            Err(BusError::UnknownEvent(nope))
        );
        assert_eq!(
            b149_ack(&st, LAW, std::slice::from_ref(&other)).await,
            Err(BusError::ForeignEvent(other)),
            "an event outside the subscription is foreign, not ackable"
        );
        assert_eq!(checkpoint(&st), before, "refused ack moves nothing");
    }

    #[tokio::test]
    async fn read_marks_without_advancing_the_cursor() {
        let home = tempfile::tempdir().unwrap();
        let st = law_state(home.path(), &["team/"]).await;
        let e1 = b149_append(&st, "team/alpha", 1, vec![]).await;
        assert_eq!(deliver_and_send(&st).await, [e1.clone()]);
        let unread = st.inbox_page(LAW, 10).await.unwrap();
        assert_eq!(unread[0].state, InboxState::Unread);
        let before = checkpoint(&st);
        let got = EventSource::read(&*st, LAW, std::slice::from_ref(&e1))
            .await
            .unwrap();
        assert_eq!(got[0].event_id, e1);
        let read = st.inbox_page(LAW, 10).await.unwrap();
        assert_eq!(read[0].state, InboxState::Read, "read state is recorded");
        assert_eq!(checkpoint(&st), before, "read never acks");
        // And the event still replays (unacked) on re-subscribe.
        assert_eq!(unacked(&st).await, [e1]);
    }

    // A batch with a valid prefix then a gap must advance NOTHING:
    // it validates whole and commits only whole.
    #[tokio::test]
    async fn rejected_ack_after_valid_prefix_advances_nothing() {
        let home = tempfile::tempdir().unwrap();
        let st = law_state(home.path(), &["team/"]).await;
        for n in 1..=3 {
            b149_append(&st, "team/alpha", n, vec![]).await;
        }
        let ids = deliver_and_send(&st).await;
        let before = checkpoint(&st);
        let gap = [ids[0].clone(), ids[2].clone()];
        assert_eq!(
            b149_ack(&st, LAW, &gap).await,
            Err(BusError::NonContiguousAck(ids[2].clone()))
        );
        assert_eq!(checkpoint(&st), before, "gap after prefix: no advance");
        // Replay still yields everything.
        assert_eq!(unacked(&st).await, ids);
    }

    // A batch naming one id twice acks it once (`Cursor::advance`: a
    // repeated event_id dedupes), exactly as naming it once would.
    #[tokio::test]
    async fn a_repeated_id_in_one_batch_acks_once() {
        let home = tempfile::tempdir().unwrap();
        let st = law_state(home.path(), &["team/"]).await;
        let e1 = b149_append(&st, "team/alpha", 1, vec![]).await;
        let e2 = b149_append(&st, "team/alpha", 2, vec![]).await;
        deliver_and_send(&st).await;
        let before = checkpoint(&st);
        b149_ack(&st, LAW, &[e1.clone(), e1.clone()])
            .await
            .expect("a repeated id is one ack");
        assert_ne!(checkpoint(&st), before, "the ack advanced");
        assert_eq!(unacked(&st).await, [e2], "only the named event settled");
    }

    // Progress is PER-SOURCE: source B acks while source A has
    // earlier unacked events, and neither position leaks into the
    // other.
    #[tokio::test]
    async fn ack_is_per_source_independent() {
        let home = tempfile::tempdir().unwrap();
        let st = law_state(home.path(), &["team/"]).await;
        let a1 = b149_append(&st, "team/alpha", 1, vec![]).await;
        let b1 = b149_append(&st, "team/beta", 2, vec![]).await;
        let a2 = b149_append(&st, "team/alpha", 3, vec![]).await;
        deliver_and_send(&st).await;
        // beta advances while alpha is fully unacked…
        let after_b = b149_ack(&st, LAW, &[b1]).await.unwrap();
        // …and replay from there yields only alpha's events.
        assert_eq!(
            replay(&st, Some(&after_b)).await.unwrap(),
            [a1.clone(), a2.clone()]
        );
        // Within alpha, contiguity still binds.
        assert_eq!(
            b149_ack(&st, LAW, std::slice::from_ref(&a2)).await,
            Err(BusError::NonContiguousAck(a2.clone()))
        );
        assert_eq!(checkpoint(&st), Some(after_b.0));
        let done = b149_ack(&st, LAW, &[a1, a2]).await.unwrap();
        assert!(replay(&st, Some(&done)).await.unwrap().is_empty());
    }

    // An event never written to the session cannot be acked, whether
    // it was never delivered or only queued: only mark_sent makes it
    // ackable, and a refused ack leaves replay as it was.
    #[tokio::test]
    async fn seeded_but_unsent_id_cannot_ack() {
        let home = tempfile::tempdir().unwrap();
        let st = law_state(home.path(), &["team/"]).await;
        let e1 = b149_append(&st, "team/alpha", 1, vec![]).await;
        let one = std::slice::from_ref(&e1);
        let before = checkpoint(&st);
        assert_eq!(
            b149_ack(&st, LAW, one).await,
            Err(BusError::UnsentEvent(e1.clone())),
            "never even subscribed: unsent"
        );
        // Queued, then discarded before the write: still unmarked.
        assert_eq!(replay(&st, None).await.unwrap(), one);
        assert_eq!(
            b149_ack(&st, LAW, one).await,
            Err(BusError::UnsentEvent(e1.clone())),
            "queued then discarded unsent: still refuses"
        );
        assert_eq!(checkpoint(&st), before, "cursor unmoved throughout");
        assert_eq!(deliver_and_send(&st).await, one);
        b149_ack(&st, LAW, one).await.unwrap();
    }

    // An ABSENT cursor replays from the start, but a present and
    // unusable one refuses with a resync from the checkpoint, never
    // a silent empty or partial replay, and the checkpoint holds.
    #[tokio::test]
    async fn resyncs_on_unusable_cursor_and_holds_checkpoint() {
        let home = tempfile::tempdir().unwrap();
        let st = law_state(home.path(), &["team/"]).await;
        let e1 = b149_append(&st, "team/alpha", 1, vec![]).await;
        let e2 = b149_append(&st, "team/alpha", 2, vec![]).await;
        deliver_and_send(&st).await;
        let acked = b149_ack(&st, LAW, std::slice::from_ref(&e1)).await.unwrap();
        assert_eq!(replay(&st, None).await.unwrap(), [e1.clone(), e2.clone()]);

        // Well formed, but ahead of the checkpoint: seq 2 of a log
        // acked through 1 would silently skip e2.
        let source = BrainName::parse("tester/testhost/team/alpha").unwrap();
        let incarnation = b149_positions(&st, LAW)
            .incarnation(&source)
            .expect("the acked position is bound")
            .to_string();
        let ahead = b149_positions(&st, LAW)
            .with_recovery_position(&source, 2, &incarnation)
            .encode();
        let unusable: [Vec<u8>; 10] = [
            b"not json".to_vec(),
            Vec::new(),
            br#"{"v":99,"pos":{"team/alpha":2}}"#.to_vec(),
            br#"{"pos":{"team/alpha":1}}"#.to_vec(),
            br#"{"v":1}"#.to_vec(),
            br#"{"v":1,"pos":{"team/alpha":1,"team/beta":"x"}}"#.to_vec(),
            br#"{"v":1,"pos":{"team/alpha":-1}}"#.to_vec(),
            br#"{"v":1,"pos":{"team/alpha":1.5}}"#.to_vec(),
            br#"{"v":1,"pos":[]}"#.to_vec(),
            ahead,
        ];
        for bad in unusable {
            let got = replay(&st, Some(&OpaqueCursor(bad.clone()))).await;
            let Err(BusError::ResyncRequired { reason, cursor }) = got else {
                panic!("cursor {bad:?}: expected a resync, got {got:?}");
            };
            assert!(!reason.is_empty(), "resync for {bad:?} names a reason");
            assert_eq!(cursor, acked, "resync from the checkpoint for {bad:?}");
            assert_eq!(checkpoint(&st), Some(acked.0.clone()), "{bad:?}");
        }

        // An OLDER cursor replays (redelivery, not resync), and the
        // checkpoint itself replays exactly the unacked tail.
        assert_eq!(replay(&st, Some(&start())).await.unwrap(), [e1, e2.clone()]);
        assert_eq!(replay(&st, Some(&acked)).await.unwrap(), [e2]);
    }

    #[tokio::test]
    async fn non_contiguous_ack_refuses_whole() {
        let home = tempfile::tempdir().unwrap();
        let st = law_state(home.path(), &["team/"]).await;
        b149_append(&st, "team/alpha", 1, vec![]).await;
        let e2 = b149_append(&st, "team/alpha", 2, vec![]).await;
        deliver_and_send(&st).await;
        let before = checkpoint(&st);
        assert_eq!(
            b149_ack(&st, LAW, std::slice::from_ref(&e2)).await,
            Err(BusError::NonContiguousAck(e2))
        );
        assert_eq!(checkpoint(&st), before);
    }

    // A9/A10/A12: which target an ack settles, and when it refuses.
    #[tokio::test]
    async fn n1_targeted_ack_legacy_compat_ambiguous_and_stale() {
        // Legacy ack, ordinary single-target session: valid.
        let plain_home = tempfile::tempdir().unwrap();
        let st = law_state(plain_home.path(), &["team/alpha"]).await;
        let plain = b149_append(&st, "team/alpha", 1, vec![]).await;
        deliver_and_send(&st).await;
        st.ack_targeted(LAW, TargetedAck::legacy(vec![plain]))
            .await
            .unwrap();

        // One event owed both as broadcast and to a group, and one
        // owed to a group alone.
        let home = tempfile::tempdir().unwrap();
        let st = law_state(
            home.path(),
            &[
                "team/alpha",
                "group:both=team/alpha",
                "group:only=team/beta",
            ],
        )
        .await;
        let both = b149_append(&st, "team/alpha", 2, vec![]).await;
        let only = b149_append(&st, "team/beta", 3, vec![]).await;
        let page = st.inbox_page(LAW, 10).await.unwrap();
        let generation = page
            .iter()
            .find(|i| i.settlement_target.as_deref() == Some("group:only"))
            .and_then(|i| i.generation)
            .expect("the sole member is assigned");
        let before = checkpoint(&st);
        for id in [&both, &only] {
            let got = st
                .ack_targeted(LAW, TargetedAck::legacy(vec![id.clone()]))
                .await;
            assert!(
                matches!(got, Err(BusError::AmbiguousAck(_))),
                "a legacy ack cannot settle a group delivery: {got:?}"
            );
        }
        let ack = |generation| TargetedAck {
            event_ids: vec![only.clone()],
            target: Some("group:only".into()),
            generation,
        };
        let omitted = st.ack_targeted(LAW, ack(None)).await;
        let stale = st.ack_targeted(LAW, ack(Some(generation + 1))).await;
        for got in [omitted, stale] {
            assert!(matches!(got, Err(BusError::StaleGeneration(_))), "{got:?}");
        }
        assert_eq!(checkpoint(&st), before, "refused acks move nothing");
        st.ack_targeted(LAW, ack(Some(generation))).await.unwrap();
    }

    // Building a digest is presentation only: it moves no cursor and
    // hands nothing over.
    #[tokio::test]
    async fn n1_preview_and_digest_never_ack() {
        let home = tempfile::tempdir().unwrap();
        let st = law_state(home.path(), &["team/"]).await;
        let e1 = b149_append(&st, "team/alpha", 1, vec![]).await;
        deliver_and_send(&st).await;
        b149_ack(&st, LAW, &[e1]).await.unwrap();
        let e2 = b149_append(&st, "team/alpha", 2, vec![]).await;
        let before = checkpoint(&st);
        assert!(before.is_some());

        let pulled = st.pull_digest(LAW).await.unwrap();
        assert_eq!(pulled.items()[0].event_id, e2);
        assert_eq!(checkpoint(&st), before, "pull_digest never acks");
        let envelope = st.envelope_digest(LAW).await.unwrap();
        assert_eq!(envelope.items()[0].event_id, e2);
        assert_eq!(checkpoint(&st), before, "envelope_digest never acks");
        assert_eq!(
            b149_ack(&st, LAW, std::slice::from_ref(&e2)).await,
            Err(BusError::UnsentEvent(e2)),
            "a digest listing is not a delivery"
        );
    }

    // ── D2 (item 36): daemon docket transition + expiry sweep ──────

    fn open_state(home: &std::path::Path) -> std::sync::Arc<crate::state::AppState> {
        use brain_embed::hash_embed::HashEmbedder;
        let embedder = std::sync::Arc::new(HashEmbedder::new(64));
        let mut config = crate::config::Config::default();
        config.origin.user = Some("tester".into());
        config.origin.host = Some("testhost".into());
        config.bus.docket_lease_secs = 60;
        crate::state::AppState::open(
            brain_store::BraindHome::new(home),
            config,
            embedder.clone(),
            embedder,
        )
        .unwrap()
    }

    #[tokio::test]
    async fn d2_daemon_claim_propose_accept_and_lazy_expiry() {
        use brain_store::ledger::Transition;
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        let plan = BrainName::parse("plan/x").unwrap();
        st.create_brain(&plan, "x").await.unwrap();
        let b = st.brain(&plan).await.unwrap();
        let item = b
            .partition
            .ledger()
            .add(
                &brain_store::NewItem {
                    item_type: "task".into(),
                    title: "daemon docket".into(),
                    ..Default::default()
                },
                "orch",
            )
            .unwrap();

        // Claim with an empty lease: the daemon stamps now + 60s
        // ([bus] docket_lease_secs as overridden above).
        let before = Utc::now();
        let claimed = st
            .docket_transition(
                &plan,
                item.id,
                Transition::Claim {
                    agent_id: "agent-1".into(),
                    lease_until: String::new(),
                    mode: Some("read".into()),
                    gate_agent_id: None,
                    worktree: None,
                    expected_epoch: Some(0),
                },
                "agent-1",
            )
            .await
            .unwrap();
        assert_eq!(claimed.claim_epoch, 1);
        let lease = chrono::DateTime::parse_from_rfc3339(&claimed.lease_until.unwrap())
            .unwrap()
            .with_timezone(&Utc);
        let secs = (lease - before).num_seconds();
        assert!((55..=65).contains(&secs), "lease ~60s out, got {secs}");

        // Unresolvable evidence refuses before the store is touched.
        let err = st
            .docket_transition(
                &plan,
                item.id,
                Transition::Propose {
                    evidence: vec!["plan/x:items:999".into()],
                },
                "agent-1",
            )
            .await
            .unwrap_err();
        assert!(matches!(err, StoreError::TransitionRefused { .. }), "{err}");
        assert_eq!(
            b.partition.ledger().get(item.id).unwrap().item.status,
            "in_progress"
        );

        // Resolvable evidence binds (rewritten to its canonical
        // spelling); accept lands done and publishes ONE completion.
        let proposed = st
            .docket_transition(
                &plan,
                item.id,
                Transition::Propose {
                    evidence: vec![format!("plan/x:items:{}", item.id)],
                },
                "agent-1",
            )
            .await
            .unwrap();
        assert!(
            proposed
                .proposal_evidence_json
                .as_deref()
                .unwrap()
                .contains(&format!("tester/testhost/plan/x:items:{}", item.id)),
            "{:?}",
            proposed.proposal_evidence_json
        );
        let accepted = st
            .docket_transition(&plan, item.id, Transition::Accept, "gate-1")
            .await
            .unwrap();
        assert_eq!(accepted.status, "done");
        let events = b.partition.bus().after(0, 10).unwrap();
        assert_eq!(events.len(), 1, "exactly one completion published");
        assert_eq!(events[0].class, brain_store::EventClass::Completion);
        assert!(
            events[0]
                .body
                .contains(&format!("\"item_ref\":\"plan/x:items:{}\"", item.id)),
            "completion payload names space:items:id: {}",
            events[0].body
        );
        assert_eq!(b.partition.bus().outbox_backlog().unwrap().0, 0);

        // Lazy expiry: a claim whose lease is already past releases
        // on the next docket touch of the brain (here, a fresh claim
        // through the daemon — the sweep runs first).
        let stale = b
            .partition
            .ledger()
            .add(
                &brain_store::NewItem {
                    item_type: "task".into(),
                    title: "stale lease".into(),
                    ..Default::default()
                },
                "orch",
            )
            .unwrap();
        b.partition
            .ledger()
            .transition(
                stale.id,
                Transition::Claim {
                    agent_id: "gone".into(),
                    lease_until: "2000-01-01T00:00:00Z".into(),
                    mode: Some("read".into()),
                    gate_agent_id: None,
                    worktree: None,
                    expected_epoch: None,
                },
                "gone",
                "1999-12-31T00:00:00Z",
            )
            .unwrap();
        let reclaimed = st
            .docket_transition(
                &plan,
                stale.id,
                Transition::Claim {
                    agent_id: "agent-2".into(),
                    lease_until: String::new(),
                    mode: Some("read".into()),
                    gate_agent_id: None,
                    worktree: None,
                    expected_epoch: Some(2),
                },
                "agent-2",
            )
            .await
            .unwrap();
        assert_eq!(reclaimed.claim_agent_id.as_deref(), Some("agent-2"));
        assert_eq!(reclaimed.claim_epoch, 3, "expiry bumped, claim bumped");
        assert!(st.expire_dockets_once().await.is_empty());
    }

    // ── b149 turn-3 (item 25): cold-session identity, source
    // discovery, committed retry, recreated brains ────────────────

    fn b149_id(n: u32) -> String {
        format!("01M8D00000000000000000{n:04}")
    }

    async fn b149_append(
        st: &std::sync::Arc<crate::state::AppState>,
        brain: &str,
        n: u32,
        tags: Vec<String>,
    ) -> String {
        let b = st.brain(&BrainName::parse(brain).unwrap()).await.unwrap();
        let mut ev = brain_store::NewEvent::new(
            b149_id(n),
            brain_store::EventClass::Chat,
            format!("body {n}"),
        );
        ev.tags = tags;
        b.partition.bus().append(&ev).unwrap().event_id
    }

    fn b149_subscribe(st: &std::sync::Arc<crate::state::AppState>, s: &str, subs: &[&str]) {
        st.set_subscriptions(s, subs.iter().map(|x| x.to_string()).collect())
            .unwrap();
    }

    async fn b149_ack(
        st: &std::sync::Arc<crate::state::AppState>,
        s: &str,
        ids: &[String],
    ) -> Result<OpaqueCursor, BusError> {
        <crate::state::AppState as EventSource>::ack(st, s, ids).await
    }

    // F1: ack A1=X and B1=Y, append B2=X, restart, FIRST op is an
    // inbox pull: the conflicting X must refuse before delivery,
    // and no ack of it may advance B.
    #[tokio::test]
    async fn b149t3_cold_inbox_first_pull_refuses_conflicting_id() {
        let home = tempfile::tempdir().unwrap();
        let x = b149_id(8001);
        let (page_ids, acked) = {
            let st = open_state(home.path());
            st.create_brain(&BrainName::parse("team/alpha").unwrap(), "a")
                .await
                .unwrap();
            st.create_brain(&BrainName::parse("team/beta").unwrap(), "b")
                .await
                .unwrap();
            b149_subscribe(&st, "sess-cold", &["team/"]);
            let ax = b149_append(&st, "team/alpha", 8001, vec![]).await;
            let by = b149_append(&st, "team/beta", 8002, vec![]).await;
            assert_eq!(ax, x);
            let page = st.inbox_page("sess-cold", 10).await.unwrap();
            let ids: Vec<String> = page.iter().map(|i| i.event_id.clone()).collect();
            assert_eq!(ids.len(), 2, "both sources deliver");
            let acked = b149_ack(&st, "sess-cold", &[ax, by]).await.unwrap();
            // The same ULID lands at B seq 2 — a crossed identity.
            b149_append(&st, "team/beta", 8001, vec![]).await;
            (ids, acked)
        };
        let _ = page_ids;
        // Restart: volatile evidence gone, checkpoint retained.
        let st = open_state(home.path());
        let err = st.inbox_page("sess-cold", 10).await.unwrap_err();
        assert!(
            matches!(err, BusError::Internal(ref m) if m.contains("conflicting")),
            "first cold pull must refuse the conflict, got {err:?}"
        );
        // And acking X can never advance B to 2 on A's identity:
        // it either refuses as B's conflicting copy or retries A's
        // committed slot idempotently — never a new checkpoint.
        if let Ok(cur) = b149_ack(&st, "sess-cold", std::slice::from_ref(&x)).await {
            assert_eq!(cur, acked, "an X ack may only retry A's committed slot");
        }
        let stored = st.session_snapshot("sess-cold").cursor_blob.unwrap();
        assert_eq!(stored, acked.0, "the checkpoint never moved");
    }

    // F2: a retained prefix subscription across delete + recreate +
    // restart receives the NEW brain's first event; a failed delete
    // leaves the checkpoint untouched.
    #[tokio::test]
    async fn b149t3_recreated_brain_delivers_first_events() {
        let home = tempfile::tempdir().unwrap();
        let alpha = BrainName::parse("team/alpha").unwrap();
        let fresh_id = {
            let st = open_state(home.path());
            st.create_brain(&alpha, "a").await.unwrap();
            b149_subscribe(&st, "sess-rec", &["team/"]);
            let a1 = b149_append(&st, "team/alpha", 8101, vec![]).await;
            let page = st.inbox_page("sess-rec", 10).await.unwrap();
            assert_eq!(page.len(), 1);
            b149_ack(&st, "sess-rec", std::slice::from_ref(&a1))
                .await
                .unwrap();
            // Failed delete (no such brain): checkpoint untouched.
            assert!(st
                .delete_brain(&BrainName::parse("team/gamma").unwrap())
                .await
                .is_err());
            assert!(
                st.inbox_page("sess-rec", 10).await.unwrap().is_empty(),
                "acked event does not redeliver after a failed delete"
            );
            st.delete_brain(&alpha).await.unwrap();
            st.create_brain(&alpha, "a2").await.unwrap();
            b149_append(&st, "team/alpha", 8102, vec![]).await
        };
        let st = open_state(home.path());
        let page = st.inbox_page("sess-rec", 10).await.unwrap();
        let ids: Vec<String> = page.iter().map(|i| i.event_id.clone()).collect();
        assert_eq!(
            ids,
            vec![fresh_id],
            "the recreated brain's seq 1 is delivered, not skipped"
        );
    }

    // F3: a canonical-spelled subscription and a tag-only
    // subscription both reach the matcher through the real daemon
    // paths (inbox + EventSource subscribe).
    #[tokio::test]
    async fn b149t3_canonical_and_tag_subscriptions_reach_matcher() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        st.create_brain(&BrainName::parse("team/alpha").unwrap(), "a")
            .await
            .unwrap();
        let tagged = b149_append(&st, "team/alpha", 8201, vec!["737_sim/overhead".into()]).await;

        // Canonical exact spelling of a local brain.
        b149_subscribe(&st, "sess-canon", &["tester/testhost/team/alpha"]);
        let page = st.inbox_page("sess-canon", 10).await.unwrap();
        let ids: Vec<String> = page.iter().map(|i| i.event_id.clone()).collect();
        assert_eq!(ids, vec![tagged.clone()], "canonical inbox subscription");

        // Tag-only subscription: no brain is named 737_sim*.
        let mut rx = <crate::state::AppState as EventSource>::subscribe(
            &st,
            "sess-tag",
            &["737_sim/".into()],
            None,
        )
        .await
        .unwrap();
        let mut frames = Vec::new();
        while let Some(f) = rx.recv().await {
            frames.push(f.unwrap().event_id.clone());
        }
        assert_eq!(frames, vec![tagged], "tag-only stream subscription");
    }

    // F4 (daemon half): a committed ack retries after unsubscribe +
    // restart (source not open, not subscribed); a NEW id still
    // refuses without delivery.
    #[tokio::test]
    async fn b149t3_committed_retry_after_unsubscribe_and_restart() {
        let home = tempfile::tempdir().unwrap();
        let (a1, a2, acked) = {
            let st = open_state(home.path());
            st.create_brain(&BrainName::parse("team/alpha").unwrap(), "a")
                .await
                .unwrap();
            b149_subscribe(&st, "sess-retry", &["team/"]);
            let a1 = b149_append(&st, "team/alpha", 8301, vec![]).await;
            let a2 = b149_append(&st, "team/alpha", 8302, vec![]).await;
            let page = st.inbox_page("sess-retry", 1).await.unwrap();
            assert_eq!(page.len(), 1, "page of one hands off only A1");
            let acked = b149_ack(&st, "sess-retry", std::slice::from_ref(&a1))
                .await
                .unwrap();
            b149_subscribe(&st, "sess-retry", &[]);
            (a1, a2, acked)
        };
        let st = open_state(home.path());
        let again = b149_ack(&st, "sess-retry", std::slice::from_ref(&a1))
            .await
            .unwrap();
        assert_eq!(again, acked, "committed retry is idempotent");
        assert!(
            b149_ack(&st, "sess-retry", std::slice::from_ref(&a2))
                .await
                .is_err(),
            "a never-delivered new id still refuses"
        );
    }

    // ── b149 turn-4 (item 25): in-flight ack vs retirement,
    // unrelated archives, failed unlink, nested-name retirement ──

    async fn b149_archive_all(st: &std::sync::Arc<crate::state::AppState>, brain: &str) {
        let b = st.brain(&BrainName::parse(brain).unwrap()).await.unwrap();
        let caps = brain_store::bus::BusCaps {
            live_max_events: 0,
            ..Default::default()
        };
        let moved = b
            .partition
            .bus()
            .archive_sweep(chrono::Utc::now(), &caps)
            .unwrap();
        assert_eq!(moved, 1, "the one {brain} event archived");
    }

    fn b149_positions(st: &std::sync::Arc<crate::state::AppState>, s: &str) -> brain_store::Cursor {
        brain_store::Cursor::decode_opt(st.session_snapshot(s).cursor_blob.as_deref()).unwrap()
    }

    // F1, re-expressed on b149 turn-5 F2: settlement and the
    // checkpoint publish are serialized with retirement by the
    // open map's read guard, so a delete issued while a first
    // ack is in flight cannot land between them — the ack
    // completes against the still-live source, the delete
    // follows, and the position it published is bound to the
    // dead incarnation, spending as zero on the recreated log.
    #[tokio::test]
    async fn b149t4_inflight_first_ack_cannot_restore_retired_source() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        let alpha = BrainName::parse("team/alpha").unwrap();
        st.create_brain(&alpha, "a").await.unwrap();
        b149_subscribe(&st, "sess-inflight", &["team/"]);
        let a1 = b149_append(&st, "team/alpha", 8401, vec![]).await;
        let page = st.inbox_page("sess-inflight", 10).await.unwrap();
        assert_eq!(page.len(), 1);

        let (paused_rx, resume_tx) = install_after_settle_pause("sess-inflight");
        let st2 = st.clone();
        let ack_task = tokio::spawn(async move {
            b149_ack(&st2, "sess-inflight", std::slice::from_ref(&a1)).await
        });
        paused_rx.await.expect("ack paused after settlement");
        // Retirement is issued while the ack is in flight; it may
        // not complete between settlement and publish.
        let st3 = st.clone();
        let alpha2 = alpha.clone();
        let mut delete_task = tokio::spawn(async move { st3.delete_brain(&alpha2).await });
        let _ = tokio::time::timeout(std::time::Duration::from_millis(200), &mut delete_task).await;
        let _ = resume_tx.send(());
        let acked = ack_task.await.unwrap();
        assert!(
            acked.is_ok(),
            "the in-flight ack is serialized ahead of retirement, got {acked:?}"
        );
        delete_task.await.unwrap().unwrap();
        st.create_brain(&alpha, "a2").await.unwrap();
        let fresh = b149_append(&st, "team/alpha", 8402, vec![]).await;
        let page = st.inbox_page("sess-inflight", 10).await.unwrap();
        let ids: Vec<String> = page.iter().map(|i| i.event_id.clone()).collect();
        assert_eq!(ids, vec![fresh], "the recreated brain's seq 1 delivers");
    }

    // F2: an archived event in an unrelated source (untagged,
    // unaddressed) must not resync-block delivery of a live
    // matching event under an exact subscription.
    #[tokio::test]
    async fn b149t4_unrelated_archived_source_does_not_block_matching_delivery() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        st.create_brain(&BrainName::parse("team/alpha").unwrap(), "a")
            .await
            .unwrap();
        st.create_brain(&BrainName::parse("team/beta").unwrap(), "b")
            .await
            .unwrap();
        b149_subscribe(&st, "sess-exact", &["team/alpha"]);
        let a1 = b149_append(&st, "team/alpha", 8501, vec![]).await;
        b149_append(&st, "team/beta", 8502, vec![]).await;
        b149_archive_all(&st, "team/beta").await;

        let page = st.inbox_page("sess-exact", 10).await.unwrap();
        let ids: Vec<String> = page.iter().map(|i| i.event_id.clone()).collect();
        assert_eq!(ids, vec![a1.clone()], "alpha's live event delivers");
        b149_ack(&st, "sess-exact", std::slice::from_ref(&a1))
            .await
            .unwrap();
        assert!(
            st.inbox_page("sess-exact", 10).await.unwrap().is_empty(),
            "no resync loop after the ack either"
        );
    }

    // F2 (preservation half): an archived event that WOULD have
    // matched (tagged with the subscribed name) is a real skip —
    // the resync refusal stays.
    #[tokio::test]
    async fn b149t4_matching_archived_event_still_resyncs() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        st.create_brain(&BrainName::parse("team/alpha").unwrap(), "a")
            .await
            .unwrap();
        st.create_brain(&BrainName::parse("team/gamma").unwrap(), "g")
            .await
            .unwrap();
        b149_subscribe(&st, "sess-tagged", &["team/alpha"]);
        b149_append(&st, "team/gamma", 8601, vec!["team/alpha".into()]).await;
        b149_archive_all(&st, "team/gamma").await;

        let err = st.inbox_page("sess-tagged", 10).await.unwrap_err();
        assert!(
            matches!(err, BusError::ResyncRequired { .. }),
            "a matching archived event must resync, got {err:?}"
        );
    }

    // F3 (bus half): force the authoritative unlink to fail on
    // the checkpointed source itself. The delete must surface
    // the error AND leave the durable checkpoint byte-identical:
    // after a restart the acked event does not redeliver and the
    // surviving log's next event delivers normally.
    #[tokio::test]
    async fn b149t4_failed_unlink_keeps_checkpoint_for_surviving_log() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let alpha = BrainName::parse("team/alpha").unwrap();
        let dir = home.path().join("brains/team/alpha");
        let blob_before = {
            let st = open_state(home.path());
            st.create_brain(&alpha, "a").await.unwrap();
            b149_subscribe(&st, "sess-unlink", &["team/"]);
            let a1 = b149_append(&st, "team/alpha", 8701, vec![]).await;
            let page = st.inbox_page("sess-unlink", 10).await.unwrap();
            assert_eq!(page.len(), 1);
            b149_ack(&st, "sess-unlink", std::slice::from_ref(&a1))
                .await
                .unwrap();
            let blob = st
                .registry
                .restore("sess-unlink")
                .unwrap()
                .unwrap()
                .state
                .unwrap()
                .cursor_blob
                .clone()
                .unwrap();
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
            let deleted = st.delete_brain(&alpha).await;
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
            assert!(deleted.is_err(), "the forced unlink failure surfaces");
            blob
        };
        let st = open_state(home.path());
        let blob_after = st
            .registry
            .restore("sess-unlink")
            .unwrap()
            .unwrap()
            .state
            .unwrap()
            .cursor_blob
            .clone()
            .unwrap();
        assert_eq!(
            blob_after, blob_before,
            "a failed deletion leaves the checkpoint byte-identical"
        );
        let a2 = b149_append(&st, "team/alpha", 8702, vec![]).await;
        let page = st.inbox_page("sess-unlink", 10).await.unwrap();
        let ids: Vec<String> = page.iter().map(|i| i.event_id.clone()).collect();
        assert_eq!(
            ids,
            vec![a2],
            "the acked event stays acked and the surviving log continues"
        );
        // Restart after a SUCCESSFUL removal: position gone, the
        // recreated brain's first event delivers.
        st.delete_brain(&alpha).await.unwrap();
        drop(st);
        let st = open_state(home.path());
        st.create_brain(&alpha, "a2").await.unwrap();
        let fresh = b149_append(&st, "team/alpha", 8703, vec![]).await;
        let page = st.inbox_page("sess-unlink", 10).await.unwrap();
        let ids: Vec<String> = page.iter().map(|i| i.event_id.clone()).collect();
        assert_eq!(
            ids,
            vec![fresh],
            "successful retirement still resets replay"
        );
    }

    // F4, re-expressed on the 675e incarnation design: a cold
    // three-segment LOCAL source with its catalog row missing
    // deletes cleanly (identity resolves from its own manifest,
    // never by slash count — see delete_brain), and its
    // canonical position (tester/testhost/plan/run/research)
    // does not transfer to the recreated log: it stays on paper
    // bound to the dead incarnation and spends as zero, while
    // an imported source's position alongside it survives and
    // keeps being honored.
    #[tokio::test]
    async fn b149t4_cold_nested_local_delete_retires_canonical_position() {
        let home = tempfile::tempdir().unwrap();
        // An imported partition living at its origin-qualified
        // path, created before the daemon opens (copy-in shape).
        let brains_dir = brain_store::BraindHome::new(home.path()).brains_dir();
        std::fs::create_dir_all(&brains_dir).unwrap();
        brain_store::Partition::create_in(
            &brains_dir,
            &brain_store::Manifest {
                brain: BrainName::parse("remote/remotehost/skills").unwrap(),
                description: String::new(),
                origin: brain_core::name::HostOrigin::new("remote", "remotehost").unwrap(),
                model: "braind/hash-embed".into(),
                model_revision: "v1".into(),
                model_dim: 64,
                pinned: false,
                default_window_days: None,
                created_at: chrono::Utc::now(),
            },
        )
        .unwrap();
        let nested = BrainName::parse("plan/run/research").unwrap();
        {
            let st = open_state(home.path());
            st.create_brain(&nested, "n").await.unwrap();
            b149_subscribe(&st, "sess-nested", &["plan/", "remote/remotehost/skills"]);
            let n1 = b149_append(&st, "plan/run/research", 8801, vec![]).await;
            let i1 = b149_append(&st, "remote/remotehost/skills", 8802, vec![]).await;
            let page = st.inbox_page("sess-nested", 10).await.unwrap();
            assert_eq!(page.len(), 2, "both sources deliver");
            b149_ack(&st, "sess-nested", &[n1, i1]).await.unwrap();
            let cur = b149_positions(&st, "sess-nested");
            assert_eq!(
                cur.position(&BrainName::parse("tester/testhost/plan/run/research").unwrap()),
                1
            );
            assert_eq!(
                cur.position(&BrainName::parse("remote/remotehost/skills").unwrap()),
                1
            );
        }
        // Cold restart; then the catalog row goes missing.
        let st = open_state(home.path());
        let conn = rusqlite::Connection::open(home.path().join("catalog.sqlite")).unwrap();
        conn.execute("DELETE FROM brains WHERE name = 'plan/run/research'", [])
            .unwrap();
        drop(conn);
        st.delete_brain(&nested).await.unwrap();
        let cur = b149_positions(&st, "sess-nested");
        assert_eq!(
            cur.position(&BrainName::parse("remote/remotehost/skills").unwrap()),
            1,
            "the imported source's position survives"
        );
        st.create_brain(&nested, "n2").await.unwrap();
        // The retired canonical position must not spend against
        // the recreated log: whatever it records is bound to the
        // dead incarnation, never to the new one.
        let recreated = st.brain(&nested).await.unwrap();
        let new_inc = recreated.partition.bus().source_incarnation().unwrap();
        let canonical_nested = BrainName::parse("tester/testhost/plan/run/research").unwrap();
        assert_ne!(
            cur.incarnation(&canonical_nested),
            Some(new_inc.as_str()),
            "the old position is never bound to the recreated incarnation"
        );
        let fresh = b149_append(&st, "plan/run/research", 8803, vec![]).await;
        let page = st.inbox_page("sess-nested", 10).await.unwrap();
        let ids: Vec<String> = page.iter().map(|i| i.event_id.clone()).collect();
        assert_eq!(
            ids,
            vec![fresh],
            "recreated nested brain delivers its seq 1; imported stays acked"
        );
    }

    // ── b149 turn-5 + 675e turn-4 (items 25/20): legacy cursor,
    // refused-ack atomicity, in-flight delivery, unmatched
    // conflicts ─────────────────────────────────────────────────

    // F1 (675e turn-4): a retained v1 checkpoint is installed by
    // acking under the current code and then downgrading the
    // stored blob to its v1 spelling (position only, no
    // incarnation) — the pre-upgrade shape. After the source is
    // deleted and recreated, the new log's seq 1 must deliver.
    #[tokio::test]
    async fn b149t5_retained_v1_checkpoint_survives_recreate() {
        let home = tempfile::tempdir().unwrap();
        let alpha = BrainName::parse("team/alpha").unwrap();
        let canon = BrainName::parse("tester/testhost/team/alpha").unwrap();
        let fresh = {
            let st = open_state(home.path());
            st.create_brain(&alpha, "a").await.unwrap();
            b149_subscribe(&st, "sess-v1", &["team/"]);
            let a1 = b149_append(&st, "team/alpha", 8901, vec![]).await;
            b149_append(&st, "team/alpha", 8902, vec![]).await;
            let page = st.inbox_page("sess-v1", 10).await.unwrap();
            assert_eq!(page.len(), 2);
            let ids: Vec<String> = page.iter().map(|i| i.event_id.clone()).collect();
            b149_ack(&st, "sess-v1", &ids).await.unwrap();
            let _ = a1;
            // Downgrade the stored blob to the v1 spelling a
            // pre-upgrade daemon would have written: same
            // position, no incarnation binding. No further ack
            // may bind it before the recreate below.
            let v1 = brain_store::Cursor::from_positions(std::collections::BTreeMap::from([(
                canon.clone(),
                2,
            )]))
            .unwrap()
            .encode();
            st.update_session("sess-v1", |s| s.cursor_blob = Some(v1))
                .unwrap();
            st.delete_brain(&alpha).await.unwrap();
            st.create_brain(&alpha, "a2").await.unwrap();
            let fresh = b149_append(&st, "team/alpha", 8903, vec![]).await;
            fresh
        };
        // Restart so only the durable v1 checkpoint carries over.
        let st = open_state(home.path());
        let page = st.inbox_page("sess-v1", 10).await.unwrap();
        let ids: Vec<String> = page.iter().map(|i| i.event_id.clone()).collect();
        assert_eq!(
            ids,
            vec![fresh],
            "the recreated log's seq 1 delivers to the retained v1 session"
        );
        b149_ack(&st, "sess-v1", std::slice::from_ref(&ids[0]))
            .await
            .unwrap();
        let cur = b149_positions(&st, "sess-v1");
        assert_eq!(cur.position(&canon), 1, "the ack binds to the new log");
        assert!(st.inbox_page("sess-v1", 10).await.unwrap().is_empty());
    }

    // F2: a first multi-source ack (A1 + B1) racing B's
    // retirement must be atomic — never a refused ack that left
    // A's durable `presented` receipt behind with the checkpoint
    // at zero. Settlement is serialized with retirement, so
    // either the whole ack lands (receipts AND checkpoint) or
    // nothing does.
    #[tokio::test]
    async fn b149t5_multi_source_ack_vs_retirement_is_atomic() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        let beta = BrainName::parse("team/beta").unwrap();
        st.create_brain(&BrainName::parse("team/alpha").unwrap(), "a")
            .await
            .unwrap();
        st.create_brain(&beta, "b").await.unwrap();
        b149_subscribe(&st, "sess-atomic", &["team/"]);
        let a1 = b149_append(&st, "team/alpha", 9001, vec![]).await;
        let b1 = b149_append(&st, "team/beta", 9002, vec![]).await;
        let page = st.inbox_page("sess-atomic", 10).await.unwrap();
        assert_eq!(page.len(), 2);

        let (paused_rx, resume_tx) = install_after_settle_pause("sess-atomic");
        let st2 = st.clone();
        let batch = vec![a1.clone(), b1.clone()];
        let ack_task = tokio::spawn(async move { b149_ack(&st2, "sess-atomic", &batch).await });
        paused_rx.await.expect("ack paused after settlement");
        let st3 = st.clone();
        let beta2 = beta.clone();
        let mut delete_task = tokio::spawn(async move { st3.delete_brain(&beta2).await });
        let _ = tokio::time::timeout(std::time::Duration::from_millis(200), &mut delete_task).await;
        let _ = resume_tx.send(());
        let acked = ack_task.await.unwrap();
        delete_task.await.unwrap().unwrap();
        // Whatever the caller saw, the durable facts must agree:
        // A's presented receipt exists iff the checkpoint moved.
        let alpha_brain = st
            .brain(&BrainName::parse("team/alpha").unwrap())
            .await
            .unwrap();
        let a_receipts = alpha_brain
            .partition
            .bus()
            .acks(&a1, "session:sess-atomic")
            .unwrap();
        let cur = b149_positions(&st, "sess-atomic");
        let a_pos = cur.position(&BrainName::parse("tester/testhost/team/alpha").unwrap());
        assert_eq!(
            acked.is_ok(),
            !a_receipts.is_empty() && a_pos == 1,
            "ack outcome, A's receipts, and the checkpoint agree \
             (acked={acked:?} receipts={a_receipts:?} a_pos={a_pos})"
        );
        assert!(
            acked.is_ok(),
            "serialized settlement lands the ack ahead of retirement"
        );
        // B recreated: its seq 1 delivers fresh; A stays acked.
        st.create_brain(&beta, "b2").await.unwrap();
        let fresh_b = b149_append(&st, "team/beta", 9003, vec![]).await;
        let page = st.inbox_page("sess-atomic", 10).await.unwrap();
        let ids: Vec<String> = page.iter().map(|i| i.event_id.clone()).collect();
        assert_eq!(ids, vec![fresh_b], "recreated B delivers; A stays acked");
    }

    // F3: an inbox handoff racing its source's retirement may
    // not restore the dead incarnation's sent evidence after
    // the retirement sweep cleared it. Old A1=X; recreated
    // A1=Y, A2=X must deliver cleanly, not conflict on X's
    // restored slot.
    #[tokio::test]
    async fn b149t5_inflight_inbox_handoff_cannot_restore_dead_evidence() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        let alpha = BrainName::parse("team/alpha").unwrap();
        st.create_brain(&alpha, "a").await.unwrap();
        b149_subscribe(&st, "sess-handoff", &["team/"]);
        let x = b149_id(9101);
        let a1x = b149_append(&st, "team/alpha", 9101, vec![]).await;
        assert_eq!(a1x, x);

        let (paused_rx, resume_tx) = install_before_register_pause("sess-handoff");
        let st2 = st.clone();
        let page_task = tokio::spawn(async move { st2.inbox_page("sess-handoff", 10).await });
        paused_rx.await.expect("inbox paused before registration");
        let st3 = st.clone();
        let alpha2 = alpha.clone();
        let mut delete_task = tokio::spawn(async move { st3.delete_brain(&alpha2).await });
        let _ = tokio::time::timeout(std::time::Duration::from_millis(200), &mut delete_task).await;
        let _ = resume_tx.send(());
        let _first = page_task.await.unwrap();
        delete_task.await.unwrap().unwrap();

        st.create_brain(&alpha, "a2").await.unwrap();
        let y = b149_append(&st, "team/alpha", 9102, vec![]).await;
        let x2 = b149_append(&st, "team/alpha", 9101, vec![]).await;
        assert_eq!(x2, x, "X recurs at the new log's seq 2");
        let page = st.inbox_page("sess-handoff", 10).await.unwrap();
        let ids: Vec<String> = page.iter().map(|i| i.event_id.clone()).collect();
        assert_eq!(
            ids,
            vec![y, x],
            "the recreated log delivers cleanly; no restored dead evidence"
        );
        b149_ack(&st, "sess-handoff", &ids).await.unwrap();
        assert!(st.inbox_page("sess-handoff", 10).await.unwrap().is_empty());
    }

    // F4: two UNMATCHED live sources carrying one event_id at
    // conflicting slots may not block an exact subscription's
    // delivery — eligibility filters before the merge. A
    // matched copy still conflicts only with eligible rows.
    #[tokio::test]
    async fn b149t5_unmatched_conflicting_ids_do_not_block_subscription() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        st.create_brain(&BrainName::parse("team/alpha").unwrap(), "a")
            .await
            .unwrap();
        st.create_brain(&BrainName::parse("ops/beta").unwrap(), "b")
            .await
            .unwrap();
        st.create_brain(&BrainName::parse("ops/gamma").unwrap(), "g")
            .await
            .unwrap();
        let y = b149_append(&st, "team/alpha", 9201, vec![]).await;
        let bx = b149_append(&st, "ops/beta", 9202, vec![]).await;
        let gx = b149_append(&st, "ops/gamma", 9202, vec![]).await;
        assert_eq!(bx, gx, "one id in two unmatched sources");

        b149_subscribe(&st, "sess-exact5", &["team/alpha"]);
        let page = st.inbox_page("sess-exact5", 10).await.unwrap();
        let ids: Vec<String> = page.iter().map(|i| i.event_id.clone()).collect();
        assert_eq!(ids, vec![y], "exact A subscription reaches its event");

        // The same X tagged into eligibility in ONE source (beta
        // via a matching tag on a second event is a different id;
        // here subscribe to beta only): it delivers once, and
        // gamma's unmatched copy cannot block it.
        b149_subscribe(&st, "sess-beta5", &["ops/beta"]);
        let page = st.inbox_page("sess-beta5", 10).await.unwrap();
        let ids: Vec<String> = page.iter().map(|i| i.event_id.clone()).collect();
        assert_eq!(ids, vec![bx], "the matched copy delivers alone");

        // Both copies eligible: the conflict still refuses whole.
        b149_subscribe(&st, "sess-ops5", &["ops/"]);
        let err = st.inbox_page("sess-ops5", 10).await.unwrap_err();
        assert!(
            matches!(err, BusError::Internal(ref m) if m.contains("conflicting")),
            "two eligible copies still conflict, got {err:?}"
        );
    }

    // ── b149 turn-6 + 675e turn-5 (items 25/20): surviving v1,
    // retired evidence paths, registration race, committed
    // retry vs an unmatched copy ────────────────────────────────

    fn b149t6_downgrade_v1(
        st: &std::sync::Arc<crate::state::AppState>,
        sess: &str,
        canon: &BrainName,
        pos: i64,
    ) {
        let v1 = brain_store::Cursor::from_positions(std::collections::BTreeMap::from([(
            canon.clone(),
            pos,
        )]))
        .unwrap()
        .encode();
        st.update_session(sess, |s| s.cursor_blob = Some(v1))
            .unwrap();
    }

    // 675e turn-5: a retained v1 checkpoint at 2 on a SURVIVING
    // source, subscription narrowed to a tag only seq 3 carries.
    // After restart seq 3 alone delivers — and must ack on top
    // of the proven position, not gap from a reset zero.
    #[tokio::test]
    async fn b149t6_legacy_v1_narrowed_subscription_acks_next() {
        let home = tempfile::tempdir().unwrap();
        let canon = BrainName::parse("tester/testhost/team/alpha").unwrap();
        let e3 = {
            let st = open_state(home.path());
            st.create_brain(&BrainName::parse("team/alpha").unwrap(), "a")
                .await
                .unwrap();
            b149_subscribe(&st, "sess-v1narrow", &["team/"]);
            b149_append(&st, "team/alpha", 9301, vec![]).await;
            b149_append(&st, "team/alpha", 9302, vec![]).await;
            let e3 = b149_append(&st, "team/alpha", 9303, vec!["wanted/topic".into()]).await;
            let page = st.inbox_page("sess-v1narrow", 2).await.unwrap();
            assert_eq!(page.len(), 2);
            let ids: Vec<String> = page.iter().map(|i| i.event_id.clone()).collect();
            b149_ack(&st, "sess-v1narrow", &ids).await.unwrap();
            b149_subscribe(&st, "sess-v1narrow", &["wanted/"]);
            b149t6_downgrade_v1(&st, "sess-v1narrow", &canon, 2);
            e3
        };
        let st = open_state(home.path());
        let page = st.inbox_page("sess-v1narrow", 10).await.unwrap();
        let ids: Vec<String> = page.iter().map(|i| i.event_id.clone()).collect();
        assert_eq!(ids, vec![e3], "only seq 3 delivers under the tag rule");
        b149_ack(&st, "sess-v1narrow", &ids).await.unwrap();
        assert_eq!(
            b149_positions(&st, "sess-v1narrow").position(&canon),
            3,
            "seq 3 settles on the proven v1 position"
        );
        assert!(st.inbox_page("sess-v1narrow", 10).await.unwrap().is_empty());
    }

    // b149 turn-6 F1: a v1 checkpoint at 2 whose acked prefix
    // archived on the surviving source must replay seq 3, not
    // loop on ResyncRequired from a reset zero.
    #[tokio::test]
    async fn b149t6_legacy_v1_archived_prefix_replays_without_resync() {
        let home = tempfile::tempdir().unwrap();
        let alpha = BrainName::parse("team/alpha").unwrap();
        let canon = BrainName::parse("tester/testhost/team/alpha").unwrap();
        let e3 = {
            let st = open_state(home.path());
            st.create_brain(&alpha, "a").await.unwrap();
            b149_subscribe(&st, "sess-v1arch", &["team/"]);
            b149_append(&st, "team/alpha", 9401, vec![]).await;
            b149_append(&st, "team/alpha", 9402, vec![]).await;
            let page = st.inbox_page("sess-v1arch", 10).await.unwrap();
            let ids: Vec<String> = page.iter().map(|i| i.event_id.clone()).collect();
            b149_ack(&st, "sess-v1arch", &ids).await.unwrap();
            let b = st.brain(&alpha).await.unwrap();
            let caps = brain_store::bus::BusCaps {
                live_max_events: 0,
                ..Default::default()
            };
            let moved = b
                .partition
                .bus()
                .archive_sweep(chrono::Utc::now(), &caps)
                .unwrap();
            assert_eq!(moved, 2, "the acked prefix archived");
            let e3 = b149_append(&st, "team/alpha", 9403, vec![]).await;
            b149t6_downgrade_v1(&st, "sess-v1arch", &canon, 2);
            e3
        };
        let st = open_state(home.path());
        let page = st.inbox_page("sess-v1arch", 10).await.unwrap();
        let ids: Vec<String> = page.iter().map(|i| i.event_id.clone()).collect();
        assert_eq!(ids, vec![e3], "seq 3 replays; no resync loop");
        b149_ack(&st, "sess-v1arch", &ids).await.unwrap();
        assert_eq!(b149_positions(&st, "sess-v1arch").position(&canon), 3);
    }

    // F5: X sits unaddressed at seq 1 in attached-but-unsubscribed
    // A and in subscribed B. Only B's copy delivers and acks.
    // After restart the committed retry must resolve B's copy
    // from the checkpoint, not refuse on A's copy scanned first.
    #[tokio::test]
    async fn b149t6_unmatched_copy_cannot_block_committed_retry() {
        let home = tempfile::tempdir().unwrap();
        let (x, acked) = {
            let st = open_state(home.path());
            st.create_brain(&BrainName::parse("team/alpha").unwrap(), "a")
                .await
                .unwrap();
            st.create_brain(&BrainName::parse("team/beta").unwrap(), "b")
                .await
                .unwrap();
            st.update_session("sess-retry6", |s| {
                s.attachments = vec![crate::state::Attachment {
                    spec: NameSpec::Exact(BrainName::parse("team/alpha").unwrap()),
                    window: None,
                }];
            })
            .unwrap();
            b149_subscribe(&st, "sess-retry6", &["team/beta"]);
            let ax = b149_append(&st, "team/alpha", 9501, vec![]).await;
            let bx = b149_append(&st, "team/beta", 9501, vec![]).await;
            assert_eq!(ax, bx, "one id, two sources");
            let page = st.inbox_page("sess-retry6", 10).await.unwrap();
            let ids: Vec<String> = page.iter().map(|i| i.event_id.clone()).collect();
            assert_eq!(ids, vec![bx.clone()], "only the subscribed copy delivers");
            let acked = b149_ack(&st, "sess-retry6", &ids).await.unwrap();
            (bx, acked)
        };
        let st = open_state(home.path());
        let again = b149_ack(&st, "sess-retry6", std::slice::from_ref(&x))
            .await
            .unwrap();
        assert_eq!(again, acked, "the committed retry is idempotent");
    }

    // F2 (mark_sent): retirement + recreate between the delivered
    // snapshot and the source lookup must not pair the old event
    // with the replacement handle. Old A1=X; recreated A1=Y,
    // A2=X then delivers cleanly.
    #[tokio::test]
    async fn b149t6_mark_sent_cannot_restore_retired_evidence() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        let alpha = BrainName::parse("team/alpha").unwrap();
        st.create_brain(&alpha, "a").await.unwrap();
        b149_subscribe(&st, "sess-sent6", &["team/"]);
        let x = b149_append(&st, "team/alpha", 9601, vec![]).await;
        let mut rx = <crate::state::AppState as EventSource>::subscribe(
            &st,
            "sess-sent6",
            &["team/".into()],
            None,
        )
        .await
        .unwrap();
        assert_eq!(rx.recv().await.unwrap().unwrap().event_id, x);

        let (paused_rx, resume_tx) = install_after_snapshot_pause("sess-sent6");
        let st2 = st.clone();
        let x2 = x.clone();
        let mark_task = tokio::spawn(async move {
            <crate::state::AppState as EventSource>::mark_sent(&st2, "sess-sent6", &[x2]).await
        });
        paused_rx.await.expect("resolution paused after snapshot");
        st.delete_brain(&alpha).await.unwrap();
        st.create_brain(&alpha, "a2").await.unwrap();
        let y = b149_append(&st, "team/alpha", 9602, vec![]).await;
        let x_new = b149_append(&st, "team/alpha", 9601, vec![]).await;
        assert_eq!(x_new, x, "X recurs at the new log's seq 2");
        let _ = resume_tx.send(());
        let marked = mark_task.await.unwrap();
        assert!(
            marked.is_err(),
            "marking a retired incarnation's event refuses, got {marked:?}"
        );
        let page = st.inbox_page("sess-sent6", 10).await.unwrap();
        let ids: Vec<String> = page.iter().map(|i| i.event_id.clone()).collect();
        assert_eq!(ids, vec![y, x], "the recreated log delivers cleanly");
        b149_ack(&st, "sess-sent6", &ids).await.unwrap();
    }

    // F2 (read-ack): a read racing its source's retirement may
    // not register the dead incarnation's event after the sweep.
    #[tokio::test]
    async fn b149t6_read_ack_cannot_restore_retired_evidence() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        let alpha = BrainName::parse("team/alpha").unwrap();
        st.create_brain(&alpha, "a").await.unwrap();
        b149_subscribe(&st, "sess-read6", &["team/"]);
        let x = b149_append(&st, "team/alpha", 9701, vec![]).await;

        let (paused_rx, resume_tx) = install_before_register_pause("sess-read6");
        let st2 = st.clone();
        let x2 = x.clone();
        let read_task =
            tokio::spawn(
                async move { st2.read_ack("sess-read6", std::slice::from_ref(&x2)).await },
            );
        paused_rx.await.expect("read paused before registration");
        let st3 = st.clone();
        let alpha2 = alpha.clone();
        let mut delete_task = tokio::spawn(async move { st3.delete_brain(&alpha2).await });
        let early =
            tokio::time::timeout(std::time::Duration::from_millis(200), &mut delete_task).await;
        let _ = resume_tx.send(());
        let _read = read_task.await.unwrap();
        match early {
            Ok(done) => done.unwrap().unwrap(),
            Err(_) => delete_task.await.unwrap().unwrap(),
        }

        st.create_brain(&alpha, "a2").await.unwrap();
        let y = b149_append(&st, "team/alpha", 9702, vec![]).await;
        let x_new = b149_append(&st, "team/alpha", 9701, vec![]).await;
        assert_eq!(x_new, x, "X recurs at the new log's seq 2");
        let page = st.inbox_page("sess-read6", 10).await.unwrap();
        let ids: Vec<String> = page.iter().map(|i| i.event_id.clone()).collect();
        assert_eq!(ids, vec![y, x], "no restored dead delivered identity");
        b149_ack(&st, "sess-read6", &ids).await.unwrap();
    }

    // F3: first registration landing between receipt settlement
    // and checkpoint publication must not strand a presented
    // receipt behind a refused ack — result, receipt, and
    // cursor agree.
    #[tokio::test]
    async fn b149t6_first_registration_cannot_strand_presented_receipt() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        let alpha = BrainName::parse("team/alpha").unwrap();
        st.create_brain(&alpha, "a").await.unwrap();
        b149_subscribe(&st, "sess-reg6", &["team/"]);
        let a1 = b149_append(&st, "team/alpha", 9801, vec![]).await;
        let page = st.inbox_page("sess-reg6", 10).await.unwrap();
        assert_eq!(page.len(), 1);

        let (paused_rx, resume_tx) = install_after_settle_pause("sess-reg6");
        let st2 = st.clone();
        let batch = vec![a1.clone()];
        let ack_task = tokio::spawn(async move { b149_ack(&st2, "sess-reg6", &batch).await });
        paused_rx.await.expect("ack paused after settlement");
        let st3 = st.clone();
        let mut reg_task = tokio::spawn(async move {
            st3.update_session_validated_with_registration(
                "sess-reg6",
                &[],
                Some(&brain_store::RegisterAgent {
                    session_id: "sess-reg6".into(),
                    ..Default::default()
                }),
                |_| Ok(()),
            )
            .await
        });
        let early =
            tokio::time::timeout(std::time::Duration::from_millis(200), &mut reg_task).await;
        let _ = resume_tx.send(());
        let acked = ack_task.await.unwrap();
        let _registered = match early {
            Ok(done) => done.unwrap().unwrap(),
            Err(_) => reg_task.await.unwrap().unwrap(),
        };

        let alpha_brain = st.brain(&alpha).await.unwrap();
        let receipts = alpha_brain
            .partition
            .bus()
            .acks(&a1, "session:sess-reg6")
            .unwrap();
        let pos = b149_positions(&st, "sess-reg6")
            .position(&BrainName::parse("tester/testhost/team/alpha").unwrap());
        assert_eq!(
            acked.is_ok(),
            !receipts.is_empty() && pos == 1,
            "ack outcome, receipt, and checkpoint agree \
             (acked={acked:?} receipts={receipts:?} pos={pos})"
        );
        assert!(acked.is_ok(), "the serialized ack lands whole");
    }

    // ── b149 turn-7 (item 25): resume incarnation binding,
    // stale-ack receipts, committed retry vs a recreated source ──

    // F1: S holds A=2 bound to the RETIRED log; T's daemon-issued
    // cursor sits at A=2 in the REPLACEMENT log. Raw seqs are
    // equal, but against the live incarnation S's effective
    // position is 0 — resuming S from T's cursor must resync,
    // never skip the replacement log's first two events.
    #[tokio::test]
    async fn b149t7_resume_cursor_binds_to_live_incarnation() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        let alpha = BrainName::parse("team/alpha").unwrap();
        st.create_brain(&alpha, "a").await.unwrap();
        b149_subscribe(&st, "sess-s7", &["team/"]);
        b149_append(&st, "team/alpha", 5101, vec![]).await;
        b149_append(&st, "team/alpha", 5102, vec![]).await;
        let page = st.inbox_page("sess-s7", 10).await.unwrap();
        let ids: Vec<String> = page.iter().map(|i| i.event_id.clone()).collect();
        b149_ack(&st, "sess-s7", &ids).await.unwrap();

        // Recreate the source; T earns its first two events.
        st.delete_brain(&alpha).await.unwrap();
        st.create_brain(&alpha, "a2").await.unwrap();
        b149_append(&st, "team/alpha", 5111, vec![]).await;
        b149_append(&st, "team/alpha", 5112, vec![]).await;
        let n3 = b149_append(&st, "team/alpha", 5113, vec![]).await;
        b149_subscribe(&st, "sess-t7", &["team/"]);
        let page = st.inbox_page("sess-t7", 2).await.unwrap();
        let tids: Vec<String> = page.iter().map(|i| i.event_id.clone()).collect();
        let t_cursor = b149_ack(&st, "sess-t7", &tids).await.unwrap();

        // S resumes with T's cursor: equal raw seq, different
        // incarnation — a loud resync, not a silent skip to seq 3.
        let resumed = <crate::state::AppState as EventSource>::subscribe(
            &st,
            "sess-s7",
            &["team/".into()],
            Some(&t_cursor),
        )
        .await;
        match resumed {
            Err(BusError::ResyncRequired { .. }) => {}
            Err(other) => panic!("expected ResyncRequired, got {other:?}"),
            Ok(mut rx) => {
                let mut frames = Vec::new();
                while let Some(f) = rx.recv().await {
                    frames.push(f.unwrap().event_id.clone());
                }
                panic!(
                    "resume from a foreign-incarnation cursor replayed {frames:?} \
                     (seq 3 alone would be [{n3}]) instead of resyncing"
                );
            }
        }
        // And S's own inbox still delivers the replacement log
        // from its first event.
        let page = st.inbox_page("sess-s7", 10).await.unwrap();
        assert_eq!(page.len(), 3, "S missed none of the replacement log");
    }

    // F3: S commits Y at A1 and X at B1; A is then recreated
    // with an unmatched X at its new A1. After restart the
    // committed retry of X must resolve B's presented slot —
    // A's recreated copy, under S's retired A=1 raw position,
    // may not shadow it.
    #[tokio::test]
    async fn b149t7_recreated_source_cannot_shadow_committed_copy() {
        let home = tempfile::tempdir().unwrap();
        let alpha = BrainName::parse("team/alpha").unwrap();
        let (x, acked) = {
            let st = open_state(home.path());
            st.create_brain(&alpha, "a").await.unwrap();
            st.create_brain(&BrainName::parse("team/beta").unwrap(), "b")
                .await
                .unwrap();
            b149_subscribe(&st, "sess-shadow7", &["team/"]);
            let y = b149_append(&st, "team/alpha", 5201, vec![]).await;
            let x = b149_append(&st, "team/beta", 5202, vec![]).await;
            let page = st.inbox_page("sess-shadow7", 10).await.unwrap();
            let ids: Vec<String> = page.iter().map(|i| i.event_id.clone()).collect();
            assert_eq!(ids.len(), 2);
            let acked = b149_ack(&st, "sess-shadow7", &[y, x.clone()])
                .await
                .unwrap();
            // Recreate A; the same X id lands at the new A1.
            st.delete_brain(&alpha).await.unwrap();
            st.create_brain(&alpha, "a2").await.unwrap();
            let ax = b149_append(&st, "team/alpha", 5202, vec![]).await;
            assert_eq!(ax, x, "X recurs at the recreated A seq 1");
            (x, acked)
        };
        let st = open_state(home.path());
        let again = b149_ack(&st, "sess-shadow7", std::slice::from_ref(&x))
            .await
            .unwrap();
        assert_eq!(again, acked, "the committed retry resolves B's slot");
    }

    // F2: a stale ack that loses the checkpoint comparison on
    // every CAS attempt must return failure with NO presented
    // receipt written — receipts land only after the comparison
    // wins under the settlement guard. Each attempt is paused
    // in resolution while a disjoint ack moves the checkpoint.
    #[tokio::test]
    async fn b149t7_stale_ack_exhausting_retries_writes_no_receipt() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        let alpha = BrainName::parse("team/alpha").unwrap();
        let beta = BrainName::parse("team/beta").unwrap();
        st.create_brain(&alpha, "a").await.unwrap();
        st.create_brain(&beta, "b").await.unwrap();
        b149_subscribe(&st, "sess-stale7", &["team/"]);
        let a1 = b149_append(&st, "team/alpha", 5301, vec![]).await;
        let a2 = b149_append(&st, "team/alpha", 5302, vec![]).await;
        let a3 = b149_append(&st, "team/alpha", 5303, vec![]).await;
        let x = b149_append(&st, "team/beta", 5311, vec![]).await;
        let page = st.inbox_page("sess-stale7", 10).await.unwrap();
        assert_eq!(page.len(), 4, "every event is delivered + sent");

        // Attempt 1 pauses in resolution; a disjoint ack lands.
        let (paused1, resume1) = install_after_snapshot_pause("sess-stale7");
        let st2 = st.clone();
        let x2 = x.clone();
        let loser = tokio::spawn(async move { b149_ack(&st2, "sess-stale7", &[x2]).await });
        paused1.await.expect("attempt 1 paused in resolution");
        b149_ack(&st, "sess-stale7", std::slice::from_ref(&a1))
            .await
            .unwrap();
        // Arm attempt 2 before releasing attempt 1.
        let (paused2, resume2) = install_after_snapshot_pause("sess-stale7");
        let _ = resume1.send(());
        paused2.await.expect("attempt 2 paused in resolution");
        b149_ack(&st, "sess-stale7", std::slice::from_ref(&a2))
            .await
            .unwrap();
        let (paused3, resume3) = install_after_snapshot_pause("sess-stale7");
        let _ = resume2.send(());
        paused3.await.expect("attempt 3 paused in resolution");
        b149_ack(&st, "sess-stale7", std::slice::from_ref(&a3))
            .await
            .unwrap();
        let _ = resume3.send(());
        let lost = loser.await.unwrap();
        assert!(
            matches!(lost, Err(BusError::Internal(ref m)) if m.starts_with("stale cursor")),
            "the thrice-staled ack returns the stale refusal, got {lost:?}"
        );

        // No speculative presentation: beta holds no receipt for
        // X, and the checkpoint's beta position never moved,
        // while alpha advanced through the disjoint acks.
        let beta_brain = st.brain(&beta).await.unwrap();
        let key = "session:sess-stale7";
        assert!(
            beta_brain.partition.bus().acks(&x, key).unwrap().is_empty(),
            "a refused ack writes no presented receipt"
        );
        let cur = b149_positions(&st, "sess-stale7");
        assert_eq!(
            cur.position(&BrainName::parse("tester/testhost/team/beta").unwrap()),
            0,
            "beta's checkpoint position never moved"
        );
        assert_eq!(
            cur.position(&BrainName::parse("tester/testhost/team/alpha").unwrap()),
            3,
            "the disjoint acks advanced alpha"
        );
        // The losing ack still succeeds cleanly when retried
        // without contention.
        b149_ack(&st, "sess-stale7", std::slice::from_ref(&x))
            .await
            .unwrap();
        assert_eq!(
            beta_brain.partition.bus().acks(&x, key).unwrap(),
            vec![brain_store::AckState::Presented]
        );
    }

    // ── b149 turn-8 (item 25): expiry-aware ack base, agent-end
    // serialization ─────────────────────────────────────────────

    // F1: an unregistered session commits A1, receives B1, then
    // EXPIRES (cache evicted, registry row retained) before
    // acking B1. Ack validation, the pre-write checkpoint
    // comparison, and publication must all seed from the same
    // retained checkpoint — the ack lands whole (B receipt +
    // A/B positions agree) instead of stranding B's receipt
    // behind a stale refusal on every retry.
    #[tokio::test]
    async fn b149t8_expired_session_acks_over_retained_checkpoint() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        let alpha = BrainName::parse("team/alpha").unwrap();
        let beta = BrainName::parse("team/beta").unwrap();
        st.create_brain(&alpha, "a").await.unwrap();
        st.create_brain(&beta, "b").await.unwrap();
        b149_subscribe(&st, "sess-exp8", &["team/"]);
        let a1 = b149_append(&st, "team/alpha", 5401, vec![]).await;
        let b1 = b149_append(&st, "team/beta", 5402, vec![]).await;
        let page = st.inbox_page("sess-exp8", 10).await.unwrap();
        assert_eq!(page.len(), 2, "both events delivered + sent");
        b149_ack(&st, "sess-exp8", std::slice::from_ref(&a1))
            .await
            .unwrap();

        // Expire the cached session: a touch 25h out evicts it
        // past the 24h TTL while the registry row (checkpoint
        // A=1, subscriptions) is retained and sent evidence
        // for B1 stays in the volatile bus session.
        let _ = st.session_at(
            "sess-exp8",
            chrono::Utc::now() + chrono::Duration::hours(25),
        );
        assert_eq!(
            st.restore_status("sess-exp8").unwrap(),
            crate::state::RestoreStatus::Expired
        );

        let acked = b149_ack(&st, "sess-exp8", std::slice::from_ref(&b1)).await;
        assert!(
            acked.is_ok(),
            "the expired session's ack lands over its retained checkpoint, got {acked:?}"
        );
        let beta_brain = st.brain(&beta).await.unwrap();
        assert_eq!(
            beta_brain
                .partition
                .bus()
                .acks(&b1, "session:sess-exp8")
                .unwrap(),
            vec![brain_store::AckState::Presented],
            "B1's receipt landed"
        );
        let cur = b149_positions(&st, "sess-exp8");
        assert_eq!(
            cur.position(&BrainName::parse("tester/testhost/team/alpha").unwrap()),
            1,
            "the retained alpha position rode through"
        );
        assert_eq!(
            cur.position(&BrainName::parse("tester/testhost/team/beta").unwrap()),
            1,
            "receipt and checkpoint agree for beta"
        );
    }

    // F2: ending a registered agent while its ack is paused
    // between receipt settlement and checkpoint publication
    // must not strand the receipt: the end serializes with
    // the settlement span, so the ack commits in full first
    // and the end lands after it.
    #[tokio::test]
    async fn b149t8_end_agent_cannot_strand_presented_receipt() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        let alpha = BrainName::parse("team/alpha").unwrap();
        st.create_brain(&alpha, "a").await.unwrap();
        b149_subscribe(&st, "sess-end8", &["team/"]);
        let registered = st
            .update_session_validated_with_registration(
                "sess-end8",
                &[],
                Some(&brain_store::RegisterAgent {
                    session_id: "sess-end8".into(),
                    ..Default::default()
                }),
                |_| Ok(()),
            )
            .await
            .unwrap();
        let agent_id = registered.agent_id.clone().expect("registered agent id");
        let a1 = b149_append(&st, "team/alpha", 5501, vec![]).await;
        let page = st.inbox_page("sess-end8", 10).await.unwrap();
        assert_eq!(page.len(), 1);

        let (paused_rx, resume_tx) = install_after_settle_pause("sess-end8");
        let st2 = st.clone();
        let batch = vec![a1.clone()];
        let ack_task = tokio::spawn(async move { b149_ack(&st2, "sess-end8", &batch).await });
        paused_rx.await.expect("ack paused after settlement");
        let st3 = st.clone();
        let end_agent_id = agent_id.clone();
        let mut end_task = tokio::spawn(async move { st3.end_agent(&end_agent_id).await });
        let early =
            tokio::time::timeout(std::time::Duration::from_millis(200), &mut end_task).await;
        assert!(
            early.is_err(),
            "agent end must wait out the in-flight settlement, not land mid-span"
        );
        let _ = resume_tx.send(());
        let acked = ack_task.await.unwrap();
        let ended = end_task.await.unwrap();
        assert!(
            matches!(ended, Ok(true)),
            "the end lands after the ack: {ended:?}"
        );
        assert!(
            acked.is_ok(),
            "the ack commits in full before the end, got {acked:?}"
        );

        let alpha_brain = st.brain(&alpha).await.unwrap();
        assert_eq!(
            alpha_brain.partition.bus().acks(&a1, &agent_id).unwrap(),
            vec![brain_store::AckState::Presented],
            "the receipt landed"
        );
        // The end evicted the cache; the durable retained row
        // still carries the checkpoint the ack published.
        let row = st
            .registry
            .restore("sess-end8")
            .unwrap()
            .unwrap()
            .state
            .unwrap();
        let cur = brain_store::Cursor::decode_opt(row.cursor_blob.as_deref()).unwrap();
        assert_eq!(
            cur.position(&BrainName::parse("tester/testhost/team/alpha").unwrap()),
            1,
            "receipt and checkpoint agree after the end"
        );
    }

    // ── 2f7b turn-1 (item 25) ──────────────────────────────────

    fn rev2f7b_fail_registry_writes(home: &std::path::Path, on: bool) {
        let conn = rusqlite::Connection::open(home.join("registry.sqlite")).unwrap();
        if on {
            conn.execute_batch(
                "CREATE TRIGGER fail_state_ins BEFORE INSERT ON session_state \
                 BEGIN SELECT RAISE(ABORT, 'injected persist failure'); END; \
                 CREATE TRIGGER fail_state_upd BEFORE UPDATE ON session_state \
                 BEGIN SELECT RAISE(ABORT, 'injected persist failure'); END;",
            )
            .unwrap();
        } else {
            conn.execute_batch(
                "DROP TRIGGER IF EXISTS fail_state_ins; DROP TRIGGER IF EXISTS fail_state_upd;",
            )
            .unwrap();
        }
    }

    // F1: registry checkpoint write failure after settlement
    // must retract receipts introduced by the failed ack and
    // preserve pre-existing ones; checkpoint unchanged.
    #[tokio::test]
    async fn rev2f7b_checkpoint_write_failure_retracts_receipts() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        st.create_brain(&BrainName::parse("team/alpha").unwrap(), "a")
            .await
            .unwrap();
        st.create_brain(&BrainName::parse("team/beta").unwrap(), "b")
            .await
            .unwrap();
        b149_subscribe(&st, "sess-ckf", &["team/"]);
        let a1 = b149_append(&st, "team/alpha", 6201, vec![]).await;
        let page = st.inbox_page("sess-ckf", 10).await.unwrap();
        assert_eq!(page.len(), 1);
        b149_ack(&st, "sess-ckf", std::slice::from_ref(&a1))
            .await
            .unwrap();
        let a2 = b149_append(&st, "team/alpha", 6202, vec![]).await;
        let b1 = b149_append(&st, "team/beta", 6203, vec![]).await;
        let page = st.inbox_page("sess-ckf", 10).await.unwrap();
        assert_eq!(page.len(), 2);
        rev2f7b_fail_registry_writes(home.path(), true);
        let acked = b149_ack(&st, "sess-ckf", &[a2.clone(), b1.clone()]).await;
        rev2f7b_fail_registry_writes(home.path(), false);
        assert!(
            acked.is_err(),
            "checkpoint write failure refuses ack, got {acked:?}"
        );
        let alpha_b = st
            .brain(&BrainName::parse("team/alpha").unwrap())
            .await
            .unwrap();
        let beta_b = st
            .brain(&BrainName::parse("team/beta").unwrap())
            .await
            .unwrap();
        assert_eq!(
            alpha_b
                .partition
                .bus()
                .acks(&a1, "session:sess-ckf")
                .unwrap(),
            vec![brain_store::AckState::Presented],
            "pre-existing receipt preserved"
        );
        assert!(
            alpha_b
                .partition
                .bus()
                .acks(&a2, "session:sess-ckf")
                .unwrap()
                .is_empty(),
            "failed ack A receipt retracted"
        );
        assert!(
            beta_b
                .partition
                .bus()
                .acks(&b1, "session:sess-ckf")
                .unwrap()
                .is_empty(),
            "failed ack B receipt retracted"
        );
        let cur = b149_positions(&st, "sess-ckf");
        assert_eq!(
            cur.position(&BrainName::parse("tester/testhost/team/alpha").unwrap()),
            1
        );
        assert_eq!(
            cur.position(&BrainName::parse("tester/testhost/team/beta").unwrap()),
            0
        );
        // Retry after the failure clears lands whole.
        b149_ack(&st, "sess-ckf", &[a2.clone(), b1.clone()])
            .await
            .unwrap();
        assert!(!alpha_b
            .partition
            .bus()
            .acks(&a2, "session:sess-ckf")
            .unwrap()
            .is_empty());
        assert_eq!(
            b149_positions(&st, "sess-ckf")
                .position(&BrainName::parse("tester/testhost/team/beta").unwrap()),
            1
        );
    }

    // F1b: second source fails at settlement after first
    // settled — first source's new receipt is retracted.
    #[tokio::test]
    async fn rev2f7b_second_source_settle_failure_retracts_first() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        st.create_brain(&BrainName::parse("team/alpha").unwrap(), "a")
            .await
            .unwrap();
        st.create_brain(&BrainName::parse("team/beta").unwrap(), "b")
            .await
            .unwrap();
        b149_subscribe(&st, "sess-second", &["team/"]);
        let a1 = b149_append(&st, "team/alpha", 6301, vec![]).await;
        let b1 = b149_append(&st, "team/beta", 6302, vec![]).await;
        let page = st.inbox_page("sess-second", 10).await.unwrap();
        assert_eq!(page.len(), 2);
        let beta_db = home.path().join("brains/team/beta/state.sqlite");
        let conn = rusqlite::Connection::open(&beta_db).unwrap();
        conn.execute_batch("CREATE TRIGGER fail_acks BEFORE INSERT ON bus_acks BEGIN SELECT RAISE(ABORT, 'injected settle failure'); END;").unwrap();
        drop(conn);
        let acked = b149_ack(&st, "sess-second", &[a1.clone(), b1.clone()]).await;
        let conn = rusqlite::Connection::open(&beta_db).unwrap();
        conn.execute_batch("DROP TRIGGER IF EXISTS fail_acks;")
            .unwrap();
        drop(conn);
        assert!(
            acked.is_err(),
            "second-source settle failure refuses ack, got {acked:?}"
        );
        let alpha_b = st
            .brain(&BrainName::parse("team/alpha").unwrap())
            .await
            .unwrap();
        assert!(
            alpha_b
                .partition
                .bus()
                .acks(&a1, "session:sess-second")
                .unwrap()
                .is_empty(),
            "first source receipt retracted"
        );
        let cur = b149_positions(&st, "sess-second");
        assert_eq!(
            cur.position(&BrainName::parse("tester/testhost/team/alpha").unwrap()),
            0
        );
        b149_ack(&st, "sess-second", &[a1, b1]).await.unwrap();
    }

    // F2: a delayed mark_sent for the retired log's X (old
    // token or bare) must not authorize replacement X (same
    // id, seq 1) registered after recreation. Fresh,
    // replacement-bound authorization then acks cleanly.
    #[tokio::test]
    async fn rev2f7b_delayed_mark_cannot_authorize_replacement() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        let alpha = BrainName::parse("team/alpha").unwrap();
        st.create_brain(&alpha, "a").await.unwrap();
        b149_subscribe(&st, "sess-delayed", &["team/"]);
        let x = b149_append(&st, "team/alpha", 6401, vec![]).await;
        let mut rx = <crate::state::AppState as EventSource>::subscribe(
            &st,
            "sess-delayed",
            &["team/".into()],
            None,
        )
        .await
        .unwrap();
        assert_eq!(rx.recv().await.unwrap().unwrap().event_id, x);
        // The token the pump captured for the OLD log's frame.
        let old_token = st.delivery_incarnation("sess-delayed", &x);
        assert!(old_token.is_some(), "old delivery has an incarnation token");
        // Recreate + register replacement X before old mark runs.
        st.delete_brain(&alpha).await.unwrap();
        st.create_brain(&alpha, "a2").await.unwrap();
        let x_new = b149_append(&st, "team/alpha", 6401, vec![]).await;
        assert_eq!(x_new, x);
        let mut rx2 = <crate::state::AppState as EventSource>::subscribe(
            &st,
            "sess-delayed",
            &["team/".into()],
            None,
        )
        .await
        .unwrap();
        assert_eq!(rx2.recv().await.unwrap().unwrap().event_id, x);
        // The delayed mark carrying the OLD log's token refuses
        // against the replacement entry.
        let stale = st
            .mark_sent_incarnation("sess-delayed", &x, old_token.as_deref())
            .await;
        assert!(
            stale.is_err(),
            "old-token mark cannot authorize replacement, got {stale:?}"
        );
        // The delayed bare mark (id only, no incarnation token)
        // is ambiguous across the supersession: it must refuse.
        let marked = <crate::state::AppState as EventSource>::mark_sent(
            &st,
            "sess-delayed",
            std::slice::from_ref(&x),
        )
        .await;
        assert!(
            marked.is_err(),
            "delayed bare mark cannot authorize replacement, got {marked:?}"
        );
        let acked = b149_ack(&st, "sess-delayed", std::slice::from_ref(&x)).await;
        assert!(
            acked.is_err(),
            "replacement X remains unackable, got {acked:?}"
        );
        // Fresh, replacement-bound authorization (the pump's
        // token for the new frame) marks and acks cleanly.
        let fresh_token = st.delivery_incarnation("sess-delayed", &x);
        assert_ne!(fresh_token, old_token, "replacement has its own token");
        st.mark_sent_incarnation("sess-delayed", &x, fresh_token.as_deref())
            .await
            .unwrap();
        b149_ack(&st, "sess-delayed", std::slice::from_ref(&x))
            .await
            .unwrap();
    }

    // F5: resuming the session's OWN retained v1 cursor after
    // recreation emits one explicit Resync with a usable
    // replay point resetting only the affected source.
    #[tokio::test]
    async fn rev2f7b_own_retired_v1_resume_resyncs() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        let alpha = BrainName::parse("team/alpha").unwrap();
        let canon_a = BrainName::parse("tester/testhost/team/alpha").unwrap();
        let canon_b = BrainName::parse("tester/testhost/team/beta").unwrap();
        st.create_brain(&alpha, "a").await.unwrap();
        st.create_brain(&BrainName::parse("team/beta").unwrap(), "b")
            .await
            .unwrap();
        b149_subscribe(&st, "sess-ownv1", &["team/"]);
        b149_append(&st, "team/alpha", 6501, vec![]).await;
        b149_append(&st, "team/alpha", 6502, vec![]).await;
        b149_append(&st, "team/beta", 6503, vec![]).await;
        let page = st.inbox_page("sess-ownv1", 10).await.unwrap();
        let ids: Vec<String> = page.iter().map(|i| i.event_id.clone()).collect();
        assert_eq!(ids.len(), 3);
        b149_ack(&st, "sess-ownv1", &ids).await.unwrap();
        // Downgrade stored checkpoint to v1 spelling (A=2,B=1).
        let v1 = brain_store::Cursor::from_positions(std::collections::BTreeMap::from([
            (canon_a.clone(), 2),
            (canon_b.clone(), 1),
        ]))
        .unwrap()
        .encode();
        st.update_session("sess-ownv1", |s| s.cursor_blob = Some(v1.clone()))
            .unwrap();
        st.delete_brain(&alpha).await.unwrap();
        st.create_brain(&alpha, "a2").await.unwrap();
        let fresh = b149_append(&st, "team/alpha", 6504, vec![]).await;
        // Resume with the session's own v1 cursor.
        let resumed = <crate::state::AppState as EventSource>::subscribe(
            &st,
            "sess-ownv1",
            &["team/".into()],
            Some(&OpaqueCursor(v1)),
        )
        .await;
        let resync_cursor = match resumed {
            Err(BusError::ResyncRequired { cursor, .. }) => cursor,
            Err(other) => panic!("expected ResyncRequired, got {other:?}"),
            Ok(_) => {
                panic!("expected ResyncRequired for own retired v1 cursor, got a subscription")
            }
        };
        let replay = brain_store::Cursor::decode(resync_cursor.as_bytes()).unwrap();
        assert_eq!(replay.position(&canon_a), 0, "affected source reset");
        assert_eq!(replay.position(&canon_b), 1, "other source preserved");
        // Replay from the resync point delivers replacement seq1 only.
        let mut rx = <crate::state::AppState as EventSource>::subscribe(
            &st,
            "sess-ownv1",
            &["team/".into()],
            Some(&resync_cursor),
        )
        .await
        .unwrap();
        let mut frames = Vec::new();
        while let Some(f) = rx.recv().await {
            frames.push(f.unwrap().event_id.clone());
        }
        assert_eq!(
            frames,
            vec![fresh],
            "replacement seq 1 delivers after resync"
        );
    }

    // 2f7b turn-2 F1: an OLDER supplied cursor over TWO
    // recreated sources must converge in ONE Resync: the
    // recovery cursor is built from the SUPPLIED cursor
    // (resetting only its discontinued sources), never from
    // the stored checkpoint — rebuilding from stored
    // alternates A/B resets forever and also jumps a
    // surviving source past the client's requested replay
    // position.
    #[tokio::test]
    async fn rev2f7bt2_older_cursor_two_recreated_sources_converges() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        let alpha = BrainName::parse("team/alpha").unwrap();
        let beta = BrainName::parse("team/beta").unwrap();
        let gamma = BrainName::parse("team/gamma").unwrap();
        let canon = |n: &str| BrainName::parse(&format!("tester/testhost/team/{n}")).unwrap();
        st.create_brain(&alpha, "a").await.unwrap();
        st.create_brain(&beta, "b").await.unwrap();
        st.create_brain(&gamma, "g").await.unwrap();
        b149_subscribe(&st, "sess-converge", &["team/"]);
        b149_append(&st, "team/alpha", 6601, vec![]).await;
        b149_append(&st, "team/beta", 6602, vec![]).await;
        b149_append(&st, "team/gamma", 6603, vec![]).await;
        let g2 = b149_append(&st, "team/gamma", 6604, vec![]).await;
        let page = st.inbox_page("sess-converge", 10).await.unwrap();
        let ids: Vec<String> = page.iter().map(|i| i.event_id.clone()).collect();
        assert_eq!(ids.len(), 4);
        b149_ack(&st, "sess-converge", &ids).await.unwrap();
        // Stored checkpoint downgraded to v1: A=1,B=1,G=2.
        let stored_v1 = brain_store::Cursor::from_positions(std::collections::BTreeMap::from([
            (canon("alpha"), 1),
            (canon("beta"), 1),
            (canon("gamma"), 2),
        ]))
        .unwrap()
        .encode();
        st.update_session("sess-converge", |s| s.cursor_blob = Some(stored_v1))
            .unwrap();
        // Recreate A and B; gamma survives.
        st.delete_brain(&alpha).await.unwrap();
        st.create_brain(&alpha, "a2").await.unwrap();
        st.delete_brain(&beta).await.unwrap();
        st.create_brain(&beta, "b2").await.unwrap();
        let fresh_a = b149_append(&st, "team/alpha", 6605, vec![]).await;
        let fresh_b = b149_append(&st, "team/beta", 6606, vec![]).await;
        // The client resumes from an OLDER valid cursor: only
        // A=1 (and G=1, trailing the stored G=2).
        let older = brain_store::Cursor::from_positions(std::collections::BTreeMap::from([
            (canon("alpha"), 1),
            (canon("gamma"), 1),
        ]))
        .unwrap()
        .encode();
        let resumed = <crate::state::AppState as EventSource>::subscribe(
            &st,
            "sess-converge",
            &["team/".into()],
            Some(&OpaqueCursor(older)),
        )
        .await;
        let resync_cursor = match resumed {
            Err(BusError::ResyncRequired { cursor, .. }) => cursor,
            Err(other) => panic!("expected ResyncRequired, got {other:?}"),
            Ok(_) => panic!("expected ResyncRequired, got a subscription"),
        };
        let replay = brain_store::Cursor::decode(resync_cursor.as_bytes()).unwrap();
        assert_eq!(replay.position(&canon("alpha")), 0, "discontinued A reset");
        assert_eq!(
            replay.position(&canon("beta")),
            0,
            "B was absent from the supplied cursor and stays at zero, \
             never resurrected from the stored checkpoint"
        );
        assert_eq!(
            replay.position(&canon("gamma")),
            1,
            "surviving gamma keeps the SUPPLIED position, not the stored one"
        );
        // ONE retry from the recovery cursor subscribes — no
        // alternation — and delivers both replacement logs'
        // seq 1 plus gamma's requested redelivery of seq 2.
        let mut rx = <crate::state::AppState as EventSource>::subscribe(
            &st,
            "sess-converge",
            &["team/".into()],
            Some(&resync_cursor),
        )
        .await
        .unwrap();
        let mut frames = Vec::new();
        while let Some(f) = rx.recv().await {
            frames.push(f.unwrap().event_id.clone());
        }
        assert!(
            frames.contains(&fresh_a) && frames.contains(&fresh_b) && frames.contains(&g2),
            "converged replay delivers fresh A, fresh B and gamma seq2, got {frames:?}"
        );
    }

    // 2f7b turn-2 F4: when the checkpoint write fails AND the
    // receipt retraction also fails, the stranded receipt
    // must still be recoverable after a restart: reopening
    // (fresh brain open) and ending the agent leave the
    // checkpoint unchanged and no presented receipt behind.
    #[tokio::test]
    async fn rev2f7bt2_failed_retraction_recovers_after_reopen() {
        let home = tempfile::tempdir().unwrap();
        let alpha = BrainName::parse("team/alpha").unwrap();
        let canon_a = BrainName::parse("tester/testhost/team/alpha").unwrap();
        let (agent_id, a1, a2) = {
            let st = open_state(home.path());
            st.create_brain(&alpha, "a").await.unwrap();
            b149_subscribe(&st, "sess-strand", &["team/"]);
            let registered = st
                .update_session_validated_with_registration(
                    "sess-strand",
                    &[],
                    Some(&brain_store::RegisterAgent {
                        session_id: "sess-strand".into(),
                        ..Default::default()
                    }),
                    |_| Ok(()),
                )
                .await
                .unwrap();
            let agent_id = registered.agent_id.clone().expect("registered agent id");
            let a1 = b149_append(&st, "team/alpha", 6701, vec![]).await;
            let page = st.inbox_page("sess-strand", 10).await.unwrap();
            assert_eq!(page.len(), 1);
            b149_ack(&st, "sess-strand", std::slice::from_ref(&a1))
                .await
                .unwrap();
            let a2 = b149_append(&st, "team/alpha", 6702, vec![]).await;
            let page = st.inbox_page("sess-strand", 10).await.unwrap();
            assert_eq!(page.len(), 1);
            // Checkpoint write fails; retraction deletes fail too.
            rev2f7b_fail_registry_writes(home.path(), true);
            let alpha_db = home.path().join("brains/team/alpha/state.sqlite");
            let conn = rusqlite::Connection::open(&alpha_db).unwrap();
            conn.execute_batch(
                "CREATE TRIGGER fail_ack_del BEFORE DELETE ON bus_acks \
                 BEGIN SELECT RAISE(ABORT, 'injected retract failure'); END;",
            )
            .unwrap();
            drop(conn);
            let acked = b149_ack(&st, "sess-strand", std::slice::from_ref(&a2)).await;
            assert!(acked.is_err(), "failed publish refuses the ack");
            let conn = rusqlite::Connection::open(&alpha_db).unwrap();
            conn.execute_batch("DROP TRIGGER IF EXISTS fail_ack_del;")
                .unwrap();
            drop(conn);
            rev2f7b_fail_registry_writes(home.path(), false);
            (agent_id, a1, a2)
        };
        // Restart: fresh AppState over the same home. Opening
        // the brain runs settlement recovery; ending the agent
        // afterwards must agree with it.
        let st = open_state(home.path());
        let alpha_b = st.brain(&alpha).await.unwrap();
        st.end_agent(&agent_id).await.unwrap();
        assert!(
            alpha_b
                .partition
                .bus()
                .acks(&a2, &agent_id)
                .unwrap()
                .is_empty(),
            "stranded receipt recovered (retracted) after reopen"
        );
        assert_eq!(
            alpha_b.partition.bus().acks(&a1, &agent_id).unwrap(),
            vec![brain_store::AckState::Presented],
            "the committed receipt survives recovery"
        );
        let row = st
            .registry
            .restore("sess-strand")
            .unwrap()
            .unwrap()
            .state
            .unwrap();
        let cur = brain_store::Cursor::decode_opt(row.cursor_blob.as_deref()).unwrap();
        assert_eq!(
            cur.position(&canon_a),
            1,
            "checkpoint unchanged by recovery"
        );
    }

    // 2f7b turn-2 F2: the delivery token is captured before
    // the handoff and travels with the frame. Old X is
    // subscribed but NOT yet consumed; the source is
    // recreated and replacement X registered; only then is
    // the old frame read. Its carried token is still the OLD
    // incarnation, so marking it cannot authorize the
    // replacement — and the replacement frame carries its
    // own fresh token, which marks and acks cleanly.
    #[tokio::test]
    async fn rev2f7bt2_frame_token_captured_before_handoff() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        let alpha = BrainName::parse("team/alpha").unwrap();
        st.create_brain(&alpha, "a").await.unwrap();
        b149_subscribe(&st, "sess-frame", &["team/"]);
        let x = b149_append(&st, "team/alpha", 6801, vec![]).await;
        let mut rx = <crate::state::AppState as EventSource>::subscribe(
            &st,
            "sess-frame",
            &["team/".into()],
            None,
        )
        .await
        .unwrap();
        // Recreate + register replacement X before the old
        // frame is consumed.
        st.delete_brain(&alpha).await.unwrap();
        st.create_brain(&alpha, "a2").await.unwrap();
        let x_new = b149_append(&st, "team/alpha", 6801, vec![]).await;
        assert_eq!(x_new, x);
        let mut rx2 = <crate::state::AppState as EventSource>::subscribe(
            &st,
            "sess-frame",
            &["team/".into()],
            None,
        )
        .await
        .unwrap();
        // Only now consume the old subscription's frame.
        let old_frame = rx.recv().await.unwrap().unwrap();
        assert_eq!(old_frame.event_id, x);
        let fresh_frame = rx2.recv().await.unwrap().unwrap();
        assert_eq!(fresh_frame.event_id, x);
        assert!(
            old_frame.incarnation.is_some() && fresh_frame.incarnation.is_some(),
            "both frames carry tokens"
        );
        assert_ne!(
            old_frame.incarnation, fresh_frame.incarnation,
            "the old frame carries the OLD token, captured before handoff"
        );
        // Marking with the old frame's carried token refuses
        // against the replacement registration, and X stays
        // unackable on that evidence.
        let stale = st
            .mark_sent_incarnation("sess-frame", &x, old_frame.incarnation.as_deref())
            .await;
        assert!(
            stale.is_err(),
            "old frame's carried token cannot authorize replacement, got {stale:?}"
        );
        let acked = b149_ack(&st, "sess-frame", std::slice::from_ref(&x)).await;
        assert!(acked.is_err(), "replacement X unackable on old evidence");
        // The replacement frame's own token marks and acks.
        st.mark_sent_incarnation("sess-frame", &x, fresh_frame.incarnation.as_deref())
            .await
            .unwrap();
        b149_ack(&st, "sess-frame", std::slice::from_ref(&x))
            .await
            .unwrap();
    }

    // ── 2f7b turn-3 A-bar (item 25) ─────────────────────────────

    // 2f7b t3 F2: a concurrent ack's settlement recovery must not
    // run inside another ack's settle→publish span. Ack B
    // (another session, same brain) is paused after resolution,
    // before its recovery; ack A settles a1 (receipt + journal
    // committed) and pauses before publishing its checkpoint;
    // B resumes. B's recovery must serialize behind A's span —
    // reading A's still-unpublished checkpoint would retract A's
    // receipt and journal, leaving checkpoint 1 with no receipt.
    #[tokio::test]
    async fn rev2f7bt3_concurrent_ack_recovery_keeps_inflight_receipt() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        let alpha = BrainName::parse("team/alpha").unwrap();
        let canon_a = BrainName::parse("tester/testhost/team/alpha").unwrap();
        st.create_brain(&alpha, "a").await.unwrap();
        b149_subscribe(&st, "sess-f2a", &["team/"]);
        b149_subscribe(&st, "sess-f2b", &["team/"]);
        let a1 = b149_append(&st, "team/alpha", 6801, vec![]).await;
        assert_eq!(st.inbox_page("sess-f2a", 10).await.unwrap().len(), 1);
        assert_eq!(st.inbox_page("sess-f2b", 10).await.unwrap().len(), 1);

        let (b_paused, b_resume) = install_before_recover_pause("sess-f2b");
        let st_b = st.clone();
        let a1_b = a1.clone();
        let ack_b =
            tokio::spawn(
                async move { b149_ack(&st_b, "sess-f2b", std::slice::from_ref(&a1_b)).await },
            );
        b_paused.await.expect("ack B paused before recovery");

        let (a_paused, a_resume) = install_after_settle_pause("sess-f2a");
        let st_a = st.clone();
        let a1_a = a1.clone();
        let ack_a =
            tokio::spawn(
                async move { b149_ack(&st_a, "sess-f2a", std::slice::from_ref(&a1_a)).await },
            );
        a_paused
            .await
            .expect("ack A paused between settle and publish");

        // B resumes while A's receipt is durable and its
        // checkpoint still unpublished.
        let _ = b_resume.send(());
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        let _ = a_resume.send(());
        ack_a.await.unwrap().expect("ack A publishes");
        ack_b.await.unwrap().expect("ack B lands after A");

        let alpha_b = st.brain(&alpha).await.unwrap();
        assert_eq!(
            alpha_b
                .partition
                .bus()
                .acks(&a1, "session:sess-f2a")
                .unwrap(),
            vec![brain_store::AckState::Presented],
            "A's published receipt survives B's recovery"
        );
        assert_eq!(
            b149_positions(&st, "sess-f2a").position(&canon_a),
            1,
            "A's checkpoint published"
        );
        assert!(
            alpha_b
                .partition
                .bus()
                .pending_presented()
                .unwrap()
                .is_empty(),
            "no journal left behind"
        );
    }

    // 2f7b t3 F4: a checkpoint READ error during recovery must
    // not be taken for an absent checkpoint. A published ack
    // whose journal confirm failed leaves receipt + journal;
    // with the registry unreadable, recovery refuses (error
    // surfaced) and leaves both in place, and a later pass with
    // the registry readable keeps the receipt and drops the
    // journal.
    #[tokio::test]
    async fn rev2f7bt3_checkpoint_read_error_leaves_receipt_and_journal() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        let alpha = BrainName::parse("team/alpha").unwrap();
        st.create_brain(&alpha, "a").await.unwrap();
        b149_subscribe(&st, "sess-f4", &["team/"]);
        let a1 = b149_append(&st, "team/alpha", 6901, vec![]).await;
        assert_eq!(st.inbox_page("sess-f4", 10).await.unwrap().len(), 1);
        b149_ack(&st, "sess-f4", std::slice::from_ref(&a1))
            .await
            .unwrap();
        let a2 = b149_append(&st, "team/alpha", 6902, vec![]).await;
        assert_eq!(st.inbox_page("sess-f4", 10).await.unwrap().len(), 1);
        // The journal confirm fails: the ack still publishes.
        let alpha_db = home.path().join("brains/team/alpha/state.sqlite");
        let conn = rusqlite::Connection::open(&alpha_db).unwrap();
        conn.execute_batch(
            "CREATE TRIGGER fail_journal_del BEFORE DELETE ON bus_pending_presented \
             BEGIN SELECT RAISE(ABORT, 'injected confirm failure'); END;",
        )
        .unwrap();
        b149_ack(&st, "sess-f4", std::slice::from_ref(&a2))
            .await
            .expect("a failed confirm is not an ack failure");
        conn.execute_batch("DROP TRIGGER fail_journal_del;")
            .unwrap();
        drop(conn);
        let alpha_b = st.brain(&alpha).await.unwrap();
        assert_eq!(
            alpha_b.partition.bus().pending_presented().unwrap().len(),
            1
        );

        // The registry checkpoint becomes unreadable.
        let reg = rusqlite::Connection::open(home.path().join("registry.sqlite")).unwrap();
        reg.execute_batch("ALTER TABLE session_state RENAME TO session_state_hidden;")
            .unwrap();
        let recovered = {
            let guard = st.settlement_guard().await;
            st.recover_pending_presented_for_brain(&guard, &alpha_b)
        };
        reg.execute_batch("ALTER TABLE session_state_hidden RENAME TO session_state;")
            .unwrap();
        drop(reg);
        assert!(
            recovered.is_err(),
            "a checkpoint read error surfaces, got {recovered:?}"
        );
        assert_eq!(
            alpha_b
                .partition
                .bus()
                .acks(&a2, "session:sess-f4")
                .unwrap(),
            vec![brain_store::AckState::Presented],
            "the published receipt is not retracted on a read error"
        );
        assert_eq!(
            alpha_b.partition.bus().pending_presented().unwrap().len(),
            1,
            "the journal stays for the next pass"
        );

        // Readable again: the next pass sees the published
        // checkpoint, keeps the receipt, drops the journal.
        {
            let guard = st.settlement_guard().await;
            st.recover_pending_presented_for_brain(&guard, &alpha_b)
                .unwrap();
        }
        assert_eq!(
            alpha_b
                .partition
                .bus()
                .acks(&a2, "session:sess-f4")
                .unwrap(),
            vec![brain_store::AckState::Presented]
        );
        assert!(alpha_b
            .partition
            .bus()
            .pending_presented()
            .unwrap()
            .is_empty());
    }

    // A pull that finds nothing archived for the session remembers how
    // far it looked; a changed subscription looks again from the start.
    #[tokio::test]
    async fn archive_probe_is_remembered_for_one_scope_only() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        let other = BrainName::parse("other").unwrap();
        st.create_brain(&other, "o").await.unwrap();
        let archived = b149_append(&st, "other", 7001, vec!["topic/x".into()]).await;
        b149_archive_all(&st, "other").await;
        b149_subscribe(&st, "sess-probe", &["team/"]);
        let canonical = BrainName::parse("tester/testhost/other").unwrap();
        let proven = || {
            let key = agent_key("sess-probe", &st.session_snapshot("sess-probe"));
            st.bus_sessions().with("sess-probe", &key, |d| {
                d.probed.get(&canonical).map(|p| p.clear.through)
            })
        };
        for _ in 0..2 {
            assert!(st.inbox_page("sess-probe", 10).await.unwrap().is_empty());
            assert_eq!(proven(), Some(1));
        }
        b149_subscribe(&st, "sess-probe", &["team/", "topic/x"]);
        let err = st.inbox_page("sess-probe", 10).await.unwrap_err();
        assert!(
            err.to_string()
                .contains(&format!("other:events:{archived}")),
            "{err}"
        );
    }

    // A stream names its own filters. What the session's inbox found
    // clear under its subscriptions says nothing about them: an
    // archived event only the stream's filter matches still resyncs.
    #[tokio::test]
    async fn archived_event_under_a_stream_only_filter_resyncs() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        st.create_brain(&BrainName::parse("other").unwrap(), "o")
            .await
            .unwrap();
        b149_append(&st, "other", 7002, vec!["topic/x".into()]).await;
        b149_archive_all(&st, "other").await;
        b149_subscribe(&st, "sess-filter", &["team/"]);
        assert!(st.inbox_page("sess-filter", 10).await.unwrap().is_empty());
        let outcome = <crate::state::AppState as EventSource>::subscribe(
            &st,
            "sess-filter",
            &["topic/x".into()],
            None,
        )
        .await;
        assert!(
            matches!(outcome, Err(BusError::ResyncRequired { .. })),
            "{:?}",
            outcome.map(|_| "stream opened")
        );
    }

    // ── item 69 (codex review of 05fde0e, P2): a resync note is
    // ── valid only for the scope its pull aligned under ──

    /// Deterministic interleaving, no sleeps: pull 1 aligned under
    /// scope A; a subscription change plus pull 2 then aligned the
    /// registry to scope B (clearing the resync memory); pull 1's
    /// note arrives LAST. Its A-scope seqs must not be attributed
    /// to B: B's archived event stays owed (nothing told), so the
    /// B pull surfaces a notice and the ack refuses until it.
    #[test]
    fn stale_scope_told_note_is_dropped_not_attributed_to_the_new_scope() {
        let reg = BusSessionRegistry::default();
        let src = BrainName::parse("tester/testhost/room").unwrap();
        reg.align_scope("s", "agent", "scope-a"); // pull 1 aligns
        reg.align_scope("s", "agent", "scope-b"); // change + pull 2 aligns
        reg.note_told("s", "agent", "scope-a", &src, "inc-1", &[5]); // pull 1's late note
        let told = || {
            reg.surfaced("s", "agent", &src, Some("inc-1"), Surface::Pull)
                .0
        };
        assert!(
            told().is_empty(),
            "an A-scope note must not suppress anything under B"
        );
        // Control: a note under the CURRENT scope still lands.
        reg.note_told("s", "agent", "scope-b", &src, "inc-1", &[5]);
        assert_eq!(*told(), BTreeSet::from([5]));
    }

    /// Same shape for the replay base: a stale scope's recovery note
    /// must not lift scope B's replay position past an unsurfaced
    /// archived event.
    #[test]
    fn stale_scope_recovery_note_is_dropped_not_attributed_to_the_new_scope() {
        let reg = BusSessionRegistry::default();
        let src = BrainName::parse("tester/testhost/room").unwrap();
        let surfaced = Cursor::new().with_recovery_position(&src, 5, "inc-1");
        reg.align_scope("s", "agent", "scope-a");
        reg.align_scope("s", "agent", "scope-b");
        reg.note_recovery("s", "agent", "scope-a", &surfaced);
        assert!(
            reg.recovery("s", "agent").is_none(),
            "an A-scope replay position must not lift scope B"
        );
        // Control: a note under the CURRENT scope still lands.
        reg.note_recovery("s", "agent", "scope-b", &surfaced);
        assert!(reg.recovery("s", "agent").is_some());
    }

    /// CAS-loser landed path: a persist whose CAS expected blob is
    /// stale, but whose snapshot already landed verbatim (a
    /// concurrent persist of the same state), is a no-op success —
    /// while a genuinely conflicting snapshot still refuses.
    #[tokio::test]
    async fn persist_snapshot_cas_loser_that_landed_is_ok() {
        let home = tempfile::tempdir().unwrap();
        let st = open_state(home.path());
        let spec = brain_store::SubscriptionSpec::new(
            vec!["room".to_string()],
            brain_store::DeliveryMode::Group("workers".into()),
            brain_store::Durability::Durable,
        )
        .unwrap();
        let src = BrainName::parse("tester/testhost/room").unwrap();
        let mut pos = std::collections::BTreeMap::new();
        pos.insert(src.clone(), 1);
        let snap = brain_store::GroupSnapshot {
            scope: spec.group_scope().unwrap(),
            checkpoint: Cursor::from_positions(pos).unwrap(),
            next_generation: 1,
            last_settled: None,
        };
        // First persist lands the row.
        st.persist_snapshot_expected("workers", &snap, Some(None))
            .unwrap();
        let blob0 = snap.checkpoint.encode();
        // CAS-loser landed: a concurrent persist lands snap2 between
        // our read and our CAS; our CAS then fails, but the row
        // already equals our snapshot, so the publish is a success.
        let mut pos2 = std::collections::BTreeMap::new();
        pos2.insert(src.clone(), 2);
        let snap2 = brain_store::GroupSnapshot {
            checkpoint: Cursor::from_positions(pos2).unwrap(),
            ..snap.clone()
        };
        let blob2 = snap2.checkpoint.encode();
        let spec2 = spec.clone();
        let blob0_hook = blob0.clone();
        let blob2_hook = blob2.clone();
        install_persist_snapshot_hook("workers", move |st, name| {
            st.registry
                .publish_group_checkpoint(
                    name,
                    &group_scope_json(&spec2),
                    Some(&blob0_hook),
                    &blob2_hook,
                    1,
                    None,
                    chrono::Utc::now(),
                )
                .unwrap();
        });
        st.persist_snapshot_expected("workers", &snap2, Some(Some(blob0.clone())))
            .unwrap();
        // Control: the hook lands a DIFFERENT snapshot, so our CAS
        // loser did not land and must refuse.
        let mut pos3 = std::collections::BTreeMap::new();
        pos3.insert(src, 3);
        let snap3 = brain_store::GroupSnapshot {
            checkpoint: Cursor::from_positions(pos3).unwrap(),
            ..snap.clone()
        };
        let blob2_expected = blob2.clone();
        install_persist_snapshot_hook("workers", move |st, name| {
            st.registry
                .publish_group_checkpoint(
                    name,
                    &group_scope_json(&spec),
                    Some(&blob2_expected),
                    &snap.checkpoint.encode(),
                    1,
                    None,
                    chrono::Utc::now(),
                )
                .unwrap();
        });
        assert!(
            st.persist_snapshot_expected("workers", &snap3, Some(Some(blob2)))
                .is_err(),
            "a CAS loser whose snapshot did NOT land must refuse"
        );
    }
}
