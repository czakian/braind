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
//! immediately on a subscription change), deduplicating by
//! event_id everything this stream already queued — redelivery
//! across RECONNECTS stays lawful, duplication within one
//! stream never happens. A frame is `mark_sent` only after the
//! outbound write hands it to the transport; the cursor moves
//! only via `EventSource::ack` on a client `Ack` frame (the ack
//! law — a refused ack answers with an in-stream `ErrorFrame`
//! and the stream stays open). `Read` marks read without
//! advancing anything. A cursor the source can no longer honor
//! surfaces exactly one `Resync` frame, then replay continues
//! from the resync point — never a silent skip.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use brain_core::NameSpec;
use brain_store::{RegisterAgent, StoreError};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tokio_stream::StreamExt as _;
use tonic::{Status, Streaming};

use crate::bus::{
    BusDigest, BusError, BusEvent, EventClass, EventSource, OpaqueCursor, DIGEST_OLDEST_MAX,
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
    event_count: usize,
    /// Coalesce-drops since the last gap Digest was POPPED (i.e.
    /// actually written): the digest frame riding the queue is
    /// rebuilt from this on every further drop, and popping it
    /// is what settles the note.
    dropped: Vec<(EventClass, String)>,
}

impl OutboundQueue {
    pub fn new(capacity: usize) -> OutboundQueue {
        OutboundQueue {
            capacity: capacity.max(1),
            frames: VecDeque::new(),
            event_count: 0,
            dropped: Vec::new(),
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
    }

    /// Offer one event under the frozen overflow policy.
    pub fn push_event(&mut self, event: BusEvent) -> PushOutcome {
        if self.event_count < self.capacity {
            self.event_count += 1;
            self.frames.push_back(QueuedFrame::Event(event));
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
            if let QueuedFrame::Event(old) = evicted {
                self.record_drop(old.class, old.event_id);
            }
            self.frames.push_back(QueuedFrame::Event(event));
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
        let item = self.frames.pop_front()?;
        match &item {
            QueuedFrame::Event(_) => self.event_count -= 1,
            QueuedFrame::Frame(frame) => {
                if matches!(frame.frame, Some(server_frame::Frame::Digest(_))) {
                    self.dropped.clear();
                }
            }
        }
        Some(item)
    }

    fn record_drop(&mut self, class: EventClass, event_id: String) {
        self.dropped.push((class, event_id));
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
        let digest = BusDigest::new(counts, ids, truncated)
            .expect("counts and ids derive from the same drop list");
        let frame = digest_frame(&digest);
        if let Some(slot) = self.frames.iter_mut().rev().find(
            |f| matches!(f, QueuedFrame::Frame(fr) if matches!(fr.frame, Some(server_frame::Frame::Digest(_)))),
        ) {
            *slot = QueuedFrame::Frame(frame);
        } else {
            self.frames.push_back(QueuedFrame::Frame(frame));
        }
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
        NameSpec::parse(p)
            .map_err(|e| Status::invalid_argument(format!("invalid subscription {p:?}: {e}")))?;
    }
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
    let session_id = register.session_id.clone();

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
    };
    let labels = input.clone();
    let frame_subs = register.subscriptions.clone();
    // The same atomic register+scope commit as the attach agent
    // intake: labels land on the session clone, frame
    // subscriptions MERGE into the durable set (an expired/ended
    // rebuild starts from the R2 seed, so stored subs survive;
    // removals ride Unsubscribe, never an empty Register list).
    let committed = app
        .update_session_validated_with_registration(&session_id, &[], Some(&input), move |s| {
            s.harness = labels.harness.clone();
            s.model = labels.model.clone();
            s.harness_session = labels.harness_session.clone();
            s.cwd = labels.cwd.clone();
            s.persona = labels.persona.clone();
            s.parent_agent_id = labels.parent_agent_id.clone();
            for sub in &frame_subs {
                if !s.subscriptions.contains(sub) {
                    s.subscriptions.push(sub.clone());
                }
            }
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
            agent_id,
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
    let (tx, rx) = mpsc::channel::<Result<ServerFrame, Status>>(1);
    tokio::spawn(pump(
        app,
        session_id,
        inbound,
        tx,
        registered,
        committed.subscriptions,
        subscribe_cursor,
        capacity,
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
) {
    let mut queue = OutboundQueue::new(capacity);
    queue.push_frame(registered);
    // Ids this stream already took responsibility for (queued,
    // sent or coalesce-dropped): re-subscriptions for the live
    // tail re-offer everything unacked, and none of it may be
    // delivered twice on THIS stream. Dropped and unacked ids
    // still redeliver on the NEXT Register — the ack law is
    // untouched.
    let mut seen: HashSet<String> = HashSet::new();
    // Delivery tokens (2f7b t1 F2): the log incarnation each
    // queued event was delivered from, captured at queue time
    // and presented back when its frame is marked sent — a
    // mark delayed across a source recreation cannot then
    // authorize the replacement log's same-id event.
    let mut delivery_tokens: HashMap<String, Option<String>> = HashMap::new();
    let mut pending: Option<BusEvent> = None;
    let mut source_rx: Option<crate::bus::BusEventReceiver> = None;
    let mut need_subscribe = true;
    let mut resync_streak = 0u32;
    let mut finish: Option<Finish> = None;
    let mut tick = tokio::time::interval(POLL_INTERVAL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        // A backpressured event retries before anything else:
        // slots free only via the writer branch below.
        if let Some(event) = pending.take() {
            if let PushOutcome::WouldBlock(event) = queue.push_event(event) {
                pending = Some(event);
            }
        }
        if need_subscribe && source_rx.is_none() && finish.is_none() {
            need_subscribe = false;
            match app
                .subscribe(&session_id, &subs, subscribe_cursor.as_ref())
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
            break;
        }

        // The head frame, encoded for the writer branch. An event
        // the encoder refuses (it cannot: E5 builds the follow
        // ref) fails the stream loudly instead of being skipped.
        let outgoing: Option<(ServerFrame, Option<String>)> = match queue.front() {
            Some(QueuedFrame::Frame(frame)) => Some((frame.clone(), None)),
            Some(QueuedFrame::Event(event)) => match bus_event_frame(event) {
                Ok(frame) => Some((frame, Some(event.event_id.clone()))),
                Err(e) => {
                    queue.pop_front();
                    finish = Some(Finish::Failed(Status::internal(format!(
                        "event frame encode: {e}"
                    ))));
                    continue;
                }
            },
            None => None,
        };
        let can_send = outgoing.is_some();
        let source_open = source_rx.is_some() && pending.is_none() && finish.is_none();
        let inbound_open = finish.is_none();

        tokio::select! {
            permit = tx.reserve(), if can_send => {
                let (frame, sent_id) = outgoing.expect("guarded by can_send");
                match permit {
                    Ok(permit) => {
                        permit.send(Ok(frame));
                        queue.pop_front();
                        if let Some(event_id) = sent_id {
                            // SENT evidence lands only now — after
                            // the write. A failure stays unmarked:
                            // the event is unackable and redelivers
                            // next Register, never half-settled.
                            let token = delivery_tokens
                                .get(&event_id)
                                .cloned()
                                .flatten();
                            if let Err(e) = app
                                .mark_sent_incarnation(
                                    &session_id,
                                    &event_id,
                                    token.as_deref(),
                                )
                                .await
                            {
                                tracing::warn!(session = %session_id, %event_id, error = %e, "mark_sent failed");
                            }
                        }
                    }
                    // The client is gone; durable state persists
                    // and unacked events replay on next Register.
                    Err(_) => break,
                }
            }
            msg = inbound.next(), if inbound_open => {
                match msg {
                    Some(Ok(frame)) => {
                        handle_client_frame(
                            &app, &session_id, frame, &mut queue, &mut subs,
                            &mut source_rx, &mut need_subscribe, &mut finish,
                        ).await;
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
                    Some(Ok(event)) => {
                        if seen.insert(event.event_id.clone()) {
                            delivery_tokens.insert(
                                event.event_id.clone(),
                                app.delivery_incarnation(&session_id, &event.event_id),
                            );
                            if let PushOutcome::WouldBlock(event) = queue.push_event(event) {
                                pending = Some(event);
                            }
                        }
                    }
                    Some(Err(BusError::ResyncRequired { reason, cursor })) => {
                        queue.push_frame(resync_frame(reason, &cursor));
                        subscribe_cursor = Some(cursor);
                        source_rx = None;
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
                    None => source_rx = None,
                }
            }
            _ = tick.tick() => {
                if source_rx.is_none() && finish.is_none() {
                    need_subscribe = true;
                }
            }
        }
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
            if let Err(e) = app.ack(session_id, &ack.event_ids).await {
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
        }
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
    match app.set_subscriptions(session_id, next) {
        Ok(committed) => {
            *subs = committed.subscriptions;
            *source_rx = None;
            *need_subscribe = true;
        }
        Err(e) => {
            *finish = Some(Finish::Failed(store_status("set subscriptions")(e)));
        }
    }
}
