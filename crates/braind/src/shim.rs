//! `braind shim` (T2a, plan/braind-next item 22) — a stdio MCP server
//! whose `tools/call`s ride the daemon's tonic verb RPCs
//! ([`crate::grpc`]) instead of `/mcp` HTTP. A NEW subcommand beside
//! `braind connect`: connect keeps its HTTP behavior through the soak
//! (ratified transport charter), so each harness flips registrations
//! one at a time.
//!
//! The shim owns the MCP edge. `initialize` (protocolVersion echoed,
//! `serverInfo` braind, NO `Mcp-Session-Id` semantics), `ping` and
//! `tools/list` are answered locally — `tools/list` from
//! [`crate::tools::schemas`], which is sound only under the
//! same-binary invariant (daemon and shim are one installed binary):
//! a shim running against a DIFFERENT daemon build would advertise
//! its own schemas while calls dispatch against the daemon's, so skew
//! surfaces as ordinary argument refusals, never silent drift.
//! `tools/call` maps the closed eleven names 1:1 to the per-verb RPCs;
//! an unknown name synthesizes the dispatch refusal verbatim
//! (there is no RPC for it). Replies reassemble via
//! [`crate::grpc::collect`]; `terminal.is_error` becomes MCP
//! `isError`, with `content[0].text` the reassembled bytes verbatim —
//! never truncated, no paging. A stream error or missing terminal is
//! NO result: a JSON-RPC error naming the cause for a request, stderr
//! for a notification. Nothing is queued offline; the only retry is
//! the T2b receipt retry — a bounded re-send of an INDETERMINATE
//! outcome (a stream that broke after the call was sent, or the
//! daemon's aborted-indeterminate refusal) under the SAME
//! per-call ULID `request_id`, which the daemon's durable receipt
//! makes exactly-once. Once sent, the re-send also waits out refused
//! reconnects, and a call still unresolved when the retry budget ends
//! is reported as outcome unknown, naming its `request_id`. A daemon
//! never reached (connect refused before any send) is never retried; a
//! completed reply is never retried; a down daemon answers immediately
//! rather than hanging.
//! Messages are handled one at a time (unacked window = 1, like
//! the bridge).
//!
//! Session: at startup the shim claims item 20's relaunch key
//! ((parent pid, parent start, `BRAIND_CONNECT_SLOT` default `main`)
//! through the SAME [`crate::client::claim_session`] store
//! `braind connect` uses, so both transports resolve one key to one
//! session id — no shim-only key, no shim-local session file. A
//! fresh claim mints one ULID and persists it before any message is
//! answered; a resumed claim presents the stored id on every
//! `VerbRequest` and re-sends only the agent-only Attach
//! registration (never the old attach brains — the daemon's durable
//! R2 scope is restored, not reset — and the launch subscription
//! defaults only when the daemon reports `restored: fresh`, so a
//! relaunch never overwrites a durable subscription change); a
//! second LIVE claim on the key
//! mints a fresh id and prints the collision to stderr before
//! `initialize` is answered. Registration happens once via an
//! agent-only Attach before the first forwarded `tools/call`.
//! A refused registration is loud — stderr
//! plus that call's error reply — and the call does not proceed
//! unregistered; the next call re-attempts registration, so a daemon
//! that comes up later still gets a registered shim. A registration
//! ack reporting `restored: expired` (T4b) is equally loud on stderr
//! before the triggering call is served: the daemon cleared the
//! session's attach scope past the TTL, and the shim does NOT
//! auto-reattach the old brains or fabricate a write target.
//!
//! T3c (item 33): once registered, the shim ALSO holds the bidi
//! `Session` stream on the same tonic channel — a background task
//! Registers (the session's last acknowledged labels + the cursor
//! from the last `Registered`/`Resync` reply; subscriptions are the
//! daemon's durable set, never re-sent — item 65), buffers delivered events in a
//! bounded local buffer (capacity mirrors the daemon's
//! `[grpc] session_buffer_events`), and reconnects with backoff
//! re-Registering the same session id. The MCP-visible digest is
//! appended to the NEXT `tools/call` reply ONLY as `content[1]`
//! `{type: text}`: the daemon-rendered terminal-envelope digest
//! verbatim when it rides the reply (the one definition in
//! [`crate::bus::render_envelope_digest`]), stream notices after it,
//! else the same rendering over the local buffer —
//! `content[0].text` stays byte-identical to the reassembled
//! `result_json`, and an absent digest means no `content[1]` at
//! all. Acks are observed on the frozen bus-verb surface (`bus`,
//! ops `ack`/`read_ack` naming `event_ids`, item 40/M1), parsed
//! from the call arguments BEFORE dispatch and forwarded as
//! stream Ack/Read frames (idempotent against the daemon's own
//! bus handler). The shim NEVER self-acks: sending, flushing,
//! presenting and digest inclusion move no cursor, here or on the
//! daemon.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use serde_json::{json, Map, Value};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;
use tokio_stream::StreamExt as _;

use crate::bus::{compose_terminal_digest, render_stream_digest, BusDigest, BusEvent, EventClass};
use crate::config::WakeMode;
use crate::grpc::pb::{client_frame, server_frame};
use crate::grpc::{
    bus_event_from_frame, collect, connect, digest_from_frame, AckFrame, Client, ClientFrame,
    ReadFrame, RegisterFrame, Request, VerbRequest, WakeOutcomeFrame, WireRestoreStatus,
};
use crate::tools;
use crate::wake::{
    select_adapter, spawn_supervised, spawn_worker, try_submit, AdapterKind, CodexAdapter,
    MuseAdapter, SeamAdapter, StreamJsonAdapter, SupervisedHarness, WakeAdapter, WakeJob,
    WakeOutcomeRecord,
};

/// Self-described registration labels (provenance only, stored
/// verbatim by the daemon, conferring no authority). Populated from
/// `--harness`/`--model`/`--persona` flags over `BRAIND_SHIM_*` env
/// vars, with `cwd` falling back to the process working directory.
#[derive(Debug, Clone, Default)]
pub struct ShimLabels {
    pub harness: Option<String>,
    pub model: Option<String>,
    pub harness_session: Option<String>,
    pub cwd: Option<String>,
    pub persona: Option<String>,
    pub role: Option<String>,
    pub parent_agent_id: Option<String>,
    /// Bus subscription specs (bare brain = exact, trailing slash =
    /// subtree) sent with registration and every stream Register;
    /// the daemon MERGES them into the session's durable set.
    pub subscriptions: Vec<String>,
}

impl ShimLabels {
    /// Labels from the `BRAIND_SHIM_*` environment; `cwd` is
    /// best-effort from the process working directory when unset.
    pub fn from_env() -> Self {
        let var = |name: &str| {
            std::env::var(name)
                .ok()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        ShimLabels {
            harness: var("BRAIND_SHIM_HARNESS"),
            model: var("BRAIND_SHIM_MODEL"),
            harness_session: var("BRAIND_SHIM_HARNESS_SESSION"),
            cwd: var("BRAIND_SHIM_CWD").or_else(|| {
                std::env::current_dir()
                    .ok()
                    .map(|p| p.to_string_lossy().into_owned())
            }),
            persona: var("BRAIND_SHIM_PERSONA"),
            role: var("BRAIND_SHIM_ROLE"),
            parent_agent_id: var("BRAIND_SHIM_PARENT_AGENT_ID"),
            subscriptions: std::env::var("BRAIND_SHIM_SUBSCRIPTIONS")
                .ok()
                .map(|v| {
                    v.split(',')
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect()
                })
                .unwrap_or_default(),
        }
    }

    /// The agent-only attach arguments: only present labels are sent,
    /// no brains are bound and nothing is created. The startup
    /// subscription defaults ride ONLY when `with_subscriptions`: a
    /// present `subscriptions` REPLACES the session's durable set, so
    /// they are applied to a FRESH session alone (item 65 F5) — never
    /// over the set a resumed session already committed.
    fn registration_args(&self, with_subscriptions: bool) -> Value {
        let mut agent = Map::new();
        for (key, label) in [
            ("harness", &self.harness),
            ("model", &self.model),
            ("harness_session", &self.harness_session),
            ("cwd", &self.cwd),
            ("persona", &self.persona),
            ("role", &self.role),
            ("parent_agent_id", &self.parent_agent_id),
        ] {
            if let Some(label) = label {
                agent.insert(key.into(), json!(label));
            }
        }
        // An unsubscribed shim sends nothing — never an empty list
        // that would clear a resumed set.
        if with_subscriptions && !self.subscriptions.is_empty() {
            agent.insert("subscriptions".into(), json!(self.subscriptions));
        }
        json!({ "agent": Value::Object(agent) })
    }
}

/// The closed twelve, in registry order — membership decides the RPC.
const VERBS: [&str; 12] = [
    "attach", "detach", "discover", "delete", "think", "learn", "relearn", "forget", "plan",
    "state", "query", "bus",
];

/// The OS-level cause under a transport error (the `io::Error` a
/// refused connect carries), which is exactly what the HTTP edge
/// names; the error's own text when no io cause is reachable.
fn transport_cause(e: &(dyn std::error::Error + 'static)) -> String {
    let mut cur: Option<&(dyn std::error::Error + 'static)> = Some(e);
    while let Some(err) = cur {
        if let Some(io) = err.downcast_ref::<std::io::Error>() {
            return io.to_string();
        }
        cur = err.source();
    }
    e.to_string()
}

fn rpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

/// One tool result. The T3c digest rides ONLY as `content[1]`
/// `{type: text}` when present and non-empty — absent digest means
/// no second item at all, and `content[0].text` is always the
/// reassembled `result_json` verbatim (real-shim G1 invariant).
fn tool_result_with_digest(
    id: Value,
    text: String,
    is_error: bool,
    digest: Option<String>,
) -> Value {
    let mut content = vec![json!({ "type": "text", "text": text })];
    if let Some(digest) = digest.filter(|d| !d.trim().is_empty()) {
        content.push(json!({ "type": "text", "text": digest }));
    }
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": { "content": content, "isError": is_error }
    })
}

/// How one verb attempt failed, which is what the receipt retry turns on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Failed {
    /// Nothing left this process (no connection, unusable request).
    Unsent,
    /// The call may have reached the daemon and no complete reply came back.
    Indeterminate,
    /// The daemon answered with a refusal that re-sending cannot change.
    Refused,
}

/// One failed verb attempt: the caller-facing message and its kind.
struct AttemptFailure {
    message: String,
    kind: Failed,
}

