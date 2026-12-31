//! T3b (plan/braind-next item 30): the daemon Session-stream
//! service — the server half of the ONE bidi `Session` stream
//! (wire frozen by T3a, item 23) over the E5 [`EventSource`]
//! (item 35, `AppState` in [`crate::bus`]).
//!
//! Framing law: the first client frame MUST be `Register`, else
//! the RPC refuses `invalid_argument` before any stream exists.
//! Register commits through the same R1/R3 registration path as
//! the attach agent intake (`update_session_validated_with_
//! registration` — idempotent on session id, clears `ended_at`,
//! R2 rebuild-seed semantics for an expired/ended id: attach
//! scope cleared, cursor + subscriptions merged and preserved).
//! `Registered` reports the restore status sampled BEFORE that
//! commit and the durable session cursor.
//!
//! The per-session pump fans `EventSource::subscribe` into ONE
//! bounded outbound queue ([`OutboundQueue`], capacity
//! `[grpc] session_buffer_events`). E5's subscribe is a finite
//! replay, so the live tail re-subscribes on a short poll (and
//! immediately on a subscription change), reading only past what
//! earlier polls read and deduplicating by
//! event_id everything this stream already queued — redelivery
//! across RECONNECTS stays lawful, duplication within one
//! stream never happens. A frame is `mark_sent` only after the
//! outbound write hands it to the transport (frames written together
//! are marked in one pass, before any later client frame); the cursor moves
//! only via `EventSource::ack` on a client `Ack` frame (the ack
//! law — a refused ack answers with an in-stream `ErrorFrame`
//! and the stream stays open). `Read` marks read without
//! advancing anything. A cursor the source can no longer honor
//! surfaces exactly one `Resync` frame, then replay continues
//! from the resync point — never a silent skip.