/// Bounded receipt retry (T2b). Once an attempt may have reached the
/// daemon, the call is re-sent under the same `request_id` — through
/// refused reconnects too — until this budget is spent: long enough for
/// a restarting daemon to load its models and bind again.
const RETRY_BUDGET: std::time::Duration = std::time::Duration::from_secs(10);
/// Pause before the first re-send; it doubles up to the cap.
const RETRY_BACKOFF_MS: u64 = 100;
const RETRY_BACKOFF_MAX_MS: u64 = 1_000;

/// True when the status is a failure to establish the connection, so the
/// request never left this process.
fn never_connected(status: &tonic::Status) -> bool {
    let mut cur = std::error::Error::source(status);
    while let Some(err) = cur {
        if err.is::<tonic::ConnectError>() {
            return true;
        }
        cur = err.source();
    }
    false
}

// ── T3c Session-stream client ────────────────────────────────────────────

/// What the stream task has heard and not yet settled: buffered
/// unacked events, daemon coalesce-gap digests, resync reasons and
/// refused-frame errors awaiting presentation, the cursor from the
/// last `Registered`/`Resync` (presented at the next Register),
/// and the daemon-assigned agent id. Presentation NEVER acks:
/// events leave only when the AGENT acks them on the bus surface
/// (forwarded as Ack frames) or the bounded buffer evicts them
/// (counted loudly in the next fallback digest — the events still
/// live in the daemon inbox and redeliver on reconnect).
#[derive(Default)]
struct StreamBuffer {
    events: VecDeque<BusEvent>,
    gaps: VecDeque<BusDigest>,
    resyncs: Vec<String>,
    errors: Vec<String>,
    evicted: usize,
    cursor: Vec<u8>,
    agent_id: Option<String>,
}

/// The two classes a full presentation buffer evicts first (the
/// daemon pump's frozen coalesce pair). Buffer eviction loses no
/// event: the daemon log is the truth and unacked events redeliver.
fn stream_droppable(class: EventClass) -> bool {
    matches!(class, EventClass::Chat | EventClass::PresenceDelta)
}

impl StreamBuffer {
    fn push_event(&mut self, event: BusEvent, cap: usize) {
        // N3 dedupe (A3): (incarnation, event_id), not bare id.
        if self
            .events
            .iter()
            .any(|e| e.dedupe_key() == event.dedupe_key())
        {
            return;
        }
        if self.events.len() >= cap.max(1) {
            if let Some(idx) = self.events.iter().position(|e| stream_droppable(e.class)) {
                self.events.remove(idx);
                self.evicted += 1;
            } else if stream_droppable(event.class) {
                self.evicted += 1;
                return;
            }
            // Protected (blocker/delegation/owner_question): never preview-buffer
            // loss — exceed the soft cap, recoverable on reconnect via unacked state.
        }
        self.events.push_back(event);
    }

    fn push_gap(&mut self, gap: BusDigest) {
        const MAX_GAPS: usize = 8;
        if self.gaps.len() >= MAX_GAPS {
            self.gaps.pop_front();
        }
        self.gaps.push_back(gap);
    }
}

type SharedStreamBuffer = Arc<Mutex<StreamBuffer>>;

/// N3 shared wake state between ShimClient, stream task and worker.
#[derive(Default)]
pub struct WakeShared {
    pub mode: std::sync::Mutex<WakeMode>,
    pub adapter_name: std::sync::Mutex<String>,
    pub worker_tx: std::sync::Mutex<Option<std::sync::mpsc::SyncSender<WakeJob>>>,
    pub pending_protected: std::sync::Mutex<VecDeque<BusEvent>>,
    /// Acked identities whose WakeJob could not enter the bounded
    /// worker channel yet: retained here and flushed when a worker
    /// slot frees, never silently dropped (ack-loss nit).
    pub pending_acks: std::sync::Mutex<VecDeque<PendingAck>>,
    pub retry_pending: std::sync::Mutex<bool>,
    pub dropped: Arc<Mutex<usize>>,
    pub outcomes: std::sync::Mutex<VecDeque<WakeOutcomeRecord>>,
    pub supervised_exit: Arc<Mutex<Option<i32>>>,
    /// Set on ShimClient::drop: the worker stops before dispatching
    /// any further queued job.
    pub shutdown: Arc<std::sync::atomic::AtomicBool>,
}
type SharedWake = Arc<WakeShared>;

/// One retained acked identity: (event ids, settlement target, generation).
pub type PendingAck = (Vec<String>, Option<String>, Option<u64>);

/// Bounded, deduped retention for protected events that could not
/// enter the worker channel. The daemon log is the truth (unacked
/// events redeliver on reconnect), so evicting the oldest beyond
/// `cap` and counting it in `dropped` loses no wake permanently.
fn push_pending_protected(wake: &WakeShared, event: BusEvent, cap: usize) {
    let mut q = wake
        .pending_protected
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    if q.iter().any(|e| e.dedupe_key() == event.dedupe_key()) {
        return;
    }
    let cap = cap.max(1);
    while q.len() >= cap {
        q.pop_front();
        *wake.dropped.lock().unwrap_or_else(|p| p.into_inner()) += 1;
    }
    q.push_back(event);
}

/// Flush retained acked identities into the worker channel; stops
/// at the first full channel and keeps the rest for the next slot.
fn flush_pending_acks(wake: &WakeShared, tx: &std::sync::mpsc::SyncSender<WakeJob>) {
    let mut q = wake.pending_acks.lock().unwrap_or_else(|p| p.into_inner());
    while let Some((ids, target, generation)) = q.front().cloned() {
        match tx.try_send(WakeJob::AckedIdentity {
            ids,
            target,
            generation,
        }) {
            Ok(()) => {
                q.pop_front();
            }
            Err(std::sync::mpsc::TrySendError::Full(_)) => break,
            Err(std::sync::mpsc::TrySendError::Disconnected(_)) => {
                q.clear();
                break;
            }
        }
    }
}

/// Drain retained protected events into the worker channel until
/// it fills; the remainder stays queued (order preserved).
fn flush_pending_protected(wake: &WakeShared, tx: &std::sync::mpsc::SyncSender<WakeJob>) {
    let mut pend = wake
        .pending_protected
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    while let Some(ev) = pend.pop_front() {
        if !try_submit(tx, ev.clone(), &wake.dropped) {
            pend.push_front(ev);
            break;
        }
    }
}

/// Queue an acked identity for the worker, retaining it in shared
/// state when the bounded channel is full instead of dropping it.
fn submit_pending_ack(
    wake: &WakeShared,
    tx: &std::sync::mpsc::SyncSender<WakeJob>,
    ids: Vec<String>,
    target: Option<String>,
    generation: Option<u64>,
) {
    match tx.try_send(WakeJob::AckedIdentity {
        ids: ids.clone(),
        target: target.clone(),
        generation,
    }) {
        Ok(()) => {}
        Err(std::sync::mpsc::TrySendError::Full(_)) => {
            let mut q = wake.pending_acks.lock().unwrap_or_else(|p| p.into_inner());
            // Dedupe identical retained acks; at the bound the
            // oldest eviction is counted in `dropped`, never silent.
            if q.iter()
                .any(|a| a.0 == ids && a.1 == target && a.2 == generation)
            {
                return;
            }
            while q.len() >= 512 {
                q.pop_front();
                *wake.dropped.lock().unwrap_or_else(|p| p.into_inner()) += 1;
            }
            q.push_back((ids, target, generation));
        }
        Err(std::sync::mpsc::TrySendError::Disconnected(_)) => {}
    }
}

/// The labels the stream re-Registers with: the session's last
/// ACKNOWLEDGED registration, shared with the stream task.
type SharedLabels = Arc<Mutex<ShimLabels>>;

fn stream_buffer_lock(buffer: &SharedStreamBuffer) -> std::sync::MutexGuard<'_, StreamBuffer> {
    buffer.lock().unwrap_or_else(|p| p.into_inner())
}

/// Stream reconnect backoff: starts fast enough that a daemon
/// bounce is invisible, caps before it could storm.
const STREAM_BACKOFF_START_MS: u64 = 100;
const STREAM_BACKOFF_MAX_MS: u64 = 5_000;

/// The stream's Register: the session's COMMITTED registration
/// (`labels`, kept in step with every acknowledged attach — item 65
/// F6) and NO subscriptions — Register merges, so sending the launch
/// defaults would resurrect sets a later attach replaced (F5); the
/// daemon's durable set is the authority the pump follows.
fn register_frame(
    session_id: &str,
    labels: &ShimLabels,
    cursor: Vec<u8>,
    wake_capable: bool,
    wake_adapter: &str,
    joined_supervised: bool,
) -> ClientFrame {
    let nz = |v: &Option<String>| v.clone().unwrap_or_default();
    ClientFrame {
        frame: Some(client_frame::Frame::Register(RegisterFrame {
            session_id: session_id.to_string(),
            harness: nz(&labels.harness),
            model: nz(&labels.model),
            harness_session: nz(&labels.harness_session),
            cwd: nz(&labels.cwd),
            persona: nz(&labels.persona),
            parent_agent_id: nz(&labels.parent_agent_id),
            subscriptions: Vec::new(),
            cursor,
            role: nz(&labels.role),
            force_role: false,
            wake_capable,
            wake_adapter: wake_adapter.to_string(),
            joined_supervised,
        })),
    }
}

fn wake_outcome_frame(rec: &WakeOutcomeRecord) -> ClientFrame {
    ClientFrame {
        frame: Some(client_frame::Frame::WakeOutcome(WakeOutcomeFrame {
            event_id: rec.event_id.clone(),
            delivery_id: rec.delivery_id.clone(),
            source_incarnation: rec.incarnation.clone(),
            outcome: rec.outcome.wire_value(),
            reason: rec.reason.clone(),
            adapter: rec.adapter.clone(),
        })),
    }
}