use std::collections::{HashSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use brain_core::NameSpec;
use brain_store::{RegisterAgent, StoreError};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tokio_stream::StreamExt as _;
use tonic::{Status, Streaming};

use crate::bus::{
    BusDigest, BusError, BusEvent, DeliveredBusEvent, EventClass, EventSource, OpaqueCursor,
    DIGEST_OLDEST_MAX,
};
use crate::grpc::pb::{client_frame, server_frame};
use crate::grpc::{
    bus_event_frame, digest_frame, restore_status_to_wire, ClientFrame, ErrorFrame,
    RegisteredFrame, ResyncFrame, ServerFrame, WireFrameErrorCode,
};
use crate::state::AppState;

/// Live-tail poll: how often the pump re-subscribes once a finite
/// replay drains. Short enough to feel live, long enough that an
/// idle stream costs a cheap page scan a few times a second.
const POLL_INTERVAL: Duration = Duration::from_millis(50);

/// Frames the pump may hand the transport before it records them as
/// sent, all in one pass.
const MARK_BATCH: usize = 32;

/// Consecutive resync refusals tolerated before the stream gives
/// up loudly: one for the client's cursor, one spare for the
/// resync point itself racing an archive sweep — never a loop.
const MAX_RESYNC_STREAK: u32 = 2;

// ── the bounded outbound queue ───────────────────────────────────────────

/// One queued outbound frame: an event (counted against the
/// capacity, `mark_sent` after its write) or a control frame
/// (Registered/Resync/Digest/Error — never counted, never
/// dropped).
#[derive(Debug, Clone, PartialEq)]
pub enum QueuedFrame {
    Event(BusEvent),
    Frame(ServerFrame),
}

/// The outcome of offering one event to the bounded queue.
#[derive(Debug, Clone, PartialEq)]
pub enum PushOutcome {
    /// Queued (possibly after evicting the oldest droppable).
    Queued,
    /// The incoming droppable event itself was coalesce-dropped;
    /// the gap is recorded for the Digest note.
    DroppedIncoming,
    /// The queue is full of events that may never be dropped:
    /// the event is handed back so the pump stalls (backpressure)
    /// until the client drains a slot. Nothing was dropped.
    WouldBlock(BusEvent),
}

fn droppable(class: EventClass) -> bool {
    // The frozen overflow policy lists exactly two coalesceable
    // classes; blocker, delegation and owner_question are named
    // never-drop, and completion is not on the droppable list.
    matches!(class, EventClass::Chat | EventClass::PresenceDelta)
}

/// The pump's bounded fanout: at most `capacity` EVENT frames
/// wait for the transport. On overflow, chat/presence_delta may
/// coalesce-drop the OLDEST such event and a Digest frame in the
/// queue reports the gap (complete per-class counts, dropped ids
/// oldest-first); every other class backpressures via
/// [`PushOutcome::WouldBlock`]. A dropped event was never sent,
/// so it is never ackable and redelivers on the next Register —
/// the cursor does not advance over a drop.
#[derive(Debug)]
pub struct OutboundQueue {
    capacity: usize,
    frames: VecDeque<QueuedFrame>,
    /// Delivery tokens (2f7b turn-2 F2), parallel to `frames`:
    /// the incarnation each queued EVENT was delivered from,
    /// captured before the handoff and carried through the
    /// queue to its `mark_sent`. Control frames carry `None`.
    tokens: VecDeque<Option<String>>,
    event_count: usize,
    /// Coalesce-drops since the last gap Digest was POPPED (i.e.
    /// actually written): the digest frame riding the queue is
    /// rebuilt from this on every further drop, and popping it
    /// is what settles the note. One entry per distinct event id,
    /// however many deliveries of it were dropped.
    dropped: Vec<(EventClass, String)>,
    dropped_ids: HashSet<String>,
}

impl OutboundQueue {
    pub fn new(capacity: usize) -> OutboundQueue {
        OutboundQueue {
            capacity: capacity.max(1),
            frames: VecDeque::new(),
            tokens: VecDeque::new(),
            event_count: 0,
            dropped: Vec::new(),
            dropped_ids: HashSet::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    pub fn event_count(&self) -> usize {
        self.event_count
    }

    pub fn front(&self) -> Option<&QueuedFrame> {
        self.frames.front()
    }

    /// Queue a control frame: never counted, never dropped.
    pub fn push_frame(&mut self, frame: ServerFrame) {
        self.frames.push_back(QueuedFrame::Frame(frame));
        self.tokens.push_back(None);
    }

    /// The delivery token riding the head frame, if it is an
    /// event queued with one (2f7b turn-2 F2).
    pub fn front_token(&self) -> Option<&str> {
        self.tokens.front().and_then(|t| t.as_deref())
    }

    /// Offer one event under the frozen overflow policy.
    pub fn push_event(&mut self, event: BusEvent) -> PushOutcome {
        self.push_delivered(event, None)
    }

    /// [`OutboundQueue::push_event`] carrying the event's
    /// pre-handoff delivery token through the queue (2f7b
    /// turn-2 F2): the token pops with exactly this queued
    /// instance ([`OutboundQueue::pop_front_with_token`]), so
    /// a same-id replacement queued later can never lend its
    /// incarnation to this frame's `mark_sent`.
    pub fn push_delivered(&mut self, event: BusEvent, token: Option<String>) -> PushOutcome {
        if self.event_count < self.capacity {
            self.event_count += 1;
            self.frames.push_back(QueuedFrame::Event(event));
            self.tokens.push_back(token);
            return PushOutcome::Queued;
        }
        // Full: the oldest droppable event (if any) yields its
        // slot, whatever class is arriving — droppable traffic
        // never starves a blocker, and chats coalesce newest-wins.
        if let Some(idx) = self
            .frames
            .iter()
            .position(|f| matches!(f, QueuedFrame::Event(e) if droppable(e.class)))
        {
            let evicted = self.frames.remove(idx).expect("position exists");
            self.tokens.remove(idx);
            if let QueuedFrame::Event(old) = evicted {
                self.record_drop(old.class, old.event_id);
            }
            self.frames.push_back(QueuedFrame::Event(event));
            self.tokens.push_back(token);
            self.refresh_gap_digest();
            return PushOutcome::Queued;
        }
        if droppable(event.class) {
            self.record_drop(event.class, event.event_id);
            self.refresh_gap_digest();
            return PushOutcome::DroppedIncoming;
        }
        PushOutcome::WouldBlock(event)
    }

    /// Remove the head frame (call only once its write succeeded:
    /// popping a gap Digest is what settles the drop accounting).
    pub fn pop_front(&mut self) -> Option<QueuedFrame> {
        self.pop_front_with_token().map(|(frame, _)| frame)
    }

    /// [`OutboundQueue::pop_front`] with the popped frame's
    /// delivery token (2f7b turn-2 F2).
    pub fn pop_front_with_token(&mut self) -> Option<(QueuedFrame, Option<String>)> {
        let item = self.frames.pop_front()?;
        let token = self.tokens.pop_front().flatten();
        match &item {
            QueuedFrame::Event(_) => self.event_count -= 1,
            QueuedFrame::Frame(frame) => {
                if matches!(frame.frame, Some(server_frame::Frame::Digest(_))) {
                    self.dropped.clear();
                    self.dropped_ids.clear();
                }
            }
        }
        Some((item, token))
    }

    fn record_drop(&mut self, class: EventClass, event_id: String) {
        if self.dropped_ids.insert(event_id.clone()) {
            self.dropped.push((class, event_id));
        }
    }

    /// (Re)build the gap Digest from every drop since the last
    /// one was written and keep exactly one such frame queued:
    /// later drops update it in place so a long overflow emits
    /// one settled note, not one frame per dropped chat.
    fn refresh_gap_digest(&mut self) {
        let counts: Vec<(EventClass, u64)> = EventClass::ALL
            .iter()
            .filter_map(|class| {
                let n = self.dropped.iter().filter(|(c, _)| c == class).count() as u64;
                (n > 0).then_some((*class, n))
            })
            .collect();
        let ids: Vec<String> = self
            .dropped
            .iter()
            .take(DIGEST_OLDEST_MAX)
            .map(|(_, id)| id.clone())
            .collect();
        let truncated = self.dropped.len() as u64 > ids.len() as u64;
        let digest = match BusDigest::new(counts, ids, truncated) {
            Ok(digest) => digest,
            // The note is advisory (dropped events redeliver from the
            // log), so a note that cannot be built never ends the stream.
            Err(e) => {
                tracing::warn!(error = %e, "gap digest not updated");
                return;
            }
        };
        let frame = digest_frame(&digest);
        if let Some(slot) = self.frames.iter_mut().rev().find(
            |f| matches!(f, QueuedFrame::Frame(fr) if matches!(fr.frame, Some(server_frame::Frame::Digest(_)))),
        ) {
            *slot = QueuedFrame::Frame(frame);
        } else {
            self.frames.push_back(QueuedFrame::Frame(frame));
            self.tokens.push_back(None);
        }
    }
}

/// Deliveries this stream already took responsibility for,
/// keyed by `(event_id, incarnation)` (2f7b turn-2 F2):
/// re-subscriptions for the live tail re-offer everything
/// unacked and none of it may be delivered twice on THIS
/// stream — but the same id from a REPLACEMENT incarnation
/// is a different delivery, so an open stream that already
/// sent the old log's X still receives the replacement X
/// after its Resync instead of suppressing it by bare id.
#[derive(Debug, Default)]
pub struct SeenDeliveries {
    seen: HashSet<crate::bus::DeliveryKey>,
}

impl SeenDeliveries {
    pub fn new() -> SeenDeliveries {
        SeenDeliveries::default()
    }

    /// `true` the first time this exact logical delivery
    /// (settlement target, incarnation, id, generation) is offered;
    /// `false` for a repeat offer of the same delivery. A broadcast
    /// copy, a group copy, and a new generation of the group copy
    /// are each first-seen (A9).
    pub fn first_seen(&mut self, delivered: &DeliveredBusEvent) -> bool {
        self.seen.insert(delivered.event.dedupe_key())
    }
}

// ── the stream service ───────────────────────────────────────────────────

fn nz(s: String) -> Option<String> {
    (!s.is_empty()).then_some(s)
}

fn store_status(context: &str) -> impl Fn(StoreError) -> Status + '_ {
    move |e| match e {
        StoreError::InvalidId(_) => Status::invalid_argument(format!("{context}: {e}")),
        other => Status::internal(format!("{context}: {other}")),
    }
}

fn validate_prefixes(prefixes: &[String]) -> Result<(), Status> {
    for p in prefixes {
        if p.starts_with("group:") {
            crate::bus::parse_group_specs(std::slice::from_ref(p)).map_err(|e| {
                Status::invalid_argument(format!("invalid subscription {p:?}: {e}"))
            })?;
            continue;
        }
        NameSpec::parse(p)
            .map_err(|e| Status::invalid_argument(format!("invalid subscription {p:?}: {e}")))?;
    }
    // Whole-list group validation: conflicting duplicate group
    // names across separate entries are caught here, not per entry.
    crate::bus::parse_group_specs(prefixes)
        .map_err(|e| Status::invalid_argument(format!("invalid subscriptions: {e}")))?;
    Ok(())
}

fn error_frame(code: WireFrameErrorCode, err: &BusError, event_ids: Vec<String>) -> ServerFrame {
    ServerFrame {
        frame: Some(server_frame::Frame::Error(ErrorFrame {
            code: code as i32,
            message: err.to_string(),
            event_ids,
        })),
    }
}

fn resync_frame(reason: String, cursor: &OpaqueCursor) -> ServerFrame {
    ServerFrame {
        frame: Some(server_frame::Frame::Resync(ResyncFrame {
            reason,
            cursor: cursor.as_bytes().to_vec(),
        })),
    }
}

/// The `Session` RPC body: take the mandatory Register first
/// frame (anything else refuses `invalid_argument` before a
/// stream exists), commit the registration, then hand the
/// stream to the per-session pump task.
pub async fn serve_session(
    app: Arc<AppState>,
    mut inbound: Streaming<ClientFrame>,
) -> Result<ReceiverStream<Result<ServerFrame, Status>>, Status> {
    let first = inbound
        .message()
        .await?
        .ok_or_else(|| {
            Status::invalid_argument(
                "session stream closed before its first frame: Register is mandatory",
            )
        })?
        .frame
        .ok_or_else(|| {
            Status::invalid_argument("first frame must be Register, got an empty ClientFrame")
        })?;
    let register = match first {
        client_frame::Frame::Register(r) => r,
        _ => {
            return Err(Status::invalid_argument(
                "first frame on the Session stream must be Register",
            ))
        }
    };
    if register.session_id.is_empty() {
        return Err(Status::invalid_argument(
            "Register.session_id must not be empty",
        ));
    }
    validate_prefixes(&register.subscriptions)?;
    // Group scope conflicts refuse BEFORE the registration commit,
    // like every other subscribe surface (refusal-at-subscribe).
    app.precheck_subscriptions(&register.subscriptions)
        .map_err(|e| Status::invalid_argument(format!("invalid subscriptions: {e}")))?;
    let session_id = register.session_id.clone();
    // Validate the POST-MERGE set (stored ∪ frame), not only the
    // frame's list: the commit below merges, so a frame group that
    // conflicts with a stored subscription must refuse here, before
    // any registration state lands.
    {
        let stored = app.session_snapshot(&session_id);
        let mut merged = stored.subscriptions.clone();
        for sub in &register.subscriptions {
            if !merged.contains(sub) {
                merged.push(sub.clone());
            }
        }
        if merged != stored.subscriptions {
            app.precheck_subscriptions(&merged)
                .map_err(|e| Status::invalid_argument(format!("invalid subscriptions: {e}")))?;
        }
    }

    // Sampled BEFORE the registration commit: after it the id is
    // freshly live and an expired rebuild would masquerade as
    // live. A read error is unknown state, never "fresh".
    let restore = app
        .restore_status(&session_id)
        .map_err(store_status("restore status"))?;

    let input = RegisterAgent {
        session_id: session_id.clone(),
        harness: nz(register.harness.clone()),
        model: nz(register.model.clone()),
        harness_session: nz(register.harness_session.clone()),
        cwd: nz(register.cwd.clone()),
        persona: nz(register.persona.clone()),
        parent_agent_id: nz(register.parent_agent_id.clone()),
        role: nz(register.role.clone()),
        force_role: register.force_role,
        // A repeated field has no "absent": empty names nothing.
        subscriptions: Some(register.subscriptions.clone()).filter(|s| !s.is_empty()),
    };
    let labels = input.clone();
    let frame_subs = register.subscriptions.clone();
    let wake_capable = register.wake_capable;
    let wake_adapter = nz(register.wake_adapter.clone());
    // The same atomic register+scope commit as the attach agent
    // intake: labels land on the session clone, frame
    // subscriptions MERGE into the durable set (an expired/ended
    // rebuild starts from the R2 seed, so stored subs survive;
    // removals ride Unsubscribe, never an empty Register list).
    // Joined supervised child shim: preserve supervisor's labels
    // and wake fields when the session is already live.
    // A joined child owns nothing until the supervisor's session is
    // live: registering over a non-live session would overwrite the
    // supervisor's durable row while its pump exit skips cleanup.
    if register.joined_supervised && restore != crate::state::RestoreStatus::Live {
        return Err(Status::failed_precondition(
            "joined supervised stream requires the supervisor session to be live",
        ));
    }
    let preserve_supervisor =
        register.joined_supervised && restore == crate::state::RestoreStatus::Live;
    // Joined: no registration input at all — the registry
    // transaction would overwrite the agents row and release the
    // supervisor's role binding.
    let register_input = if preserve_supervisor {
        None
    } else {
        Some(&input)
    };
    let app_for_generation = app.clone();
    let committed = app
        .update_session_validated_with_registration(&session_id, &[], register_input, move |s| {
            if !preserve_supervisor {
                // Atomically with the wake_capable activation (same
                // sessions-lock commit, before any .await can let a
                // dying pump observe the old generation).
                s.stream_generation = app_for_generation.claim_stream_generation();
                s.harness = labels.harness.clone();
                s.model = labels.model.clone();
                s.harness_session = labels.harness_session.clone();
                s.cwd = labels.cwd.clone();
                s.persona = labels.persona.clone();
                // Role decided by the registry claim in this transaction.
                s.wake_capable = wake_capable;
                s.wake_adapter = wake_adapter.clone();
                s.parent_agent_id = labels.parent_agent_id.clone();
            }
            for sub in &frame_subs {
                if !s.subscriptions.contains(sub) {
                    s.subscriptions.push(sub.clone());
                }
            }
            // Validate the POST-MERGE set at commit time (the
            // pre-commit snapshot check can miss an expired/ended
            // session's stored subscriptions): a merged set that
            // does not parse aborts the whole registration. Pure
            // parse only — no group-registry lock is taken here,
            // so the sessions->registry lock order is preserved.
            crate::bus::parse_specs(&s.subscriptions).map_err(|e| {
                brain_store::StoreError::AckRefused(format!("merged subscriptions invalid: {e}"))
            })?;
            crate::bus::parse_group_specs(&s.subscriptions).map_err(|e| {
                brain_store::StoreError::AckRefused(format!(
                    "merged group subscriptions invalid: {e}"
                ))
            })?;
            Ok(())
        })
        .await
        .map_err(store_status("register"))?;
    let agent_id = committed
        .agent_id
        .clone()
        .ok_or_else(|| Status::internal("registration committed without an agent_id"))?;
    let registered = ServerFrame {
        frame: Some(server_frame::Frame::Registered(RegisteredFrame {
            agent_id: agent_id.clone(),
            restore_status: restore_status_to_wire(restore) as i32,
            cursor: committed.cursor_blob.clone().unwrap_or_default(),
        })),
    };
    // The replay starts from the client's cursor when it carries
    // one (the source validates it — ahead/unusable refuses as a
    // Resync), else from the durable checkpoint, so a plain
    // reconnect replays exactly the unacked remainder.
    let subscribe_cursor = if register.cursor.is_empty() {
        committed.cursor_blob.map(OpaqueCursor)
    } else {
        Some(OpaqueCursor(register.cursor))
    };
    let capacity = app.config.grpc.session_buffer_events;
    let stream_generation = if register.joined_supervised {
        0
    } else {
        committed.stream_generation
    };
    let (tx, rx) = mpsc::channel::<Result<ServerFrame, Status>>(MARK_BATCH);
    tokio::spawn(pump(
        app,
        session_id,
        inbound,
        tx,
        registered,
        committed.subscriptions,
        subscribe_cursor,
        capacity,
        register.joined_supervised,
        stream_generation,
        agent_id,
    ));
    Ok(ReceiverStream::new(rx))
}

/// Why the pump is finishing once the queue drains.
enum Finish {
    /// Client half-closed: drain what is queued, then end clean.
    HalfClosed,
    /// Protocol/daemon failure: drain what is queued, then this
    /// status is the stream's terminal item.
    Failed(Status),
}

#[allow(clippy::too_many_arguments)]
async fn pump(
    app: Arc<AppState>,
    session_id: String,
    mut inbound: Streaming<ClientFrame>,
    tx: mpsc::Sender<Result<ServerFrame, Status>>,
    registered: ServerFrame,
    mut subs: Vec<String>,
    mut subscribe_cursor: Option<OpaqueCursor>,
    capacity: usize,
    joined_supervised: bool,
    stream_generation: u64,
    agent_id: String,
) {
    let mut queue = OutboundQueue::new(capacity);
    queue.push_frame(registered);
    // Ids this stream already took responsibility for (queued,
    // sent or coalesce-dropped): re-subscriptions for the live
    // tail re-offer everything unacked, and none of it may be
    // delivered twice on THIS stream. Dropped and unacked ids
    // still redeliver on the NEXT Register — the ack law is
    // untouched.
    let mut seen = SeenDeliveries::new();
    // Delivery tokens (2f7b turn-2 F2) travel WITH each frame
    // (in `DeliveredBusEvent`, through the outbound queue):
    // the pump never looks an incarnation up after handoff.
    let mut pending: Option<DeliveredBusEvent> = None;
    let mut source_rx: Option<crate::bus::BusEventReceiver> = None;
    let mut need_subscribe = true;
    // How far the replays have read: each poll pages only what is new.
    let mut scan = crate::bus::ScanPosition::default();
    let mut resync_streak = 0u32;
    let mut empty_polls = 0u32;
    let mut finish: Option<Finish> = None;
    let mut tick = tokio::time::interval(POLL_INTERVAL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let heartbeat_every =
        Duration::from_secs(app.config.daemon.session_ttl_secs / 4).max(Duration::from_secs(1));
    let mut last_touch = std::time::Instant::now();

    loop {
        // A backpressured event retries before anything else:
        // slots free only via the writer branch below.
        if let Some(delivered) = pending.take() {
            let token = delivered.incarnation.clone();
            if let PushOutcome::WouldBlock(event) =
                queue.push_delivered(delivered.event, token.clone())
            {
                pending = Some(DeliveredBusEvent {
                    event,
                    incarnation: token,
                });
            }
        }
        if need_subscribe && source_rx.is_none() && finish.is_none() {
            need_subscribe = false;
            // The durable set is the authority (item 65 F5): an
            // attach may have REPLACED it — shrinking it, even to
            // empty — since the last look.
            refresh_subs(&app, &session_id, &mut subs);
            match app
                .subscribe_scan(
                    &session_id,
                    &subs,
                    subscribe_cursor.as_ref(),
                    Some(&mut scan),
                )
                .await
            {
                Ok(rx) => {
                    source_rx = Some(rx);
                    resync_streak = 0;
                }
                Err(BusError::ResyncRequired { reason, cursor }) => {
                    queue.push_frame(resync_frame(reason, &cursor));
                    subscribe_cursor = Some(cursor);
                    resync_streak += 1;
                    if resync_streak > MAX_RESYNC_STREAK {
                        finish = Some(Finish::Failed(Status::internal(
                            "event source keeps refusing the resync cursor it issued",
                        )));
                    } else {
                        need_subscribe = true;
                    }
                }
                Err(e) => {
                    finish = Some(Finish::Failed(Status::internal(format!(
                        "event source subscribe: {e}"
                    ))));
                }
            }
            continue;
        }
        if finish.is_some() && queue.is_empty() && pending.is_none() {
            if let Some(Finish::Failed(status)) = finish.take() {
                let _ = tx.send(Err(status)).await;
            }
            // Stream exit: not wake-capable until a re-Register,
            // and this member leaves every group until reconnect.
            // A joined child's stream owns neither: its exit must
            // not strip the supervisor's wake or membership.
            if !joined_supervised
                && app.clear_wake_capable_if_current(&session_id, stream_generation)
            {
                app.disconnect_group_member(&session_id);
            }
            break;
        }

        let outgoing = match encode_head(&app, &session_id, &agent_id, &queue) {
            Ok(outgoing) => outgoing,
            Err(status) => {
                queue.pop_front();
                finish = Some(Finish::Failed(status));
                continue;
            }
        };
        let can_send = outgoing.is_some();
        let source_open = source_rx.is_some() && pending.is_none() && finish.is_none();
        let inbound_open = finish.is_none();

        tokio::select! {
            permit = tx.reserve(), if can_send => {
                match permit {
                    Ok(permit) => {
                        let (frame, sent_id) = outgoing.expect("guarded by can_send");
                        let mut written = Vec::new();
                        write_head(permit, frame, sent_id, &mut queue, &mut written);
                        // Take whatever else the channel has room for
                        // now, so one pass records them all. An encode
                        // failure stays at the head for the next turn.
                        while written.len() < MARK_BATCH {
                            let Ok(permit) = tx.try_reserve() else { break };
                            let Ok(Some((frame, sent_id))) =
                                encode_head(&app, &session_id, &agent_id, &queue)
                            else {
                                break;
                            };
                            write_head(permit, frame, sent_id, &mut queue, &mut written);
                        }
                        // SENT evidence lands only now — after the
                        // write, and before any client frame is read. A
                        // failure stays unmarked: the event is unackable
                        // and redelivers next Register, never
                        // half-settled.
                        if !written.is_empty() {
                            for (event_id, e) in
                                app.mark_sent_frames(&session_id, &written).await
                            {
                                tracing::warn!(session = %session_id, %event_id, error = %e, "mark_sent failed");
                            }
                        }
                    }
                    // The client is gone; durable state persists
                    // and unacked events replay on next Register.
                    Err(_) => {
                        if !joined_supervised
                            && app.clear_wake_capable_if_current(&session_id, stream_generation)
                        {
                            app.disconnect_group_member(&session_id);
                        }
                        break;
                    }
                }
            }
                    msg = inbound.next(), if inbound_open => {
                match msg {
                    Some(Ok(frame)) => {
                        let replaying = source_rx.is_some();
                        handle_client_frame(
                            &app, &session_id, frame, &mut queue, &mut subs,
                            &mut source_rx, &mut need_subscribe, &mut finish,
                        ).await;
                        // A replay abandoned undelivered is read again.
                        if replaying && source_rx.is_none() {
                            scan.rewind();
                        }
                    }
                    // Half-close or transport death: stop taking
                    // new work, drain the queue, end.
                    _ => finish = Some(Finish::HalfClosed),
                }
            }
            event = async {
                match source_rx.as_mut() {
                    Some(rx) => rx.recv().await,
                    None => std::future::pending().await,
                }
            }, if source_open => {
                match event {
                    Some(Ok(delivered)) => {
                        if seen.first_seen(&delivered) {
                            empty_polls = 0;
                            let token = delivered.incarnation.clone();
                            if let PushOutcome::WouldBlock(event) =
                                queue.push_delivered(delivered.event, token.clone())
                            {
                                pending = Some(DeliveredBusEvent {
                                    event,
                                    incarnation: token,
                                });
                            }
                        }
                    }
                    Some(Err(BusError::ResyncRequired { reason, cursor })) => {
                        queue.push_frame(resync_frame(reason, &cursor));
                        subscribe_cursor = Some(cursor);
                        source_rx = None;
                        scan.rewind();
                        resync_streak += 1;
                        if resync_streak > MAX_RESYNC_STREAK {
                            finish = Some(Finish::Failed(Status::internal(
                                "event source keeps refusing the resync cursor it issued",
                            )));
                        } else {
                            need_subscribe = true;
                        }
                    }
                    Some(Err(e)) => {
                        finish = Some(Finish::Failed(Status::internal(format!(
                            "event source: {e}"
                        ))));
                    }
                    // Finite replay exhausted: the poll tick
                    // re-subscribes for the live tail.
                    None => {
                        source_rx = None;
                        empty_polls = empty_polls.saturating_add(1);
                    }
                }
            }
            _ = tick.tick() => {
                if source_rx.is_none() && finish.is_none() {
                    // Stay responsive at 50 ms immediately after activity,
                    // easing idle streams to 200 ms (every 4th 50 ms tick).
                    let stride = if empty_polls >= 4 { 4 } else { 1 };
                    if empty_polls % stride == 0 {
                        need_subscribe = true;
                    } else {
                        empty_polls = empty_polls.saturating_add(1);
                    }
                }
                // The poll itself writes nothing (item 65 F9);
                // liveness refreshes on a pace of TTL/4 instead.
                if last_touch.elapsed() >= heartbeat_every {
                    app.touch_session_at(&session_id, chrono::Utc::now());
                    last_touch = std::time::Instant::now();
                }
            }
        }
    }
    // A stream that outlived its session may have registered deliveries
    // since the end or expiry released them.
    if !app.session_is_live(&session_id) {
        app.bus_sessions().release_expired(&session_id);
    }
}

/// The queue's head as a wire frame, with the event id when it is an
/// event. An event the encoder refuses (it cannot: E5 builds the follow
/// ref) is an error, which fails the stream loudly instead of skipping
/// it.
fn encode_head(
    app: &AppState,
    session_id: &str,
    agent_id: &str,
    queue: &OutboundQueue,
) -> Result<Option<(ServerFrame, Option<String>)>, Status> {
    let event = match queue.front() {
        Some(QueuedFrame::Frame(frame)) => return Ok(Some((frame.clone(), None))),
        Some(QueuedFrame::Event(event)) => event,
        None => return Ok(None),
    };
    // N3 routing (A8): daemon decides wake eligibility at delivery;
    // fenced role holders and wake=off/seam get digest only.
    let mut ev = event.clone();
    // Self-wake: a session never wakes for its own publish (the event
    // still streams as a digest).
    let self_sent = ev
        .sender_agent_id
        .as_deref()
        .is_some_and(|sender| sender == agent_id);
    ev.wake_eligible = app.wake_eligible_for(session_id)
        && ev.class != crate::bus::EventClass::PresenceDelta
        && !self_sent;
    if ev.incarnation.is_none() {
        ev.incarnation = queue.front_token().map(|s| s.to_string());
        ev.delivery_id = ev
            .incarnation
            .as_ref()
            .map(|inc| format!("{inc}:{}", ev.event_id));
    }
    let frame =
        bus_event_frame(&ev).map_err(|e| Status::internal(format!("event frame encode: {e}")))?;
    Ok(Some((frame, Some(event.event_id.clone()))))
}

/// Hand the encoded head to the transport and pop it, noting an event
/// in `written`. The delivery token pops with THIS queued frame (2f7b
/// turn-2 F2): captured before the handoff, never looked up after it.
fn write_head(
    permit: mpsc::Permit<'_, Result<ServerFrame, Status>>,
    frame: ServerFrame,
    sent_id: Option<String>,
    queue: &mut OutboundQueue,
    written: &mut Vec<(String, Option<String>)>,
) {
    permit.send(Ok(frame));
    let (_, token) = queue
        .pop_front_with_token()
        .expect("the sent frame was the queue head");
    if let Some(event_id) = sent_id {
        written.push((event_id, token));
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_client_frame(
    app: &Arc<AppState>,
    session_id: &str,
    frame: ClientFrame,
    queue: &mut OutboundQueue,
    subs: &mut Vec<String>,
    source_rx: &mut Option<crate::bus::BusEventReceiver>,
    need_subscribe: &mut bool,
    finish: &mut Option<Finish>,
) {
    let Some(frame) = frame.frame else {
        *finish = Some(Finish::Failed(Status::invalid_argument(
            "empty ClientFrame",
        )));
        return;
    };
    match frame {
        client_frame::Frame::Register(_) => {
            *finish = Some(Finish::Failed(Status::invalid_argument(
                "Register is only lawful as the first frame on the Session stream",
            )));
        }
        // The ONLY cursor-advancing frame. A refused ack (gap,
        // foreign, never-sent) answers in-stream and the stream
        // stays open with every position unmoved.
        client_frame::Frame::Ack(ack) => {
            let targeted = crate::bus::TargetedAck {
                event_ids: ack.event_ids.clone(),
                target: if ack.settlement_target.is_empty() {
                    None
                } else {
                    Some(ack.settlement_target.clone())
                },
                generation: if ack.assignment_generation == 0 {
                    None
                } else {
                    Some(ack.assignment_generation)
                },
            };
            let ack_result = if targeted.target.is_some() || targeted.generation.is_some() {
                app.ack_targeted(session_id, targeted).await.map(|_| ())
            } else {
                app.ack(session_id, &ack.event_ids).await.map(|_| ())
            };
            if let Err(e) = ack_result {
                queue.push_frame(error_frame(
                    WireFrameErrorCode::AckRefused,
                    &e,
                    ack.event_ids,
                ));
            }
        }
        // Explicit read: recorded, never an ack. Refusals answer
        // in-stream the same way.
        client_frame::Frame::Read(read) => {
            if let Err(e) = app.read(session_id, &read.event_ids).await {
                queue.push_frame(error_frame(
                    WireFrameErrorCode::ReadRefused,
                    &e,
                    read.event_ids,
                ));
            }
        }
        client_frame::Frame::Subscribe(sub) => {
            if let Err(status) = validate_prefixes(&sub.prefixes) {
                *finish = Some(Finish::Failed(status));
                return;
            }
            refresh_subs(app, session_id, subs);
            let mut next = subs.clone();
            for p in &sub.prefixes {
                if !next.contains(p) {
                    next.push(p.clone());
                }
            }
            set_subs(
                app,
                session_id,
                next,
                subs,
                source_rx,
                need_subscribe,
                finish,
            )
            .await;
        }
        client_frame::Frame::Unsubscribe(unsub) => {
            if let Err(status) = validate_prefixes(&unsub.prefixes) {
                *finish = Some(Finish::Failed(status));
                return;
            }
            refresh_subs(app, session_id, subs);
            let next: Vec<String> = subs
                .iter()
                .filter(|s| !unsub.prefixes.contains(s))
                .cloned()
                .collect();
            set_subs(
                app,
                session_id,
                next,
                subs,
                source_rx,
                need_subscribe,
                finish,
            )
            .await;
        }
        // Registry heartbeat via the session write-through (the
        // full-row clone preserves scope and cursor verbatim).
        client_frame::Frame::Heartbeat(_) => {
            app.touch_session_at(session_id, chrono::Utc::now());
            // A4: a fenced holder's heartbeat refuses loudly in-stream.
            if app.role_fenced(session_id) {
                *finish = Some(Finish::Failed(Status::failed_precondition(format!(
                    "role fenced for session {session_id}: heartbeat refused"
                ))));
            }
        }
        // N3: adapter outcome — observability only, NEVER ack evidence.
        client_frame::Frame::WakeOutcome(w) => {
            if !w.event_id.is_empty() {
                let Ok(wire) = crate::grpc::WireWakeOutcomeKind::try_from(w.outcome) else {
                    tracing::warn!(session = %session_id, outcome = w.outcome, "unknown wake outcome kind refused");
                    return;
                };
                let kind = match wire {
                    crate::grpc::WireWakeOutcomeKind::WakeOutcomeAccepted => {
                        crate::wake::WakeOutcomeKind::Accepted
                    }
                    crate::grpc::WireWakeOutcomeKind::WakeOutcomeTurnStarted => {
                        crate::wake::WakeOutcomeKind::TurnStarted
                    }
                    crate::grpc::WireWakeOutcomeKind::WakeOutcomeUnknown => {
                        crate::wake::WakeOutcomeKind::Unknown
                    }
                    crate::grpc::WireWakeOutcomeKind::WakeOutcomeDeferredToSeam => {
                        crate::wake::WakeOutcomeKind::DeferredToSeam
                    }
                    crate::grpc::WireWakeOutcomeKind::WakeOutcomeQueued => {
                        crate::wake::WakeOutcomeKind::Queued
                    }
                    crate::grpc::WireWakeOutcomeKind::WakeOutcomeFailed => {
                        crate::wake::WakeOutcomeKind::Failed
                    }
                    crate::grpc::WireWakeOutcomeKind::WakeOutcomeUnspecified => {
                        tracing::warn!(session = %session_id, "unspecified wake outcome refused");
                        return;
                    }
                };
                app.record_wake_outcome(
                    session_id,
                    crate::wake::WakeOutcomeRecord {
                        event_id: w.event_id,
                        delivery_id: w.delivery_id,
                        incarnation: w.source_incarnation,
                        outcome: kind,
                        reason: w.reason,
                        adapter: w.adapter,
                    },
                );
            }
        }
    }
}

/// Adopt the session's COMMITTED subscription set (item 65 F5). An
/// attach replaces that set durably — removals and the empty set
/// included — and the pump follows it rather than holding a union it
/// accumulated. A session that is not live (expired or unknown: no
/// registered agent) leaves the pump's own set untouched.
fn refresh_subs(app: &AppState, session_id: &str, subs: &mut Vec<String>) {
    let session = app.session_snapshot(session_id);
    if session.agent_id.is_some() && session.subscriptions != *subs {
        *subs = session.subscriptions;
    }
}

/// Commit a subscription change durably BEFORE the pump acts on
/// it, then re-subscribe so delivery follows the new set. Events
/// already queued under the old set stay queued — they matched
/// when the pump took them; the new set governs from here.
async fn set_subs(
    app: &Arc<AppState>,
    session_id: &str,
    next: Vec<String>,
    subs: &mut Vec<String>,
    source_rx: &mut Option<crate::bus::BusEventReceiver>,
    need_subscribe: &mut bool,
    finish: &mut Option<Finish>,
) {
    if next == *subs {
        return;
    }
    // Refusal-at-subscribe: group scope conflicts refuse BEFORE the
    // durable subscription set is committed.
    if let Err(e) = app.precheck_subscriptions(&next) {
        *finish = Some(Finish::Failed(Status::invalid_argument(e.to_string())));
        return;
    }
    match app.set_subscriptions(session_id, next) {
        Ok(committed) => {
            let keep: Vec<String> = crate::bus::parse_group_specs(&committed.subscriptions)
                .map(|specs| {
                    specs
                        .iter()
                        .filter_map(|s| match &s.mode {
                            brain_store::DeliveryMode::Group(n) => Some(n.clone()),
                            _ => None,
                        })
                        .collect()
                })
                .unwrap_or_default();
            app.leave_unsubscribed_groups(session_id, &keep);
            let _ = app.ensure_group_membership_at_tail(session_id).await;
            *subs = committed.subscriptions;
            *source_rx = None;
            *need_subscribe = true;
        }
        Err(e) => {
            *finish = Some(Finish::Failed(store_status("set subscriptions")(e)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bus::EventPreview;

    fn delivered(id: &str, incarnation: Option<&str>) -> DeliveredBusEvent {
        DeliveredBusEvent {
            event: BusEvent {
                event_id: id.into(),
                class: EventClass::Chat,
                tag: "team/alpha".into(),
                preview: EventPreview::new("body"),
                follow_ref: format!("team/alpha:events:{id}"),
                at: "2026-12-03T00:00:00Z".into(),
                incarnation: incarnation.map(str::to_string),
                delivery_id: incarnation.map(|inc| format!("{inc}:{id}")),
                settlement_target: None,
                generation: None,
                sender_agent_id: None,
                wake_eligible: false,
            },
            incarnation: incarnation.map(str::to_string),
        }
    }

    // 2f7b turn-2 F2: the pump's duplicate check is by
    // (id, incarnation) — a replacement X is a new delivery
    // on an open stream that already sent the old X.
    #[test]
    fn rev2f7bt2_seen_keys_on_incarnation() {
        let mut seen = SeenDeliveries::new();
        assert!(seen.first_seen(&delivered("x", Some("old"))));
        assert!(
            !seen.first_seen(&delivered("x", Some("old"))),
            "same delivery suppressed"
        );
        assert!(
            seen.first_seen(&delivered("x", Some("new"))),
            "replacement incarnation is a new delivery"
        );
        assert!(!seen.first_seen(&delivered("x", Some("new"))));
    }

    // A9: broadcast vs group copies of one event, and generation 2
    // of the group copy after reassignment, are distinct deliveries
    // on one open stream — none may suppress another.
    #[test]
    fn seen_keys_on_target_and_generation() {
        let mut seen = SeenDeliveries::new();
        let mut broadcast = delivered("x", Some("inc"));
        broadcast.event.settlement_target = Some("broadcast:alice".into());
        let mut group1 = delivered("x", Some("inc"));
        group1.event.settlement_target = Some("group:workers".into());
        group1.event.generation = Some(1);
        let mut group2 = group1.clone();
        group2.event.generation = Some(2);
        assert!(seen.first_seen(&broadcast));
        assert!(seen.first_seen(&group1), "group copy is its own delivery");
        assert!(seen.first_seen(&group2), "new generation redelivers");
        assert!(!seen.first_seen(&group2));
        assert!(!seen.first_seen(&broadcast));
    }

    // 2f7b turn-2 F2: the token queued with a frame pops with
    // exactly that frame, even when a same-id frame with a
    // different token queues behind it.
    #[test]
    fn rev2f7bt2_queue_token_travels_with_frame() {
        let mut q = OutboundQueue::new(4);
        let old = delivered("x", Some("old"));
        let new = delivered("x", Some("new"));
        assert_eq!(
            q.push_delivered(old.event.clone(), old.incarnation.clone()),
            PushOutcome::Queued
        );
        assert_eq!(
            q.push_delivered(new.event, new.incarnation),
            PushOutcome::Queued
        );
        let (frame, token) = q.pop_front_with_token().unwrap();
        assert!(matches!(frame, QueuedFrame::Event(_)));
        assert_eq!(
            token.as_deref(),
            Some("old"),
            "first frame keeps its own token"
        );
        let (_, token) = q.pop_front_with_token().unwrap();
        assert_eq!(token.as_deref(), Some("new"));
    }
}