/// Fold one server frame into the buffer. Returns true on
/// `Registered` (the connection proved itself; backoff resets).
/// Malformed or refused frames are loud buffered errors, never
/// silently dropped and never cursor-moving.
fn handle_server_frame(
    frame: crate::grpc::ServerFrame,
    buffer: &SharedStreamBuffer,
    cap: usize,
    wake: &SharedWake,
    joined_supervised: bool,
) -> bool {
    match frame.frame {
        Some(server_frame::Frame::Registered(r)) => {
            {
                let mut b = stream_buffer_lock(buffer);
                b.cursor = r.cursor;
                if !r.agent_id.is_empty() {
                    b.agent_id = Some(r.agent_id);
                }
            }
            if r.restore_status == WireRestoreStatus::ExpiredRebuild as i32 {
                eprintln!(
                    "braind shim: session stream re-registered after expiry — attach \
                     scope was cleared server-side; cursor and subscriptions were kept"
                );
            }
            true
        }
        Some(server_frame::Frame::Event(e)) => {
            match bus_event_from_frame(&e) {
                Ok(event) => {
                    let eligible = event.wake_eligible;
                    stream_buffer_lock(buffer).push_event(event.clone(), cap);
                    // N3: daemon already decided routing; shim executes via ONE worker.
                    // A joined supervised child owns no wake worker:
                    // the supervisor wakes, the child only acks, so
                    // nothing is queued (or accumulated) here.
                    if !joined_supervised
                        && eligible
                        && *wake.mode.lock().unwrap_or_else(|p| p.into_inner()) == WakeMode::On
                    {
                        let tx_opt = wake
                            .worker_tx
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .clone();
                        if let Some(tx) = tx_opt {
                            let queued = crate::wake::protected(event.class)
                                && !wake
                                    .pending_protected
                                    .lock()
                                    .unwrap_or_else(|p| p.into_inner())
                                    .is_empty();
                            if queued {
                                // Older overflowed protected events
                                // keep priority: enqueue, then drain.
                                push_pending_protected(wake, event, cap);
                                flush_pending_protected(wake, &tx);
                            } else if !try_submit(&tx, event.clone(), &wake.dropped) {
                                push_pending_protected(wake, event, cap);
                            }
                        } else if crate::wake::protected(event.class) {
                            push_pending_protected(wake, event, cap);
                        }
                    }
                }
                Err(err) => {
                    eprintln!("braind shim: refused Event frame: {err}");
                    stream_buffer_lock(buffer)
                        .errors
                        .push(format!("refused Event frame: {err}"));
                }
            }
            false
        }
        Some(server_frame::Frame::Resync(r)) => {
            eprintln!("braind shim: RESYNC REQUIRED: {}", r.reason);
            let mut b = stream_buffer_lock(buffer);
            b.cursor = r.cursor;
            b.resyncs.push(r.reason);
            false
        }
        Some(server_frame::Frame::Digest(d)) => {
            match digest_from_frame(&d) {
                Ok(gap) => stream_buffer_lock(buffer).push_gap(gap),
                Err(err) => {
                    eprintln!("braind shim: refused Digest frame: {err}");
                    stream_buffer_lock(buffer)
                        .errors
                        .push(format!("refused Digest frame: {err}"));
                }
            }
            false
        }
        Some(server_frame::Frame::Error(e)) => {
            eprintln!("braind shim: stream frame refused: {}", e.message);
            stream_buffer_lock(buffer)
                .errors
                .push(format!("frame refused: {}", e.message));
            false
        }
        None => {
            stream_buffer_lock(buffer)
                .errors
                .push("empty ServerFrame".to_string());
            false
        }
    }
}

/// The held Session stream: connect, Register first (idempotent,
/// same session id, stored cursor), forward shim commands (Ack/
/// Read/Subscribe from the MCP edge, queued across reconnects),
/// fold server frames into the buffer, and on any transport death
/// back off and re-Register — unacked events redeliver from the
/// daemon checkpoint, so a reconnect loses nothing. Ends when the
/// shim drops its command sender.
#[allow(clippy::too_many_arguments)]
async fn stream_loop(
    addr: String,
    token: Option<String>,
    session_id: String,
    labels: SharedLabels,
    buffer: SharedStreamBuffer,
    mut cmd_rx: mpsc::Receiver<ClientFrame>,
    cap: usize,
    wake: SharedWake,
    mut wake_outcome_rx: mpsc::Receiver<WakeOutcomeRecord>,
    joined_supervised: bool,
) {
    let mut backoff_ms = STREAM_BACKOFF_START_MS;
    let mut wake_outcome_open = true;
    let mut pending: VecDeque<ClientFrame> = VecDeque::new();
    // Wait out a backoff while still absorbing commands; false =
    // the shim is gone.
    macro_rules! backoff_wait {
        () => {{
            let wait = tokio::time::sleep(std::time::Duration::from_millis(backoff_ms));
            tokio::pin!(wait);
            loop {
                tokio::select! {
                    _ = &mut wait => break true,
                    cmd = cmd_rx.recv() => match cmd {
                        Some(frame) => pending.push_back(frame),
                        None => break false,
                    },
                }
            }
        }};
    }
    loop {
        let mut client = match connect(&addr).await {
            Ok(c) => c,
            Err(e) => {
                eprintln!("braind shim: session stream connect to {addr} failed: {e}");
                if !backoff_wait!() {
                    return;
                }
                backoff_ms = (backoff_ms * 2).min(STREAM_BACKOFF_MAX_MS);
                continue;
            }
        };
        // Register must be the first frame: pre-load it before the
        // RPC opens (the daemon refuses a non-Register first frame).
        let (tx, rx) = mpsc::channel::<ClientFrame>(64);
        let cursor = stream_buffer_lock(&buffer).cursor.clone();
        let committed_labels = labels.lock().unwrap_or_else(|p| p.into_inner()).clone();
        let (wake_capable, wake_adapter) = {
            let m = *wake.mode.lock().unwrap_or_else(|p| p.into_inner());
            let a = wake
                .adapter_name
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clone();
            let exited = wake
                .supervised_exit
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .is_some();
            // A6: an exited-supervised session is not wake-capable.
            // Seam stays wake_capable in the session record (the
            // daemon uses it for DeferredToSeam eligibility); the
            // discover roster reports seam as not wake-capable.
            (m == WakeMode::On && !exited, a)
        };
        if tx
            .send(register_frame(
                &session_id,
                &committed_labels,
                cursor,
                wake_capable,
                &wake_adapter,
                joined_supervised,
            ))
            .await
            .is_err()
        {
            return; // receiver vanished with the unopened stream
        }
        let req = match crate::grpc::attach_bearer(
            Request::new(tokio_stream::wrappers::ReceiverStream::new(rx)),
            token.as_deref(),
        ) {
            Ok(req) => req,
            Err(status) => {
                eprintln!("braind shim: session stream auth metadata invalid: {status}");
                return;
            }
        };
        let mut inbound = match client.session(req).await {
            Ok(resp) => resp.into_inner(),
            Err(status) => {
                eprintln!("braind shim: session stream refused: {status}");
                if !backoff_wait!() {
                    return;
                }
                backoff_ms = (backoff_ms * 2).min(STREAM_BACKOFF_MAX_MS);
                continue;
            }
        };
        loop {
            let has_pending = !pending.is_empty();
            tokio::select! {
                frame = inbound.next() => match frame {
                    Some(Ok(frame)) => {
                        if handle_server_frame(frame, &buffer, cap, &wake, joined_supervised) {
                            // Reconnect: redeliver pending protected + retry worker pending.
                            {
                                let tx_opt = wake.worker_tx.lock().unwrap_or_else(|p| p.into_inner()).clone();
                                if let Some(wtx) = tx_opt {
                                    flush_pending_acks(&wake, &wtx);
                                    flush_pending_protected(&wake, &wtx);
                                    if wtx.try_send(WakeJob::RetryPending).is_err() {
                                        *wake.retry_pending.lock().unwrap_or_else(|p| p.into_inner()) = true;
                                    }
                                }
                            }
                            backoff_ms = STREAM_BACKOFF_START_MS;
                        }
                    }
                    Some(Err(status)) => {
                        eprintln!("braind shim: session stream ended: {status}");
                        break;
                    }
                    None => break,
                },
                outcome = wake_outcome_rx.recv(), if wake_outcome_open => match outcome {
                    Some(rec) => {
                        {
                            let mut o = wake.outcomes.lock().unwrap_or_else(|p| p.into_inner());
                            o.push_back(rec.clone());
                            while o.len() > 128 { o.pop_front(); }
                        }
                        pending.push_back(wake_outcome_frame(&rec));
                        // Worker freed a slot: flush recoverable protected pending.
                        let tx_opt = wake.worker_tx.lock().unwrap_or_else(|p| p.into_inner()).clone();
                        if let Some(wtx) = tx_opt {
                            flush_pending_acks(&wake, &wtx);
                            let retry = *wake.retry_pending.lock().unwrap_or_else(|p| p.into_inner());
                            if retry && wtx.try_send(WakeJob::RetryPending).is_ok() {
                                *wake.retry_pending.lock().unwrap_or_else(|p| p.into_inner()) = false;
                            }
                            flush_pending_protected(&wake, &wtx);
                        }
                    }
                    None => wake_outcome_open = false,
                },
                cmd = cmd_rx.recv() => match cmd {
                    Some(frame) => pending.push_back(frame),
                    None => return,
                },
                _ = tokio::time::sleep(std::time::Duration::from_millis(50)) => {
                    if let Some(wtx) = wake.worker_tx.lock().unwrap_or_else(|p| p.into_inner()).clone() {
                        flush_pending_acks(&wake, &wtx);
                        flush_pending_protected(&wake, &wtx);
                        let retry = *wake.retry_pending.lock().unwrap_or_else(|p| p.into_inner());
                        if retry && wtx.try_send(WakeJob::RetryPending).is_ok() {
                            *wake.retry_pending.lock().unwrap_or_else(|p| p.into_inner()) = false;
                        }
                    }
                    // A6: supervised exit is monitored separately
                    // from stream heartbeat — closing the stream
                    // stops daemon touches and roster wake_capable.
                    if wake.supervised_exit.lock().unwrap_or_else(|p| p.into_inner()).is_some() {
                        eprintln!("braind shim: supervised harness exited; closing session stream");
                        return;
                    }
                },
                permit = tx.reserve(), if has_pending => match permit {
                    Ok(permit) => permit.send(
                        pending.pop_front().expect("guarded by has_pending"),
                    ),
                    Err(_) => break,
                },
            }
        }
        if !backoff_wait!() {
            return;
        }
        backoff_ms = (backoff_ms * 2).min(STREAM_BACKOFF_MAX_MS);
    }
}

/// An ack-shaped bus-verb call the shim forwards on the stream.
enum BusForwarding {
    Ack {
        ids: Vec<String>,
        target: Option<String>,
        generation: Option<u64>,
    },
    Read(Vec<String>),
}

/// Parse the frozen ack surface from one tool call's arguments,
/// BEFORE dispatch: the `bus` verb (item 40/M1) names `event_ids`
/// under op `ack` (cursor-advancing) or `read_ack` (read only).
/// Any other shape — other tool, other op, missing/non-string
/// ids, an empty list — is not an ack and forwards nothing. This
/// parser is the shim's whole knowledge of the surface: it invents
/// no verb and no local ack syntax.
fn parse_bus_forwarding(name: &str, args: &Value) -> Option<BusForwarding> {
    if name != "bus" {
        return None;
    }
    let ids: Vec<String> = args
        .get("event_ids")?
        .as_array()?
        .iter()
        .map(|v| v.as_str().map(String::from))
        .collect::<Option<Vec<_>>>()?;
    if ids.is_empty() || ids.iter().any(|i| i.is_empty()) {
        return None;
    }
    match args.get("op")?.as_str()? {
        "ack" => Some(BusForwarding::Ack {
            ids,
            target: args
                .get("target")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(String::from),
            generation: args.get("generation").and_then(|v| v.as_u64()),
        }),
        "read_ack" => Some(BusForwarding::Read(ids)),
        _ => None,
    }
}

/// The labels an acknowledged agent attach committed, read from its
/// ack's `agent` object (the daemon's committed truth, never the
/// request): what a stream reconnect must resume (item 65 F6).
/// `None` when the ack carries no agent echo.
fn committed_labels(ack: &Value) -> Option<ShimLabels> {
    let agent = ack.get("agent")?.as_object()?;
    let label = |key: &str| {
        agent
            .get(key)
            .and_then(|v| v.as_str())
            .map(String::from)
            .filter(|v| !v.is_empty())
    };
    Some(ShimLabels {
        harness: label("harness"),
        model: label("model"),
        harness_session: label("harness_session"),
        cwd: label("cwd"),
        persona: label("persona"),
        role: label("role"),
        parent_agent_id: label("parent_agent_id"),
        subscriptions: Vec::new(),
    })
}

/// One shim process's client: a lazy channel, one minted session id,
/// and registration state for the agent-only Attach sent before the
/// first forwarded call.
pub struct ShimClient {
    addr: String,
    token: Option<String>,
    /// Home whose token file is read on demand while `token` is unset:
    /// a shim may start before the daemon has ever created it.
    token_home: Option<std::path::PathBuf>,
    retry_budget: std::time::Duration,
    session_id: String,
    labels: ShimLabels,
    client: Option<Client>,
    registered: bool,
    /// A FRESH session's launch subscription defaults still to apply
    /// (set by the registration ack's `restored: fresh`, cleared once
    /// the defaults attach lands).
    defaults_pending: bool,
    /// The registration the stream re-Registers with, kept equal to
    /// the daemon's last acknowledged agent attach.
    stream_labels: SharedLabels,
    /// The held relaunch claim (T2c): its flock is the one-live-bridge
    /// exclusion shared with `braind connect`. `None` for a claimless
    /// client ([`ShimClient::new`] / [`ShimClient::with_session_id`],
    /// used in-process) and for a collision-fresh shim, which must
    /// never overwrite the live owner's stored session.
    _claim: Option<crate::client::SessionClaim>,
    /// Loud expired-rebuild lines already printed to stderr (T4b),
    /// kept so callers and tests can observe the signal.
    expired_notices: Vec<String>,
    /// T3c stream state: the shared frame buffer, the command
    /// channel into the stream task, the task itself, and the
    /// local event-buffer capacity (mirrors the daemon's
    /// `[grpc] session_buffer_events`).
    stream_buffer: SharedStreamBuffer,
    stream_cmd: Option<mpsc::Sender<ClientFrame>>,
    stream_task: Option<tokio::task::JoinHandle<()>>,
    stream_cap: usize,
    // N3 wake
    wake_shared: SharedWake,
    wake_outcome_tx: mpsc::Sender<WakeOutcomeRecord>,
    wake_outcome_rx: Option<mpsc::Receiver<WakeOutcomeRecord>>,
    wake_mode: WakeMode,
    codex_program: String,
    muse_program: String,
    supervised_program: Option<String>,
    supervised_harness: Option<SupervisedHarness>,
    wake_timeout: std::time::Duration,
    wake_started: bool,
    joined_supervised: bool,
}

impl Drop for ShimClient {
    fn drop(&mut self) {
        self.wake_shared
            .shutdown
            .store(true, std::sync::atomic::Ordering::SeqCst);
        self.stream_cmd = None;
        if let Some(task) = self.stream_task.take() {
            task.abort();
        }
        // N3: reap the supervised harness FIRST (its stdin lock is
        // separate from the child lock, so a worker mid-write cannot
        // stall this), then stop the serialized worker WITHOUT a
        // blocking send: a full bounded channel with a slow adapter
        // must never block Drop — dropping the sender closes the
        // channel once stream-side clones are gone.
        if let Some(harness) = &self.supervised_harness {
            let mut g = harness.child.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(child) = g.as_mut() {
                let _ = child.kill();
                let _ = child.wait();
            }
            *g = None;
        }
        if let Some(tx) = self
            .wake_shared
            .worker_tx
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
        {
            let _ = tx.try_send(WakeJob::Shutdown);
        }
    }
}

/// One completed verb reply: the reassembled `result_json` bytes
/// (`content[0]` verbatim), its tool-refusal flag, and the T3c
/// terminal piggyback (`digest`/`agent_id`, empty = absent as
/// frozen — e.g. a daemon build predating item 33).
struct VerbReply {
    bytes: Vec<u8>,
    is_error: bool,
    digest: String,
    #[allow(dead_code)]
    // kept for parity with the envelope; agent-visible digests own the MCP edge
    agent_id: String,
}

impl ShimClient {
    /// A shim client for `addr` (`http://127.0.0.1:<port>`) with a
    /// freshly minted session id.
    pub fn new(addr: String, labels: ShimLabels) -> Self {
        Self::with_session_id(addr, labels, ulid::Ulid::new().to_string())
    }

    /// A shim client presenting an EXISTING session id — the resume
    /// seam parent-key relaunch (T2c) builds on, and how an
    /// expired-at-start registration is exercised: the daemon's
    /// ack then reports `restored: live|expired` for that id.
    pub fn with_session_id(addr: String, labels: ShimLabels, session_id: String) -> Self {
        let (wake_outcome_tx, wake_outcome_rx) = mpsc::channel(256);
        ShimClient {
            addr,
            token: None,
            token_home: None,
            retry_budget: RETRY_BUDGET,
            session_id,
            stream_labels: Arc::new(Mutex::new(ShimLabels {
                subscriptions: Vec::new(),
                ..labels.clone()
            })),
            labels,
            client: None,
            registered: false,
            defaults_pending: false,
            _claim: None,
            expired_notices: Vec::new(),
            stream_buffer: Arc::new(Mutex::new(StreamBuffer::default())),
            stream_cmd: None,
            stream_task: None,
            stream_cap: crate::config::DEFAULT_SESSION_BUFFER_EVENTS,
            wake_shared: Arc::new(WakeShared {
                mode: std::sync::Mutex::new(WakeMode::Off),
                adapter_name: std::sync::Mutex::new("seam".to_string()),
                worker_tx: std::sync::Mutex::new(None),
                pending_protected: std::sync::Mutex::new(VecDeque::new()),
                pending_acks: std::sync::Mutex::new(VecDeque::new()),
                retry_pending: std::sync::Mutex::new(false),
                dropped: Arc::new(Mutex::new(0)),
                outcomes: std::sync::Mutex::new(VecDeque::new()),
                supervised_exit: Arc::new(Mutex::new(None)),
                shutdown: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            }),
            wake_outcome_tx,
            wake_outcome_rx: Some(wake_outcome_rx),
            wake_mode: WakeMode::Off,
            codex_program: "codex".to_string(),
            muse_program: "muse".to_string(),
            supervised_program: None,
            supervised_harness: None,
            wake_timeout: std::time::Duration::from_secs(10),
            wake_started: false,
            joined_supervised: false,
        }
    }

    pub fn with_joined_supervised(mut self, joined: bool) -> Self {
        self.joined_supervised = joined;
        self
    }
    pub fn joined_supervised(&self) -> bool {
        self.joined_supervised
    }

    /// Seed the stream replay cursor (the opaque bytes a prior
    /// `Registered`/`Resync` handed back). Registration presents
    /// it at the next Register; the daemon validates it and
    /// answers `Resync` rather than skipping when it can no longer
    /// be honored.
    pub fn with_cursor(self, cursor: Vec<u8>) -> Self {
        stream_buffer_lock(&self.stream_buffer).cursor = cursor;
        self
    }

    /// Attach an optional bearer token (`<home>/token`) to every outgoing
    /// gRPC verb RPC and `Session` stream request. Validates the token format
    /// up front so a malformed token refuses loudly at startup.
    pub fn with_token(mut self, token: Option<String>) -> Result<Self, String> {
        if let Some(tok) = &token {
            crate::grpc::validate_bearer_token(tok)?;
        }
        self.token = token;
        Ok(self)
    }

    /// Override how long an unresolved call is re-sent before it is
    /// reported as outcome unknown.
    pub fn with_retry_budget(mut self, budget: std::time::Duration) -> Self {
        self.retry_budget = budget;
        self
    }

    /// Override the local event-buffer capacity; `braind shim`
    /// passes the home config's `[grpc] session_buffer_events` so
    /// the shim mirrors the daemon it will dial.
    pub fn with_stream_buffer_cap(mut self, cap: usize) -> Self {
        self.stream_cap = cap.max(1);
        self
    }

    pub fn with_wake_mode(mut self, mode: WakeMode) -> Self {
        self.wake_mode = mode;
        *self
            .wake_shared
            .mode
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = mode;
        self
    }
    pub fn with_codex_program(mut self, program: String) -> Self {
        self.codex_program = program;
        self
    }
    pub fn with_muse_program(mut self, program: String) -> Self {
        self.muse_program = program;
        self
    }
    pub fn with_supervised_program(mut self, program: String) -> Self {
        self.supervised_program = Some(program);
        self
    }
    pub fn with_wake_timeout(mut self, timeout: std::time::Duration) -> Self {
        self.wake_timeout = timeout;
        self
    }
    pub fn wake_outcomes(&self) -> Vec<WakeOutcomeRecord> {
        self.wake_shared
            .outcomes
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .cloned()
            .collect()
    }
    pub fn wake_dropped(&self) -> usize {
        *self
            .wake_shared
            .dropped
            .lock()
            .unwrap_or_else(|p| p.into_inner())
    }
    pub fn supervised_stdout(&self) -> Vec<String> {
        self.supervised_harness
            .as_ref()
            .map(|h| {
                h.stdout_lines
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .clone()
            })
            .unwrap_or_default()
    }
    pub fn supervised_exited(&self) -> Option<i32> {
        self.supervised_harness
            .as_ref()
            .and_then(|h| *h.exited.lock().unwrap_or_else(|p| p.into_inner()))
    }

    /// Eager opt-in registration (A5): register + stream + wake worker now,
    /// no first-tool-call dependency. One shared logical session.
    pub async fn start_eager_wake(&mut self) -> Result<(), String> {
        self.ensure_registered().await
    }

    fn ensure_wake_worker(&mut self) {
        if self.wake_started || self.wake_mode != WakeMode::On {
            return;
        }
        self.wake_started = true;
        let supervised = self.supervised_program.is_some();
        let kind = select_adapter(
            self.wake_mode,
            self.labels.harness.as_deref(),
            self.labels.harness_session.as_deref(),
            supervised,
        );
        *self
            .wake_shared
            .adapter_name
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = kind.as_str().to_string();
        let adapter: Box<dyn WakeAdapter> = match kind {
            AdapterKind::Codex => Box::new(CodexAdapter {
                program: self.codex_program.clone(),
                thread: self.labels.harness_session.clone().unwrap_or_default(),
                timeout: self.wake_timeout,
            }),
            AdapterKind::Muse => Box::new(MuseAdapter {
                program: self.muse_program.clone(),
                target: self.labels.harness_session.clone().unwrap_or_default(),
                timeout: self.wake_timeout,
            }),
            AdapterKind::StreamJson => {
                let program = self.supervised_program.clone().unwrap_or_default();
                match spawn_supervised(
                    &program,
                    self.labels.harness.as_deref().unwrap_or(""),
                    Some(self.session_id.as_str()),
                ) {
                    Ok(harness) => {
                        let child = harness.child.clone();
                        let harness_stdin = harness.stdin.clone();
                        // Share the harness exit Arc into WakeShared
                        // (polled copy: WakeShared may already be
                        // cloned by the stream task).
                        {
                            let shared_exit = self.wake_shared.supervised_exit.clone();
                            let exited = harness.exited.clone();
                            *shared_exit.lock().unwrap_or_else(|p| p.into_inner()) = None;
                            let weak = Arc::downgrade(&shared_exit);
                            std::thread::spawn(move || {
                                while let Some(shared) = weak.upgrade() {
                                    let v = *exited.lock().unwrap_or_else(|p| p.into_inner());
                                    if v.is_some() {
                                        *shared.lock().unwrap_or_else(|p| p.into_inner()) = v;
                                        break;
                                    }
                                    drop(shared);
                                    std::thread::sleep(std::time::Duration::from_millis(25));
                                }
                            });
                        }
                        self.supervised_harness = Some(harness);
                        Box::new(StreamJsonAdapter::new(
                            child,
                            harness_stdin,
                            self.labels.harness.clone().unwrap_or(program),
                        ))
                    }
                    Err(e) => {
                        eprintln!("braind shim: supervise spawn failed ({e}); seam-only");
                        Box::new(SeamAdapter)
                    }
                }
            }
            AdapterKind::Seam => {
                if matches!(self.labels.harness.as_deref(), Some("agy") | Some("claude")) {
                    eprintln!(
                        "braind shim: {} wake requires --supervise stream-json; seam-only",
                        self.labels.harness.as_deref().unwrap_or("")
                    );
                }
                Box::new(SeamAdapter)
            }
        };
        *self
            .wake_shared
            .adapter_name
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = adapter.name().to_string();
        let tx = spawn_worker(
            adapter,
            self.stream_cap,
            self.wake_outcome_tx.clone(),
            self.wake_shared.dropped.clone(),
            self.wake_shared.shutdown.clone(),
        );
        *self
            .wake_shared
            .worker_tx
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = Some(tx);
    }

    /// The unacked events the stream currently buffers, in arrival
    /// order (presentation state only — ack state is the daemon's).
    pub fn buffered_events(&self) -> Vec<BusEvent> {
        stream_buffer_lock(&self.stream_buffer)
            .events
            .iter()
            .cloned()
            .collect()
    }

    /// The agent id the stream's `Registered` reported, once known.
    pub fn stream_agent_id(&self) -> Option<String> {
        stream_buffer_lock(&self.stream_buffer).agent_id.clone()
    }

    /// The `braind shim` client (T2c): claim this process's item-20
    /// relaunch key under `home` and resume the session a previous
    /// bridge (shim OR connect) under the same (parent, slot) stored,
    /// so a killed shim's relaunch restores its own daemon-side
    /// attach state. A fresh claim mints a ULID and persists it
    /// BEFORE returning — before `initialize` can be answered — so
    /// no acknowledged work can land in an unpersisted session; a
    /// store failure refuses startup loudly instead. A second LIVE
    /// claim on the key starts fresh loudly and holds no claim, so
    /// it can never overwrite the owner's stored session. Stdout is
    /// the MCP protocol channel, so every notice goes to stderr. On
    /// resume the agent-only registration is re-sent before the
    /// first call (item-19 idempotent re-register); the old attach
    /// brains are NOT re-sent and the scope is NOT reset. An
    /// expired restore surfaces via the existing T4b notice at that
    /// registration ([`crate::client::expired_rebuild_notice`]).
    pub fn for_shim(
        home: &std::path::Path,
        addr: String,
        labels: ShimLabels,
    ) -> Result<Self, String> {
        let mut client = Self::claim_for_shim(home, addr, labels)?;
        client.token_home = Some(home.to_path_buf());
        Ok(client)
    }

    fn claim_for_shim(
        home: &std::path::Path,
        addr: String,
        labels: ShimLabels,
    ) -> Result<Self, String> {
        use crate::client::{claim_session, ClaimOutcome, RelaunchKey};
        // N3 supervised shared session: supervisor sets this for its child.
        if let Ok(sid) = std::env::var("BRAIND_SHIM_SESSION_ID") {
            let sid = sid.trim().to_string();
            if !sid.is_empty() {
                eprintln!("braind shim: joining supervised shared session {sid}");
                return Ok(Self::with_session_id(addr, labels, sid).with_joined_supervised(true));
            }
        }
        // No parent identity, no claim: a synthetic key would be
        // shared by unrelated parents and cross-restore a stranger's
        // session, so start fresh and say so (as `for_connect`).
        let Some(key) = RelaunchKey::current() else {
            eprintln!(
                "braind shim: parent identity unavailable (no readable parent pid/start \
                 time in /proc) — starting a fresh session without relaunch continuity; \
                 attach state will NOT be restored on relaunch"
            );
            return Ok(Self::new(addr, labels));
        };
        let slot = String::from_utf8_lossy(&key.slot).into_owned();
        match claim_session(home, &key)? {
            ClaimOutcome::Fresh(claim) => {
                let session_id = ulid::Ulid::new().to_string();
                claim
                    .persist(&session_id)
                    .map_err(|e| format!("cannot store session for relaunch: {e}"))?;
                let mut client = Self::with_session_id(addr, labels, session_id);
                client._claim = Some(claim);
                Ok(client)
            }
            ClaimOutcome::Resumed { session, claim } => {
                eprintln!(
                    "braind shim: resuming session {session} for slot {slot:?} (parent {})",
                    key.parent_pid
                );
                let mut client = Self::with_session_id(addr, labels, session);
                client._claim = Some(claim);
                Ok(client)
            }
            ClaimOutcome::Collision => {
                eprintln!(
                    "braind shim: slot {slot:?} under parent {} is already claimed by a live \
                     bridge — starting a fresh session; the live bridge's attach state will \
                     NOT be restored here (one live bridge per slot)",
                    key.parent_pid
                );
                Ok(Self::new(addr, labels))
            }
        }
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// The loud expired-rebuild lines printed so far (T4b): one if
    /// the startup registration ack reported `restored: expired`.
    pub fn expired_notices(&self) -> &[String] {
        &self.expired_notices
    }

    /// The unreachable-daemon message — word for word what
    /// `braind connect` reports for the same failure (item 65 F10),
    /// so a caller cannot tell the transports apart by their error.
    fn unreachable(&self, cause: impl std::fmt::Display) -> String {
        format!(
            "cannot reach the daemon at {} ({cause}): is braind running?",
            self.addr
        )
    }

    /// The channel, connected on first use: the daemon may be down
    /// when the harness spawns the shim, and locally answered methods
    /// must work regardless.
    async fn grpc_client(&mut self) -> Result<Client, String> {
        if self.token.is_none() {
            if let Some(home) = &self.token_home {
                self.token = crate::read_token(home)?;
            }
        }
        if let Some(c) = &self.client {
            return Ok(c.clone());
        }
        let c = connect(&self.addr)
            .await
            .map_err(|e| self.unreachable(transport_cause(&e)))?;
        self.client = Some(c.clone());
        Ok(c)
    }

    /// One logical verb call drained through [`collect`], under ONE
    /// freshly minted ULID `request_id` kept across every retry of
    /// THIS call (T2b): only an indeterminate outcome starts a re-send,
    /// bounded by the retry budget with backoff, and the daemon's
    /// durable receipt turns the re-send into a replay of the
    /// original result — never a second effect. A failed attempt
    /// drops the cached channel, so the next attempt (or call)
    /// reconnects from scratch and a daemon bounced mid-call is
    /// found again rather than wedging behind a dead connection.
    /// Once any attempt was indeterminate, no later failure says
    /// whether the call took effect, so the error reports the outcome
    /// as unknown. A completed reply — success or tool refusal —
    /// returns at once and is never retried.
    async fn call_verb(&mut self, verb: &str, args: Value) -> Result<VerbReply, String> {
        // Serialized ONCE: every attempt sends byte-identical
        // args_json under the same request_id.
        let args_json = args.to_string();
        let request_id = ulid::Ulid::new().to_string();
        let mut backoff = std::time::Duration::from_millis(RETRY_BACKOFF_MS);
        // Set by the first attempt that may have reached the daemon.
        let mut deadline: Option<tokio::time::Instant> = None;
        loop {
            let failure = match self.call_verb_inner(verb, &args_json, &request_id).await {
                Ok(reply) => return Ok(reply),
                Err(failure) => failure,
            };
            self.client = None;
            if failure.kind == Failed::Indeterminate && deadline.is_none() {
                deadline = Some(tokio::time::Instant::now() + self.retry_budget);
            }
            let Some(deadline) = deadline else {
                return Err(failure.message);
            };
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            if failure.kind == Failed::Refused || left.is_zero() {
                return Err(format!(
                    "{verb} outcome unknown: the call (request_id {request_id}) was sent to the \
                     daemon but its reply was lost, so it may or may not have taken effect — \
                     check before repeating it. Last attempt: {}",
                    failure.message
                ));
            }
            tokio::time::sleep(backoff.min(left)).await;
            backoff = (backoff * 2).min(std::time::Duration::from_millis(RETRY_BACKOFF_MAX_MS));
        }
    }

    async fn call_verb_inner(
        &mut self,
        verb: &str,
        args_json: &str,
        request_id: &str,
    ) -> Result<VerbReply, AttemptFailure> {
        // Connect happens BEFORE anything is sent: a refusal here
        // never reached the daemon.
        let mut client = self.grpc_client().await.map_err(|message| AttemptFailure {
            message,
            kind: Failed::Unsent,
        })?;
        let req = crate::grpc::attach_bearer(
            Request::new(VerbRequest {
                session_id: self.session_id.clone(),
                args_json: args_json.to_string(),
                request_id: request_id.to_string(),
            }),
            self.token.as_deref(),
        )
        .map_err(|s| AttemptFailure {
            message: format!("{verb} RPC failed: {s}"),
            kind: Failed::Unsent,
        })?;
        let resp = match verb {
            "attach" => client.attach(req).await,
            "detach" => client.detach(req).await,
            "discover" => client.discover(req).await,
            "delete" => client.delete(req).await,
            "think" => client.think(req).await,
            "learn" => client.learn(req).await,
            "relearn" => client.relearn(req).await,
            "forget" => client.forget(req).await,
            "plan" => client.plan(req).await,
            "state" => client.state(req).await,
            "query" => client.query(req).await,
            "bus" => client.bus(req).await,
            // Gated on VERBS membership by callers; refuse loudly
            // rather than guess an RPC if that ever drifts.
            other => {
                return Err(AttemptFailure {
                    message: format!("no verb RPC for tool {other:?}"),
                    kind: Failed::Unsent,
                })
            }
        }
        .map_err(|s| self.attempt_failure(verb, s))?;
        let (bytes, terminal) = collect(resp.into_inner())
            .await
            .map_err(|s| self.attempt_failure(verb, s))?;
        Ok(VerbReply {
            bytes,
            is_error: terminal.is_error,
            digest: terminal.digest,
            agent_id: terminal.agent_id,
        })
    }

    /// Classify one failed RPC. The daemon's aborted indeterminate
    /// refusal and a stream that broke without a valid terminal
    /// (transport loss, or `collect`'s data-loss on a gap) leave the
    /// outcome unknown — exactly what the same-`request_id` retry
    /// resolves. A failure to connect sent nothing. A determinate
    /// refusal (`already_exists`, `invalid_argument`, …) is final:
    /// re-sending could only repeat it.
    fn attempt_failure(&self, verb: &str, status: tonic::Status) -> AttemptFailure {
        use tonic::Code;
        let kind = match status.code() {
            Code::Aborted if status.message().contains("outcome indeterminate") => {
                Failed::Indeterminate
            }
            Code::Unavailable if never_connected(&status) => Failed::Unsent,
            Code::Unavailable | Code::DataLoss | Code::Unknown => Failed::Indeterminate,
            _ => Failed::Refused,
        };
        AttemptFailure {
            message: self.rpc_failure(verb, status),
            kind,
        }
    }

    /// A transport failure names the daemon as unreachable; any other
    /// status is the RPC's own refusal, named with its verb. Either
    /// way the cause is in the message — never a bare hang or a
    /// partial result.
    fn rpc_failure(&self, verb: &str, status: tonic::Status) -> String {
        use tonic::Code;
        match status.code() {
            Code::Unavailable => self.unreachable(status.message()),
            _ => format!("{verb} RPC failed: {status}"),
        }
    }

    /// One agent-only registration attach. A refusal — transport or
    /// `is_error` — is loud on stderr and fails the call that
    /// triggered it, so a shim is never silently unregistered. The
    /// caller-visible error is the cause itself (identical to what
    /// `braind connect` reports for the same failure, item 65 F10);
    /// the registration framing is stderr diagnostics only.
    async fn register(&mut self, with_subscriptions: bool) -> Result<Value, String> {
        let args = self.labels.registration_args(with_subscriptions);
        match self.call_verb("attach", args).await {
            Ok(reply) if reply.is_error => {
                let cause = format!(
                    "agent registration refused: {}",
                    String::from_utf8_lossy(&reply.bytes)
                );
                eprintln!("braind shim: {cause}");
                Err(cause)
            }
            Ok(reply) => serde_json::from_slice::<Value>(&reply.bytes).map_err(|e| {
                let cause = format!("malformed registration reply JSON: {e}");
                eprintln!("braind shim: {cause}");
                cause
            }),
            Err(e) => {
                eprintln!("braind shim: agent registration failed: {e}");
                Err(e)
            }
        }
    }

    /// Keep the stream's re-Register labels equal to the daemon's
    /// last ACKNOWLEDGED agent attach (item 65 F6): its ack echoes
    /// the committed labels, so a reconnect resumes them instead of
    /// re-sending the launch labels over a later persona/model change.
    fn absorb_committed_labels(&self, ack: &Value) {
        if let Some(committed) = committed_labels(ack) {
            *self.stream_labels.lock().unwrap_or_else(|p| p.into_inner()) = committed;
        }
    }

    /// The agent-only registration, sent once (on success) before the
    /// first forwarded call. An ack reporting `restored: expired`
    /// (T4b) is loud on stderr here — before the triggering
    /// `tools/call` is served — and nothing is auto-reattached: the
    /// daemon deliberately cleared the scope. The launch subscription
    /// defaults are applied only when the ack reports `restored:
    /// fresh` (a second agent attach, retried until it lands): a
    /// resumed session keeps the set it already committed, so a
    /// relaunch never overwrites a durable subscription change.
    async fn ensure_registered(&mut self) -> Result<(), String> {
        if self.joined_supervised {
            // Joined child shim: supervisor already registered this
            // session. An attach here would overwrite supervisor
            // labels/role/wake fields, so only open the stream
            // (daemon preserves supervisor fields for joined), and
            // never spawn a wake worker of its own.
            if !self.registered {
                self.registered = true;
                self.defaults_pending = false;
                self.ensure_stream();
            }
            return Ok(());
        }
        if !self.registered {
            let ack = self.register(false).await?;
            if let Some(notice) = crate::client::expired_rebuild_notice(&self.session_id, &ack) {
                eprintln!("braind shim: {notice}");
                self.expired_notices.push(notice);
            }
            self.absorb_committed_labels(&ack);
            // Launch defaults apply only when the committed session
            // has no subscriptions yet: a fresh cross-parent claim
            // inherits the role backlog in Call 1, and sending the
            // defaults in Call 2 would overwrite it.
            let committed_subs_empty = ack
                .pointer("/agent/subscriptions")
                .and_then(|v| v.as_array())
                .is_none_or(|a| a.is_empty());
            self.defaults_pending = !self.labels.subscriptions.is_empty()
                && committed_subs_empty
                && ack.pointer("/agent/restored").and_then(|v| v.as_str()) == Some("fresh");
            self.registered = true;
        }
        if self.defaults_pending {
            let ack = self.register(true).await?;
            self.absorb_committed_labels(&ack);
            self.defaults_pending = false;
        }
        // Registration proven: hold the Session stream from here on
        // (its Register resumes this committed registration; a down
        // daemon never gets this far, so the stream task never spins
        // against nothing).
        self.ensure_wake_worker();
        self.ensure_stream();
        Ok(())
    }

    /// Spawn the stream task once (or again after it ended — it
    /// ends only when this client drops its sender, so in practice
    /// once per client). Commands queued before the daemon answers
    /// Register flush right after it.
    fn ensure_stream(&mut self) {
        if self.stream_task.as_ref().is_some_and(|t| !t.is_finished()) {
            return;
        }
        let (tx, rx) = mpsc::channel::<ClientFrame>(64);
        self.stream_cmd = Some(tx);
        let wake_rx = self
            .wake_outcome_rx
            .take()
            .unwrap_or_else(|| mpsc::channel(1).1);
        self.stream_task = Some(tokio::spawn(stream_loop(
            self.addr.clone(),
            self.token.clone(),
            self.session_id.clone(),
            self.stream_labels.clone(),
            self.stream_buffer.clone(),
            rx,
            self.stream_cap,
            self.wake_shared.clone(),
            wake_rx,
            self.joined_supervised,
        )));
    }

    /// Queue one frame onto the held stream. Best-effort by design:
    /// the daemon validates every frame (an unlawful ack refuses
    /// in-stream), and a dead task simply means the next successful
    /// registration reopens the stream — never a fabricated send.
    async fn send_stream_frame(&mut self, frame: ClientFrame) {
        if let Some(tx) = &self.stream_cmd {
            if tx.send(frame).await.is_err() {
                eprintln!("braind shim: session stream task is gone; frame not sent");
                self.stream_cmd = None;
            }
        }
    }

    /// Settle one bus-surface acknowledgement the `bus` verb RPC
    /// CONFIRMED (item 65 F4: the verb's result is the one authority —
    /// a refused ack is never forwarded and never touches the local
    /// buffer). An ack then settles the local buffer (those previews
    /// are presented and done) and mirrors onto the stream as an
    /// idempotent Ack frame; a read leaves events buffered — read is
    /// not ack and they stay replayable.
    async fn forward_bus(&mut self, forwarding: BusForwarding) {
        match forwarding {
            BusForwarding::Ack {
                ids,
                target,
                generation,
            } => {
                // Filter local buffers by the full logical identity:
                // a targeted group ack removes only that group copy;
                // a legacy ack removes only broadcast copies — the
                // other obligation stays buffered (A9).
                let matches_ack = |e: &BusEvent| {
                    if !ids.contains(&e.event_id) {
                        return false;
                    }
                    match &target {
                        Some(t) => {
                            e.settlement_target.as_deref() == Some(t.as_str())
                                && (generation.is_none() || e.generation == generation)
                        }
                        None => e
                            .settlement_target
                            .as_deref()
                            .is_none_or(|t| t.starts_with("broadcast:")),
                    }
                };
                // Acked protected events never re-inject on reconnect.
                self.wake_shared
                    .pending_protected
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .retain(|e| !matches_ack(e));
                if let Some(tx) = self
                    .wake_shared
                    .worker_tx
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .clone()
                {
                    submit_pending_ack(
                        &self.wake_shared,
                        &tx,
                        ids.clone(),
                        target.clone(),
                        generation,
                    );
                }
                {
                    let mut b = stream_buffer_lock(&self.stream_buffer);
                    b.events.retain(|e| !matches_ack(e));
                    // The daemon checkpoint is about to move past
                    // our stored cursor copy (an at-or-behind cursor
                    // is lawful but replays as redelivery): drop the
                    // copy so the next Register falls back to the
                    // durable checkpoint instead of re-presenting
                    // events the agent just acked. A refused ack is
                    // equally safe — the checkpoint is the truth
                    // either way.
                    b.cursor.clear();
                }
                // Mirror onto the stream with the full targeted
                // identity wired through: settlement_target and
                // assignment_generation settle the group checkpoint
                // on the daemon (idempotent with the verb RPC).
                self.send_stream_frame(ClientFrame {
                    frame: Some(client_frame::Frame::Ack(AckFrame {
                        event_ids: ids,
                        settlement_target: target.clone().unwrap_or_default(),
                        assignment_generation: generation.unwrap_or(0),
                    })),
                })
                .await;
            }
            BusForwarding::Read(ids) => {
                self.send_stream_frame(ClientFrame {
                    frame: Some(client_frame::Frame::Read(ReadFrame { event_ids: ids })),
                })
                .await;
            }
        }
    }

    /// The digest for the reply about to be written, or `None`
    /// (absent digest, NO `content[1]`). Source order is the one
    /// definition: the daemon-rendered terminal digest verbatim
    /// when it rode this reply, stream notices appended after it;
    /// otherwise the same rendering over the locally buffered
    /// frames. Notices (resync/error/gap) are presented once here
    /// (they are also printed to stderr when heard; the EVENTS
    /// they describe stay unacked until the agent acks).
    fn compose_digest(&mut self, terminal_digest: &str) -> Option<String> {
        let (events, gaps, resyncs, errors, evicted) = {
            let mut b = stream_buffer_lock(&self.stream_buffer);
            let evicted = std::mem::take(&mut b.evicted);
            (
                b.events.iter().cloned().collect::<Vec<_>>(),
                b.gaps.drain(..).collect::<Vec<_>>(),
                std::mem::take(&mut b.resyncs),
                std::mem::take(&mut b.errors),
                evicted,
            )
        };
        if !terminal_digest.trim().is_empty() {
            return Some(compose_terminal_digest(
                terminal_digest,
                &gaps,
                &resyncs,
                &errors,
                evicted,
            ));
        }
        let rendered = render_stream_digest(&events, &gaps, &resyncs, &errors, evicted);
        (!rendered.is_empty()).then_some(rendered)
    }

    async fn call_tool(&mut self, id: Value, msg: &Value) -> Result<Value, String> {
        let name = msg
            .pointer("/params/name")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let args = msg
            .pointer("/params/arguments")
            .cloned()
            .unwrap_or_else(|| json!({}));
        // The ack surface is parsed BEFORE dispatch (the call's own
        // arguments name the ids) but settled only AFTER the `bus`
        // verb RPC confirms it (item 65 F4).
        let forwarding = parse_bus_forwarding(name, &args);
        if !VERBS.contains(&name) {
            // No RPC exists for an unknown tool: synthesize the
            // dispatch refusal verbatim (`tools::dispatch_at`), as the
            // `isError` result the daemon would have returned. Like
            // dispatch it does not touch the session, but like the
            // HTTP edge it carries the pending digest (item 65 F11):
            // the stream's, once this shim is registered — an
            // unregistered shim has no agent and no inbox, exactly
            // the session the HTTP edge declines to digest.
            let refusal = json!({ "error": format!("unknown tool {name:?}") }).to_string();
            let digest = if self.registered {
                self.compose_digest("")
            } else {
                None
            };
            return Ok(tool_result_with_digest(id, refusal, true, digest));
        }
        self.ensure_registered().await?;
        let reply = self.call_verb(name, args).await?;
        if !reply.is_error {
            if let Some(forwarding) = forwarding {
                self.forward_bus(forwarding).await;
            }
            // An agent attach's ack is the committed registration the
            // stream must resume on reconnect (item 65 F6).
            if name == "attach" {
                if let Ok(ack) = serde_json::from_slice::<Value>(&reply.bytes) {
                    self.absorb_committed_labels(&ack);
                }
            }
        }
        let digest = self.compose_digest(&reply.digest);
        let text = String::from_utf8(reply.bytes)
            .map_err(|e| format!("{name} reply was not UTF-8: {e}"))?;
        Ok(tool_result_with_digest(id, text, reply.is_error, digest))
    }

    /// Answer one JSON-RPC message: `Ok(None)` for a notification
    /// (never executed, never replied to — as over `/mcp`, where it
    /// draws a bare 202), `Ok(Some(reply))` for a request or a message
    /// that is neither (refused, as over `/mcp`), `Err` when
    /// the daemon could not answer a `tools/call` (the caller in
    /// [`shim`] renders it as a JSON-RPC error for a request).
    pub async fn forward(&mut self, msg: &Value) -> Result<Option<Value>, String> {
        if let Some(refusal) = crate::mcp::refuse_malformed(msg) {
            return Ok(Some(refusal));
        }
        let Some(id) = msg.get("id").cloned() else {
            return Ok(None);
        };
        let method = msg.get("method").and_then(|m| m.as_str()).unwrap_or("");
        let reply = match method {
            "initialize" => {
                let client_version = msg
                    .pointer("/params/protocolVersion")
                    .and_then(|v| v.as_str())
                    .unwrap_or("2025-03-26");
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "protocolVersion": client_version,
                        "capabilities": { "tools": {} },
                        "serverInfo": { "name": "braind", "version": env!("CARGO_PKG_VERSION") },
                        "instructions": tools::MCP_SERVER_INSTRUCTIONS,
                    }
                })
            }
            "ping" => json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
            "tools/list" => {
                json!({ "jsonrpc": "2.0", "id": id, "result": { "tools": tools::schemas() } })
            }
            "tools/call" => self.call_tool(id, msg).await?,
            other => rpc_error(id, -32601, &format!("unknown method {other:?}")),
        };
        Ok(Some(reply))
    }
}

/// Relay newline-delimited JSON-RPC from `input` through the shim to
/// `output`, one message at a time until `input` closes — the
/// bridge's loop, with the MCP edge owned locally: a line that does
/// not parse is a `-32700`, a request the daemon cannot answer is a
/// `-32000` naming the cause, a failed notification is stderr. The
/// process neither hangs nor exits on a down daemon.
pub async fn shim<R, W>(client: &mut ShimClient, input: R, mut output: W) -> std::io::Result<()>
where
    R: AsyncBufRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut lines = input.lines();
    loop {
        // Poll stdin so a supervised exit ends the loop even when
        // stdin is held open and idle.
        let line =
            match tokio::time::timeout(std::time::Duration::from_millis(100), lines.next_line())
                .await
            {
                Err(_) => {
                    if client.supervised_exited().is_some() {
                        eprintln!("braind shim: supervised harness exited; ending shim loop");
                        break;
                    }
                    continue;
                }
                Ok(Ok(Some(line))) => line,
                Ok(Ok(None)) => break,
                Ok(Err(e)) => return Err(e),
            };
        if client.supervised_exited().is_some() {
            eprintln!("braind shim: supervised harness exited; ending shim loop");
            break;
        }
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Err(e) => Some(rpc_error(Value::Null, -32700, &format!("parse error: {e}"))),
            Ok(msg) => match client.forward(&msg).await {
                Ok(reply) => reply,
                Err(e) => match msg.get("id") {
                    Some(id) => Some(rpc_error(id.clone(), -32000, &format!("braind: {e}"))),
                    None => {
                        eprintln!("braind shim: {e}");
                        None
                    }
                },
            },
        };
        if let Some(reply) = reply {
            output.write_all(format!("{reply}\n").as_bytes()).await?;
            output.flush().await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bus::EventPreview;

    fn test_event(id: &str, class: EventClass) -> BusEvent {
        BusEvent {
            incarnation: None,
            delivery_id: None,
            settlement_target: None,
            generation: None,
            sender_agent_id: None,
            wake_eligible: false,
            event_id: id.to_string(),
            class,
            tag: "space/a".to_string(),
            preview: EventPreview::new("body"),
            follow_ref: format!("space/a:events:{id}"),
            at: "2026-11-27T00:00:00Z".into(),
        }
    }

    /// The frozen ack surface, exactly: only `bus` + op
    /// ack/read_ack + a non-empty string `event_ids` list forwards.
    #[test]
    fn bus_forwarding_parses_only_the_frozen_ack_surface() {
        let ack = json!({ "op": "ack", "event_ids": ["e1", "e2"] });
        assert!(matches!(
            parse_bus_forwarding("bus", &ack),
            Some(BusForwarding::Ack { ids, target: None, generation: None }) if ids == ["e1", "e2"]
        ));
        let targeted =
            json!({ "op": "ack", "event_ids": ["e1"], "target": "group:workers", "generation": 3 });
        assert!(matches!(
            parse_bus_forwarding("bus", &targeted),
            Some(BusForwarding::Ack { ids, target: Some(t), generation: Some(3) })
                if ids == ["e1"] && t == "group:workers"
        ));
        let read = json!({ "op": "read_ack", "event_ids": ["e2"] });
        assert!(matches!(
            parse_bus_forwarding("bus", &read),
            Some(BusForwarding::Read(ids)) if ids == ["e2"]
        ));
        for (name, args) in [
            ("think", ack.clone()),
            ("bus", json!({ "op": "inbox", "event_ids": ["e1"] })),
            ("bus", json!({ "op": "ack" })),
            ("bus", json!({ "op": "ack", "event_ids": [] })),
            ("bus", json!({ "op": "ack", "event_ids": [""] })),
            ("bus", json!({ "op": "ack", "event_ids": [7] })),
            ("bus", json!({ "event_ids": ["e1"] })),
        ] {
            assert!(
                parse_bus_forwarding(name, &args).is_none(),
                "no forwarding for {name} {args}"
            );
        }
    }

    #[test]
    fn drop_never_blocks_on_full_wake_channel() {
        // F3 Drop-deadlock regression: a full bounded channel with a
        // slow adapter must not block Drop (non-blocking shutdown +
        // shutdown flag checked before each queued job).
        let dir = tempfile::tempdir().unwrap();
        let prog = dir.path().join("slow-codex");
        std::fs::write(&prog, "#!/bin/sh\nsleep 5\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&prog, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let client = ShimClient::with_session_id(
            "http://127.0.0.1:1".into(),
            ShimLabels::default(),
            "drop-sess".into(),
        )
        .with_wake_mode(WakeMode::On);
        let tx = spawn_worker(
            Box::new(CodexAdapter {
                program: prog.to_string_lossy().into_owned(),
                thread: "t".into(),
                timeout: std::time::Duration::from_secs(10),
            }),
            1,
            client.wake_outcome_tx.clone(),
            client.wake_shared.dropped.clone(),
            client.wake_shared.shutdown.clone(),
        );
        // Fill the single slot (worker is busy on job 1 for ~5s).
        let ev = test_event("b1", EventClass::Blocker);
        let _ = tx.try_send(WakeJob::Event(Box::new(ev.clone())));
        let _ = tx.try_send(WakeJob::Event(Box::new(ev)));
        *client
            .wake_shared
            .worker_tx
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = Some(tx);
        let started = std::time::Instant::now();
        drop(client);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "Drop blocked for {:?} on a full wake channel",
            started.elapsed()
        );
    }

    #[test]
    fn pending_protected_is_bounded_and_deduped() {
        let wake = WakeShared::default();
        push_pending_protected(&wake, test_event("b1", EventClass::Blocker), 2);
        push_pending_protected(&wake, test_event("b1", EventClass::Blocker), 2);
        push_pending_protected(&wake, test_event("b2", EventClass::Blocker), 2);
        push_pending_protected(&wake, test_event("b3", EventClass::Blocker), 2);
        let q = wake.pending_protected.lock().unwrap();
        let ids: Vec<&str> = q.iter().map(|e| e.event_id.as_str()).collect();
        assert_eq!(ids, ["b2", "b3"], "dedupe + oldest evicted at cap: {ids:?}");
        drop(q);
        assert_eq!(*wake.dropped.lock().unwrap(), 1);
    }

    #[test]
    fn pending_ack_survives_full_worker_channel() {
        // Bounded-channel ack-loss: a full channel retains the ack
        // in shared state and flush delivers it exactly once.
        let (tx, rx) = std::sync::mpsc::sync_channel::<WakeJob>(1);
        tx.try_send(WakeJob::RetryPending).unwrap(); // fill the only slot
        let wake = WakeShared::default();
        submit_pending_ack(
            &wake,
            &tx,
            vec!["e1".into()],
            Some("broadcast:a".into()),
            None,
        );
        assert_eq!(
            wake.pending_acks.lock().unwrap().len(),
            1,
            "ack retained, not dropped"
        );
        let _ = rx.recv().unwrap(); // free the slot
        flush_pending_acks(&wake, &tx);
        assert!(wake.pending_acks.lock().unwrap().is_empty());
        match rx.recv().unwrap() {
            WakeJob::AckedIdentity { ids, target, .. } => {
                assert_eq!(ids, ["e1"]);
                assert_eq!(target.as_deref(), Some("broadcast:a"));
            }
            _ => panic!("expected AckedIdentity"),
        }
    }

    #[test]
    fn joined_stream_frames_never_queue_pending_protected() {
        use crate::grpc::pb::server_frame;
        use crate::grpc::{EventFrame, ServerFrame};
        let wake = Arc::new(WakeShared {
            mode: std::sync::Mutex::new(WakeMode::On),
            ..WakeShared::default()
        });
        let buffer: SharedStreamBuffer = Arc::new(Mutex::new(StreamBuffer::default()));
        let frame = ServerFrame {
            frame: Some(server_frame::Frame::Event(EventFrame {
                event_id: "b1".into(),
                class: crate::grpc::pb::EventClass::Blocker as i32,
                tag: "space/a".into(),
                preview: "x".into(),
                preview_truncated: false,
                follow_ref: "space/a:events:b1".into(),
                at: "2026-12-12T00:00:00Z".into(),
                source_incarnation: "inc1".into(),
                delivery_id: "inc1:b1".into(),
                settlement_target: "broadcast:a".into(),
                assignment_generation: 0,
                wake_eligible: true,
            })),
        };
        handle_server_frame(frame.clone(), &buffer, 4, &wake, true);
        assert!(
            wake.pending_protected.lock().unwrap().is_empty(),
            "joined child must not accumulate pending_protected"
        );
        handle_server_frame(frame, &buffer, 4, &wake, false);
        assert_eq!(
            wake.pending_protected.lock().unwrap().len(),
            1,
            "non-joined protected overflow is retained (bounded)"
        );
    }

    /// Bounded buffer: per-id dedupe on redelivery, droppable-first
    /// eviction, evictions counted (loud in the fallback digest).
    #[test]
    fn stream_buffer_is_bounded_deduped_and_counts_evictions() {
        let mut b = StreamBuffer::default();
        b.push_event(test_event("b1", EventClass::Blocker), 2);
        b.push_event(test_event("c1", EventClass::Chat), 2);
        b.push_event(test_event("c1", EventClass::Chat), 2); // redelivery
        assert_eq!(b.events.len(), 2);
        assert_eq!(b.evicted, 0);
        b.push_event(test_event("c2", EventClass::Chat), 2);
        let ids: Vec<&str> = b.events.iter().map(|e| e.event_id.as_str()).collect();
        assert_eq!(ids, ["b1", "c2"], "oldest droppable evicts first");
        assert_eq!(b.evicted, 1);
    }

    /// content[1] exists only with a non-empty digest; content[0]
    /// is always the result text alone.
    #[test]
    fn digest_rides_content1_only_when_present() {
        let bare = tool_result_with_digest(json!(1), "body".into(), false, None);
        assert_eq!(bare["result"]["content"].as_array().unwrap().len(), 1);
        let blank = tool_result_with_digest(json!(1), "body".into(), false, Some(String::new()));
        assert_eq!(blank["result"]["content"].as_array().unwrap().len(), 1);
        let with = tool_result_with_digest(
            json!(1),
            "body".into(),
            false,
            Some("braind-digest: 1 unacked".into()),
        );
        let content = with["result"]["content"].as_array().unwrap();
        assert_eq!(content.len(), 2);
        assert_eq!(content[0]["text"], "body");
        assert_eq!(content[1]["type"], "text");
        assert_eq!(content[1]["text"], "braind-digest: 1 unacked");
    }

    /// Item 66 F3 at the shim seam: the daemon-rendered terminal digest
    /// plus a buffered 20-id coalescing gap and a resync are composed
    /// under ONE envelope budget, and the notices-only reply is bounded
    /// too (the final composition, not the daemon's own clamp, is what
    /// the agent reads).
    #[test]
    fn compose_digest_applies_one_budget_to_terminal_plus_gap() {
        use crate::bus::{BusDigest, ENVELOPE_TOKEN_BUDGET};
        let est = brain_core::chunk::est_tokens;
        let ids: Vec<String> = (0..20)
            .map(|i| format!("01M8ZV9YBREAW194XVN9K{i:05}"))
            .collect();
        let gap = BusDigest::new(vec![(EventClass::Chat, 40)], ids, true).unwrap();
        let terminal = "braind-digest: 1 unacked (owner_question=1)\n\
             - owner_question tag=space event_id=q1 ref=space:events:q1 preview=\"owner, decide?\"";
        let mut client = ShimClient::with_session_id(
            "http://127.0.0.1:1".into(),
            ShimLabels::default(),
            "budget-sess".into(),
        );
        {
            let mut b = client.stream_buffer.lock().unwrap();
            b.gaps.push_back(gap.clone());
            b.resyncs.push("cursor pre-window".into());
        }
        let out = client.compose_digest(terminal).expect("digest");
        assert!(
            est(&out) <= ENVELOPE_TOKEN_BUDGET,
            "{} tok over the envelope budget:\n{out}",
            est(&out)
        );
        assert!(
            out.contains("RESYNC REQUIRED") && out.contains("coalesced"),
            "{out}"
        );
        assert!(out.contains("event_id=q1"), "whole event line kept: {out}");

        // Notices-only reply (no terminal digest, no buffered events).
        {
            let mut b = client.stream_buffer.lock().unwrap();
            b.gaps.push_back(gap.clone());
            b.gaps.push_back(gap);
            b.resyncs.push("r".repeat(300));
            b.errors.push("e".repeat(300));
        }
        let out = client.compose_digest("").expect("notices-only digest");
        assert!(
            est(&out) <= ENVELOPE_TOKEN_BUDGET,
            "{} tok over the envelope budget:\n{out}",
            est(&out)
        );
        assert!(out.contains("RESYNC REQUIRED"), "{out}");
    }

    /// Compose order: terminal digest verbatim first, else the
    /// buffered rendering; notices present once, events never
    /// drained by presentation.
    #[test]
    fn compose_digest_prefers_terminal_and_presents_notices_once() {
        let mut client = ShimClient::with_session_id(
            "http://127.0.0.1:1".into(),
            ShimLabels::default(),
            "compose-sess".into(),
        );
        assert_eq!(client.compose_digest(""), None);

        client
            .stream_buffer
            .lock()
            .unwrap()
            .push_event(test_event("e1", EventClass::Chat), 16);
        let fallback = client.compose_digest("").expect("buffered digest");
        assert!(fallback.starts_with("braind-digest:"), "{fallback}");
        assert!(fallback.contains("event_id=e1"), "{fallback}");
        // Not drained: a second reply before any ack repeats it.
        assert_eq!(
            client.compose_digest("").as_deref(),
            Some(fallback.as_str())
        );

        client
            .stream_buffer
            .lock()
            .unwrap()
            .resyncs
            .push("cursor pre-window".into());
        let with_notice = client
            .compose_digest("braind-digest: 1 unacked (chat=1)")
            .expect("terminal digest wins");
        assert!(
            with_notice.starts_with("braind-digest: 1 unacked (chat=1)\n"),
            "{with_notice}"
        );
        assert!(with_notice.contains("RESYNC REQUIRED"), "{with_notice}");
        // The notice presented once; the event is STILL unacked.
        let next = client
            .compose_digest("braind-digest: 1 unacked (chat=1)")
            .unwrap();
        assert!(!next.contains("RESYNC REQUIRED"), "{next}");
        assert_eq!(client.buffered_events().len(), 1);
    }
}
