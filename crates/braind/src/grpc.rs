//! T1 (plan/braind-next item 5): the tonic `braind.v1` front-end —
//! fourteen server-streaming verb RPCs driving [`crate::tools::dispatch`],
//! the exact seam `mcp.rs` drives, so no verb handler changes. Dual-
//! served beside `/mcp` in ONE `braind serve` process (see `main.rs`);
//! one process remains the host's only writer. Feature-gated (`grpc`,
//! on by default): a build without the feature is the pre-T1 daemon,
//! and an old config with no `[grpc]` section dual-serves only in a
//! grpc build (see [`crate::config::GrpcConfig`]). The listener
//! requires the home's bearer token on every RPC.
//!
//! Wire shape: every reply streams [`ReplyChunk`]s whose `data`
//! concatenates (in `seq` order) to the complete `result_json` — the
//! same bytes `/mcp` returns. A typical reply is one chunk; an
//! oversized reply splits at the configurable frame budget and is
//! never truncated. Only the final chunk carries the
//! [`TerminalEnvelope`]; a stream ending without one is no result
//! (mid-stream failure), never a partial success.
//!
//! T3a (item 23) adds — additively, same service — the bidi
//! `Session` stream's frame types and their [`crate::bus`] mapping;
//! the daemon stream service behind the RPC is
//! [`crate::session_stream`] (T3b, item 30).

use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use brain_store::{ReceiptClaim, StoreError};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio_stream::Stream;
use tonic::{Response, Status};

use crate::config::{bind_first, validate_loopback};
use crate::state::AppState;
use crate::tools;

#[allow(clippy::double_must_use)]
pub mod pb {
    include!(concat!(env!("OUT_DIR"), "/braind.v1.rs"));
}

pub use pb::{ReplyChunk, TerminalEnvelope, VerbRequest};
pub use tonic::{Code, Request};

// T3a Session-stream wire types (generated; re-exported so T3b/T3c
// name one surface). The enum is `WireEventClass` here so it can
// never be confused with the domain `bus::EventClass`.
pub use pb::{
    AckFrame, ClassCount, ClientFrame, DigestFrame, ErrorFrame, EventFrame, HeartbeatFrame,
    ReadFrame, RegisterFrame, RegisteredFrame, ResyncFrame, ServerFrame, SubscribeFrame,
    UnsubscribeFrame, WakeOutcomeFrame,
};
pub use pb::{
    EventClass as WireEventClass, FrameErrorCode as WireFrameErrorCode,
    RestoreStatus as WireRestoreStatus, WakeOutcomeKind as WireWakeOutcomeKind,
};

use crate::bus::{BusDigest, BusError, BusEvent, EventClass, EventPreview};
use crate::state::RestoreStatus;

/// Map a wire class onto the closed domain list. UNSPECIFIED and
/// unknown values refuse (`bus::BusError::UnknownClass`) — never a
/// default `chat`.
pub fn event_class_from_wire(class: WireEventClass) -> Result<EventClass, BusError> {
    EventClass::from_wire_value(class as i32)
}

/// The wire class for a domain class.
pub fn event_class_to_wire(class: EventClass) -> WireEventClass {
    WireEventClass::try_from(class.to_wire_value())
        .expect("domain EventClass values are the wire enum's values 1..=6")
}

/// Registry restore state -> wire (NeverSeen=fresh, Expired=
/// expired_rebuild; see item 30's Register mapping).
pub fn restore_status_to_wire(status: RestoreStatus) -> WireRestoreStatus {
    match status {
        RestoreStatus::NeverSeen => WireRestoreStatus::Fresh,
        RestoreStatus::Live => WireRestoreStatus::Live,
        RestoreStatus::Expired => WireRestoreStatus::ExpiredRebuild,
    }
}

/// The one own-row check, shared by both wire directions:
/// `event_id` must be present and `follow_ref` must parse as THIS
/// event's own row pointer `<brain>:events:<event_id>` (the one
/// pointer grammar, `brain_core::Pointer`).
fn validate_own_row_ref(event_id: &str, follow_ref: &str) -> Result<(), BusError> {
    if event_id.is_empty() {
        return Err(BusError::MissingEventId);
    }
    match brain_core::Pointer::parse(follow_ref) {
        Ok(brain_core::Pointer::Row {
            collection, key, ..
        }) if collection == "events" && key == event_id => Ok(()),
        _ => Err(BusError::InvalidFollowRef(follow_ref.to_string())),
    }
}

/// One domain event as its `ServerFrame::Event` (preview already
/// bounded by the `bus::EventPreview` type invariant; the payload
/// rides `follow_ref`). Fallible: the encoder runs the same
/// own-row check as the decoder ([`validate_own_row_ref`]), so a
/// producer can never emit an event whose `follow_ref` the
/// receiving side would refuse — a mismatched reference is
/// stopped here, before delivery.
pub fn bus_event_frame(event: &BusEvent) -> Result<ServerFrame, BusError> {
    validate_own_row_ref(&event.event_id, &event.follow_ref)?;
    Ok(ServerFrame {
        frame: Some(pb::server_frame::Frame::Event(EventFrame {
            event_id: event.event_id.clone(),
            class: event_class_to_wire(event.class) as i32,
            tag: event.tag.clone(),
            preview: event.preview.text().to_string(),
            preview_truncated: event.preview.truncated(),
            follow_ref: event.follow_ref.clone(),
            at: event.at.clone(),
            source_incarnation: event.incarnation.clone().unwrap_or_default(),
            delivery_id: event.computed_delivery_id().unwrap_or_default(),
            settlement_target: event.settlement_target.clone().unwrap_or_default(),
            assignment_generation: event.generation.unwrap_or(0),
            wake_eligible: event.wake_eligible,
        })),
    })
}

/// A wire `EventFrame` back to the domain event — the checked
/// boundary. An unspecified/unknown class refuses; `event_id`
/// must be present; the preview must fit the cap
/// ([`EventPreview::from_wire`]); and `follow_ref` must parse as
/// THIS event's own row pointer `<brain>:events:<event_id>` (the
/// one pointer grammar, `brain_core::Pointer`) — an absent or
/// unrelated ref would strand the payload, so it refuses.
pub fn bus_event_from_frame(frame: &EventFrame) -> Result<BusEvent, BusError> {
    let class =
        WireEventClass::try_from(frame.class).map_err(|_| BusError::UnknownClass(frame.class))?;
    if frame.event_id.is_empty() {
        return Err(BusError::MissingEventId);
    }
    let preview = EventPreview::from_wire(frame.preview.clone(), frame.preview_truncated)?;
    validate_own_row_ref(&frame.event_id, &frame.follow_ref)?;
    Ok(BusEvent {
        event_id: frame.event_id.clone(),
        class: event_class_from_wire(class)?,
        tag: frame.tag.clone(),
        preview,
        follow_ref: frame.follow_ref.clone(),
        at: frame.at.clone(),
        incarnation: (!frame.source_incarnation.is_empty())
            .then(|| frame.source_incarnation.clone()),
        delivery_id: (!frame.delivery_id.is_empty()).then(|| frame.delivery_id.clone()),
        settlement_target: (!frame.settlement_target.is_empty())
            .then(|| frame.settlement_target.clone()),
        generation: (frame.assignment_generation != 0).then_some(frame.assignment_generation),
        sender_agent_id: None,
        wake_eligible: frame.wake_eligible,
    })
}

/// One domain digest as its `ServerFrame::Digest` (bounds already
/// enforced by the `bus::BusDigest` type invariant).
pub fn digest_frame(digest: &BusDigest) -> ServerFrame {
    ServerFrame {
        frame: Some(pb::server_frame::Frame::Digest(DigestFrame {
            counts: digest
                .counts()
                .iter()
                .map(|(class, count)| ClassCount {
                    class: event_class_to_wire(*class) as i32,
                    count: *count,
                })
                .collect(),
            oldest_unacked_event_ids: digest.oldest_unacked_event_ids().to_vec(),
            truncated: digest.truncated(),
        })),
    }
}

/// A wire `DigestFrame` back to the domain digest — checked:
/// closed classes, the oldest-id cap, and counts/truncation
/// consistency all enforce via [`BusDigest::from_wire`].
pub fn digest_from_frame(frame: &DigestFrame) -> Result<BusDigest, BusError> {
    BusDigest::from_wire(
        frame.counts.iter().map(|c| (c.class, c.count)).collect(),
        frame.oldest_unacked_event_ids.clone(),
        frame.truncated,
    )
}

/// The canonical JSON bytes one args value hashes under (item 28):
/// object keys sorted recursively, no insignificant whitespace, so
/// a retry that reserializes the same arguments differently still
/// presents the SAME payload. Scalars ride serde_json's own
/// rendering — the same rendering dispatch receives.
fn canonical_json(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let mut out = String::from("{");
            for (i, key) in keys.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(key).expect("a string always serializes"));
                out.push(':');
                out.push_str(&canonical_json(&map[*key]));
            }
            out.push('}');
            out
        }
        Value::Array(items) => {
            let mut out = String::from("[");
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&canonical_json(item));
            }
            out.push(']');
            out
        }
        other => other.to_string(),
    }
}

/// The receipt payload fingerprint: sha256 of the canonical
/// `verb||args_json` bytes (the parsed args, canonically rendered —
/// an empty `args_json` and `{}` are the same payload). Public so
/// tests can seed a claimed receipt the retry will match.
pub fn receipt_payload_hash(verb: &str, args: &Value) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(verb.as_bytes());
    hasher.update(canonical_json(args).as_bytes());
    hasher.finalize().into()
}

/// A receipt-store failure as a transport status: an unusable key
/// (empty session/request id) is the caller's `invalid_argument`;
/// anything else is the daemon's `internal` — either way BEFORE
/// dispatch or BEFORE the first chunk, never a silent duplicate.
fn receipt_store_status(context: &str) -> impl Fn(StoreError) -> Status + '_ {
    move |e| match e {
        StoreError::InvalidId(_) => Status::invalid_argument(format!("receipt {context}: {e}")),
        other => Status::internal(format!("receipt {context}: {other}")),
    }
}

/// The generated client over a plain HTTP/2 channel.
pub type Client = pb::braind_client::BraindClient<tonic::transport::Channel>;

/// Default reply frame budget (256 KiB): the `[grpc]` default. See
/// `config::GrpcConfig::frame_budget_bytes` for the sizing worst cases.
pub const DEFAULT_FRAME_BUDGET_BYTES: usize = 256 * 1024;

/// Tonic message ceiling, both directions. Reply FRAMES stay bounded by
/// the frame budget minus framing headroom (see
/// `effective_data_budget`); the ceiling exists for unary REQUESTS,
/// whose `args_json` can carry a whole corpus document — the 4 MiB
/// tonic default would refuse calls `/mcp` accepts.
pub const MAX_MESSAGE_BYTES: usize = crate::config::GRPC_MESSAGE_CEILING_BYTES;

/// Bounds that keep a silent peer (a sleeping laptop, a powered-off
/// host, a dropped route) from holding a connection open, applied to
/// client channels and to the daemon's listener.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Liveness {
    /// Client: limit on the TCP connect, and on the TLS handshake.
    pub connect_timeout: Duration,
    /// Client: idle time before TCP keepalive probes start.
    pub tcp_keepalive: Duration,
    /// HTTP/2 PING cadence, idle connections included.
    pub ping_interval: Duration,
    /// How long a PING may go unanswered before the connection is dropped.
    pub ping_timeout: Duration,
}

impl Default for Liveness {
    fn default() -> Self {
        Liveness {
            connect_timeout: Duration::from_secs(10),
            tcp_keepalive: Duration::from_secs(30),
            ping_interval: Duration::from_secs(20),
            ping_timeout: Duration::from_secs(20),
        }
    }
}

/// The channel configuration for `addr`; an `https` URL is dialled over
/// TLS against the system trust roots.
pub fn client_endpoint(
    addr: &str,
    liveness: Liveness,
) -> Result<tonic::transport::Endpoint, tonic::transport::Error> {
    let endpoint = tonic::transport::Endpoint::new(addr.to_string())?
        .connect_timeout(liveness.connect_timeout)
        .tcp_keepalive(Some(liveness.tcp_keepalive))
        .http2_keep_alive_interval(liveness.ping_interval)
        .keep_alive_timeout(liveness.ping_timeout)
        .keep_alive_while_idle(true);
    if endpoint.uri().scheme_str() != Some("https") {
        return Ok(endpoint);
    }
    // `connect_timeout` covers TCP only; a peer that accepts and then
    // never completes the handshake needs its own bound.
    endpoint.tls_config(
        tonic::transport::ClientTlsConfig::new()
            .with_enabled_roots()
            .timeout(liveness.connect_timeout),
    )
}

/// Connect a native client (`http://127.0.0.1:<port>`).
pub async fn connect(addr: &str) -> Result<Client, tonic::transport::Error> {
    connect_with(addr, Liveness::default()).await
}

/// [`connect`] with explicit liveness bounds.
pub async fn connect_with(
    addr: &str,
    liveness: Liveness,
) -> Result<Client, tonic::transport::Error> {
    let client = Client::new(client_endpoint(addr, liveness)?.connect().await?);
    Ok(client
        .max_decoding_message_size(MAX_MESSAGE_BYTES)
        .max_encoding_message_size(MAX_MESSAGE_BYTES))
}

/// The terminal envelope for one reply with no bus piggyback
/// (agent/digest frozen-empty: no agent on the session and no
/// unacked digest — or the pure chunking tests).
fn terminal_envelope(is_error: bool, total_bytes: u64, request_id: &str) -> TerminalEnvelope {
    terminal_envelope_bus(
        is_error,
        total_bytes,
        request_id,
        String::new(),
        String::new(),
    )
}

/// The terminal envelope with its T3c bus fields (item 33): the
/// session's registered `agent_id` (empty for a legacy session) and
/// the rendered unacked digest — the SAME string the shim would
/// compute ([`crate::bus::render_envelope_digest`]), empty meaning
/// absent. Both ride only the envelope, never the reassembled
/// `result_json`, so `content[0]`-style invariants are untouched.
fn terminal_envelope_bus(
    is_error: bool,
    total_bytes: u64,
    request_id: &str,
    agent_id: String,
    digest: String,
) -> TerminalEnvelope {
    TerminalEnvelope {
        is_error,
        agent_id,
        digest,
        total_bytes,
        request_id: request_id.to_string(),
    }
}

/// How many `data` bytes one chunk may carry so the whole ENCODED
/// `ReplyChunk` fits `ceiling` — including the terminal chunk, whose
/// echoed `request_id` rides inside the same ceiling. The configured
/// frame budget bounds `data` alone, so protobuf framing (field tags,
/// length varints, `seq`, the terminal submessage at its exact encoded
/// length for THIS request) is subtracted here. Overestimates by a few
/// bytes (worst-case varints; prost omits default-valued fields), so
/// every chunk this sizes provably fits. Returns 0 when the terminal
/// envelope alone cannot fit — the caller refuses before dispatch.
fn effective_data_budget(
    frame_budget: usize,
    ceiling: usize,
    terminal: &TerminalEnvelope,
) -> usize {
    let term_len = <TerminalEnvelope as prost::Message>::encoded_len(terminal);
    let overhead = 1
        + prost::encoding::encoded_len_varint(ceiling as u64)
        + 1
        + prost::encoding::encoded_len_varint(u64::MAX)
        + 1
        + prost::encoding::encoded_len_varint(term_len as u64)
        + term_len;
    ceiling.saturating_sub(overhead).min(frame_budget)
}

/// Lazy chunk source over ONE serialized result: each `next()` slices
/// the next bounded chunk, so a small frame budget never materializes
/// a `ReplyChunk` (and a fresh allocation) per slice ahead of the
/// transport asking for it. Only the final chunk carries the terminal
/// envelope; an empty result is exactly one empty terminal chunk.
struct ChunkIter<D> {
    data: D,
    /// Effective data budget (framing headroom subtracted), at least 1
    /// so iteration always progresses.
    data_budget: usize,
    offset: usize,
    seq: u64,
    terminal: TerminalEnvelope,
    done: bool,
}

fn chunk_iter<D: AsRef<[u8]>>(
    data: D,
    frame_budget: usize,
    ceiling: usize,
    terminal: TerminalEnvelope,
) -> ChunkIter<D> {
    // The caller-built terminal prices the framing headroom at its
    // EXACT encoded length — request_id, agent_id and the rendered
    // digest included — so the terminal chunk provably fits.
    debug_assert_eq!(terminal.total_bytes, data.as_ref().len() as u64);
    let data_budget = effective_data_budget(frame_budget.max(1), ceiling, &terminal).max(1);
    ChunkIter {
        data,
        data_budget,
        offset: 0,
        seq: 0,
        terminal,
        done: false,
    }
}

impl<D: AsRef<[u8]>> Iterator for ChunkIter<D> {
    type Item = ReplyChunk;

    fn next(&mut self) -> Option<ReplyChunk> {
        if self.done {
            return None;
        }
        let bytes = self.data.as_ref();
        if bytes.is_empty() {
            self.done = true;
            return Some(ReplyChunk {
                data: Vec::new(),
                seq: 0,
                terminal: Some(self.terminal.clone()),
            });
        }
        if self.offset >= bytes.len() {
            self.done = true;
            return None;
        }
        let end = self
            .offset
            .saturating_add(self.data_budget)
            .min(bytes.len());
        let last = end == bytes.len();
        let chunk = ReplyChunk {
            data: bytes[self.offset..end].to_vec(),
            seq: self.seq,
            terminal: last.then(|| self.terminal.clone()),
        };
        self.offset = end;
        self.seq += 1;
        self.done = last;
        Some(chunk)
    }
}

/// Split one complete `result_json` into bounded chunks; only the last
/// carries the terminal envelope (here with frozen-empty bus fields —
/// the daemon's `BraindService::verb` stamps the session's agent and
/// digest itself, item 33). Pure: the chunking contract is unit-
/// testable without a socket. The server streams the same iterator
/// lazily instead of collecting it (see `BraindService::verb`).
pub fn chunk_result(
    result_json: &[u8],
    frame_budget: usize,
    is_error: bool,
    request_id: &str,
) -> Vec<ReplyChunk> {
    chunk_iter(
        result_json,
        frame_budget,
        MAX_MESSAGE_BYTES,
        terminal_envelope(is_error, result_json.len() as u64, request_id),
    )
    .collect()
}

/// Incremental receiver for one streamed reply. Each chunk is
/// validated and APPENDED as it arrives; nothing is ever allocated or
/// reserved from the envelope's untrusted `total_bytes` (an extreme
/// declared length must refuse, not panic in `Vec::with_capacity`).
/// `finish` is the only way out, and only after a valid terminal.
#[derive(Default)]
struct Reassembler {
    bytes: Vec<u8>,
    next_seq: u64,
    terminal: Option<TerminalEnvelope>,
}

impl Reassembler {
    fn push(&mut self, chunk: &ReplyChunk) -> Result<(), String> {
        if self.terminal.is_some() {
            return Err(format!(
                "chunk seq {} after the terminal envelope: no result",
                chunk.seq
            ));
        }
        if chunk.seq != self.next_seq {
            return Err(format!(
                "chunk seq {} at position {}: out of order",
                chunk.seq, self.next_seq
            ));
        }
        // Checked length accounting before appending; the accumulated
        // length comes only from bytes actually received.
        self.bytes
            .len()
            .checked_add(chunk.data.len())
            .ok_or_else(|| "reassembled length overflow".to_string())?;
        self.bytes.extend_from_slice(&chunk.data);
        self.next_seq += 1;
        if let Some(t) = &chunk.terminal {
            self.terminal = Some(t.clone());
        }
        Ok(())
    }

    fn finish(self) -> Result<(Vec<u8>, TerminalEnvelope), String> {
        let terminal = self
            .terminal
            .ok_or_else(|| "stream ended without a terminal envelope: no result".to_string())?;
        // Compare in u64: a declared length above usize::MAX is simply
        // a mismatch here, never a truncating cast or an allocation.
        if self.bytes.len() as u64 != terminal.total_bytes {
            return Err(format!(
                "reassembled {} bytes, terminal envelope says {}",
                self.bytes.len(),
                terminal.total_bytes
            ));
        }
        Ok((self.bytes, terminal))
    }
}

/// Reassemble streamed chunks into the complete `result_json` bytes.
/// Any gap — missing or early terminal, out-of-order `seq`, a
/// `total_bytes` mismatch — is NO result, never a partial one.
pub fn reassemble(chunks: &[ReplyChunk]) -> Result<(Vec<u8>, TerminalEnvelope), String> {
    let mut receiver = Reassembler::default();
    for chunk in chunks {
        receiver.push(chunk)?;
    }
    receiver.finish()
}

/// Drain one streaming verb reply into its reassembled result: chunks
/// are appended and validated incrementally (never retained whole),
/// and bytes come back only after a valid terminal AND the stream's
/// successful end. A stream error or a missing terminal is an error
/// here, not a partial body.
pub async fn collect(
    mut stream: tonic::Streaming<ReplyChunk>,
) -> Result<(Vec<u8>, TerminalEnvelope), Status> {
    let mut receiver = Reassembler::default();
    while let Some(chunk) = stream.message().await? {
        receiver.push(&chunk).map_err(Status::data_loss)?;
    }
    receiver.finish().map_err(Status::data_loss)
}

/// Serve the gRPC front-end on an already-bound listener until it fails
/// or the task is dropped, with the default frame budget and the home's
/// bearer token.
pub async fn serve(app: Arc<AppState>, listener: tokio::net::TcpListener) -> Result<(), String> {
    serve_with(app, listener, DEFAULT_FRAME_BUDGET_BYTES).await
}

/// Validate a bearer token as an ASCII gRPC `authorization` metadata value.
pub fn validate_bearer_token(
    token: &str,
) -> Result<tonic::metadata::MetadataValue<tonic::metadata::Ascii>, String> {
    let trimmed = token.trim();
    if trimmed.is_empty() {
        return Err("gRPC bearer token is empty".into());
    }
    format!("Bearer {trimmed}")
        .parse()
        .map_err(|e| format!("gRPC bearer token is not valid ASCII metadata: {e}"))
}

/// Attach `authorization: Bearer <token>` metadata when `token` is `Some`.
pub fn attach_bearer<T>(mut req: Request<T>, token: Option<&str>) -> Result<Request<T>, Status> {
    if let Some(tok) = token {
        let value = validate_bearer_token(tok).map_err(Status::invalid_argument)?;
        req.metadata_mut().insert("authorization", value);
    }
    Ok(req)
}

#[derive(Clone)]
struct BearerAuth {
    expected: Arc<str>,
}

impl tonic::service::Interceptor for BearerAuth {
    fn call(&mut self, req: Request<()>) -> Result<Request<()>, Status> {
        let presented = req
            .metadata()
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .unwrap_or("");
        if crate::constant_time_eq(presented.as_bytes(), self.expected.as_bytes()) {
            Ok(req)
        } else {
            Err(Status::unauthenticated("missing or invalid bearer token"))
        }
    }
}

/// Serve with an explicit reply frame budget (`[grpc] frame_budget_bytes`),
/// requiring the bearer token in `<home>/token` (created if missing).
pub async fn serve_with(
    app: Arc<AppState>,
    listener: tokio::net::TcpListener,
    frame_budget: usize,
) -> Result<(), String> {
    let token = crate::ensure_token(app.home.root())
        .map_err(|e| format!("grpc serve: cannot create token: {e}"))?;
    serve_with_auth(app, listener, frame_budget, token)
        .await
        .map_err(|e| format!("grpc serve: {e}"))
}

/// Serve with an explicit reply frame budget and bearer token. Every RPC,
/// the `Session` stream included, must present the token, on loopback as
/// on any other interface.
pub async fn serve_with_auth(
    app: Arc<AppState>,
    listener: tokio::net::TcpListener,
    frame_budget: usize,
    token: String,
) -> Result<(), tonic::transport::Error> {
    serve_with_liveness(app, listener, frame_budget, token, Liveness::default()).await
}

/// [`serve_with_auth`] with explicit liveness bounds. A client that stops
/// answering is disconnected, which ends its `Session` stream: its
/// presence then lapses instead of being refreshed on its behalf.
pub async fn serve_with_liveness(
    app: Arc<AppState>,
    listener: tokio::net::TcpListener,
    frame_budget: usize,
    token: String,
    liveness: Liveness,
) -> Result<(), tonic::transport::Error> {
    let svc = pb::braind_server::BraindServer::new(BraindService {
        app,
        frame_budget: frame_budget.max(1),
    })
    .max_decoding_message_size(MAX_MESSAGE_BYTES)
    .max_encoding_message_size(MAX_MESSAGE_BYTES);
    let incoming = tokio_stream::wrappers::TcpListenerStream::new(listener);
    let guarded = tonic::service::interceptor::InterceptedService::new(
        svc,
        BearerAuth {
            expected: token.into(),
        },
    );
    tonic::transport::Server::builder()
        .http2_keepalive_interval(Some(liveness.ping_interval))
        .http2_keepalive_timeout(Some(liveness.ping_timeout))
        .add_service(guarded)
        .serve_with_incoming(incoming)
        .await
}

/// Bind `bind:port` (resolved addresses must be loopback, v1 policy)
/// and serve. The daemon's `serve` binds through this so a bad bind
/// refuses at startup, before either front-end accepts a call.
pub async fn serve_addr(
    app: Arc<AppState>,
    bind: &str,
    port: u16,
    frame_budget: usize,
) -> Result<(), String> {
    let addrs = validate_loopback(bind, port)?;
    let listener = bind_first(&addrs).await?;
    serve_with(app, listener, frame_budget).await
}

struct BraindService {
    app: Arc<AppState>,
    frame_budget: usize,
}

type ReplyStream = Pin<Box<dyn Stream<Item = Result<ReplyChunk, Status>> + Send>>;
type FrameStream = Pin<Box<dyn Stream<Item = Result<ServerFrame, Status>> + Send>>;

impl BraindService {
    /// Run one dispatch and render it as the wire result pair.
    async fn run_dispatch(&self, session_id: &str, name: &str, args: Value) -> (String, bool) {
        match tools::dispatch(&self.app, session_id, name, args).await {
            Ok(body) => (body.to_string(), false),
            Err(e) => (json!({ "error": e.to_string() }).to_string(), true),
        }
    }

    /// One verb, whichever RPC named it: parse `args_json` (malformed
    /// JSON is a transport refusal BEFORE dispatch), drive
    /// `tools::dispatch`, stream the chunked result. Tool refusals stay
    /// results (`is_error` on the terminal chunk), mirroring MCP
    /// `isError`; only transport failures become statuses.
    ///
    /// Durable receipts (T2b, item 28) wrap the dispatch when
    /// `request_id` is non-empty, uniformly for all fourteen verbs —
    /// reads included: a stored-result replay can be stale, which is
    /// accepted because a retry only ever follows a lost reply. The
    /// receipt is claimed BEFORE dispatch: a completed claim under
    /// the same payload streams the STORED result (no dispatch); any
    /// claim under a different payload refuses `already_exists`
    /// before dispatch; a claimed-but-uncompleted receipt (the crash
    /// window claim→effect→complete) refuses `aborted` as
    /// indeterminate, never a duplicate effect. A fresh claim
    /// dispatches, then `receipt_complete` commits the result BEFORE
    /// the first chunk streams. An EMPTY `request_id` keeps the
    /// pre-receipt no-dedup behavior (proto back-compat).
    async fn verb(
        &self,
        name: &str,
        request: Request<VerbRequest>,
    ) -> Result<Response<ReplyStream>, Status> {
        let req = request.into_inner();
        // The terminal chunk echoes request_id inside the message
        // ceiling; one too large to leave room for any data refuses
        // BEFORE dispatch does work whose reply could never encode.
        // The probe prices the worst case (is_error present, widest
        // total_bytes varint), so the real envelope always fits at
        // least as well.
        let probe = terminal_envelope(true, u64::MAX, &req.request_id);
        if effective_data_budget(self.frame_budget, MAX_MESSAGE_BYTES, &probe) == 0 {
            return Err(Status::invalid_argument(
                "request_id is too large to echo in the terminal envelope \
                 within the message ceiling",
            ));
        }
        // Only the EMPTY string is the proto default ({}); every
        // nonempty payload — whitespace-only included — is serde's to
        // accept or refuse.
        let args: Value = if req.args_json.is_empty() {
            json!({})
        } else {
            serde_json::from_str(&req.args_json).map_err(|e| {
                Status::invalid_argument(format!("args_json is not valid JSON: {e}"))
            })?
        };
        let (result_json, is_error) =
            if let Some(reason) = crate::tools::check_remote_policy(&self.app, name, &args) {
                (json!({ "error": reason }).to_string(), true)
            } else if req.request_id.is_empty() {
                self.run_dispatch(&req.session_id, name, args).await
            } else {
                let hash = receipt_payload_hash(name, &args);
                let claim = self
                    .app
                    .registry
                    .receipt_claim(
                        &req.session_id,
                        &req.request_id,
                        name,
                        &hash,
                        chrono::Utc::now(),
                    )
                    .map_err(receipt_store_status("claim failed"))?;
                match claim {
                    ReceiptClaim::Fresh => {
                        let pair = self.run_dispatch(&req.session_id, name, args).await;
                        // The completion commits before the first chunk
                        // streams below; if it cannot land, the result is
                        // withheld (the claim stays the indeterminate
                        // signal) rather than streamed unreceipted.
                        let completed = self
                            .app
                            .registry
                            .receipt_complete(
                                &req.session_id,
                                &req.request_id,
                                &pair.0,
                                pair.1,
                                chrono::Utc::now(),
                            )
                            .map_err(receipt_store_status("completion failed"))?;
                        if !completed {
                            return Err(Status::internal(format!(
                                "receipt for request_id {} lost its claim before completion",
                                req.request_id
                            )));
                        }
                        pair
                    }
                    ReceiptClaim::Completed(stored) => {
                        let result_json = stored.result_json.ok_or_else(|| {
                            Status::internal(format!(
                                "completed receipt for request_id {} has no stored result",
                                req.request_id
                            ))
                        })?;
                        let is_error = stored.is_error.ok_or_else(|| {
                            Status::internal(format!(
                                "completed receipt for request_id {} has no stored is_error",
                                req.request_id
                            ))
                        })?;
                        (result_json, is_error)
                    }
                    ReceiptClaim::InFlight(_) => {
                        return Err(Status::aborted(format!(
                            "outcome indeterminate for request_id {}: retry later",
                            req.request_id
                        )));
                    }
                    ReceiptClaim::Mismatch(_) => {
                        return Err(Status::already_exists(format!(
                        "request_id {} was already used in this session with a different payload",
                        req.request_id
                    )));
                    }
                }
            };
        // T3c (item 33): stamp the terminal bus fields — the
        // session's agent and its rendered unacked digest, computed
        // AFTER the dispatch settles so both a fresh result and a
        // receipt replay carry TODAY's inbox (the stored receipt
        // holds `result_json` only; the digest is envelope, never
        // result bytes). A session that can have no inbox — no
        // subscriptions and no registered agent — skips the scan and
        // keeps the frozen empties. A digest FAILURE never fails the
        // verb, and never reads as an empty inbox: an unusable stored
        // cursor renders the resync line, anything else the bounded
        // unavailable notice.
        let session = self.app.session_snapshot(&req.session_id);
        let agent_id = session.agent_id.clone().unwrap_or_default();
        let digest = if session.subscriptions.is_empty() && session.agent_id.is_none() {
            String::new()
        } else {
            match self.app.envelope_digest(&req.session_id).await {
                Ok(d) => crate::bus::render_envelope_digest(&d),
                Err(crate::bus::BusError::ResyncRequired { reason, .. }) => {
                    crate::bus::render_resync_envelope(&reason)
                }
                Err(e) => {
                    tracing::warn!(
                        session = %req.session_id, verb = name, error = %e,
                        "terminal digest unavailable"
                    );
                    crate::bus::render_digest_unavailable(&e.to_string())
                }
            }
        };
        let terminal = terminal_envelope_bus(
            is_error,
            result_json.len() as u64,
            &req.request_id,
            agent_id,
            digest,
        );
        if effective_data_budget(self.frame_budget, MAX_MESSAGE_BYTES, &terminal) == 0 {
            return Err(Status::internal(
                "terminal envelope (digest included) exceeds the message ceiling; \
                 result withheld rather than streamed unencodably",
            ));
        }
        // Stream lazily from the one serialized result: chunks are
        // sliced as tonic polls, never collected up front.
        let iter = chunk_iter(
            result_json.into_bytes(),
            self.frame_budget,
            MAX_MESSAGE_BYTES,
            terminal,
        );
        Ok(Response::new(
            Box::pin(tokio_stream::iter(iter.map(Ok))) as ReplyStream
        ))
    }
}

/// Each generated RPC forwards to `verb` under its wire name — the RPC
/// IS the verb, so there is no verb field left to disagree with it.
/// Written out (no inner macro): `#[tonic::async_trait]` must SEE the
/// async methods when it rewrites the impl.
#[tonic::async_trait]
impl pb::braind_server::Braind for BraindService {
    type AttachStream = ReplyStream;
    async fn attach(
        &self,
        request: Request<VerbRequest>,
    ) -> Result<Response<Self::AttachStream>, Status> {
        self.verb("attach", request).await
    }

    type BusStream = ReplyStream;
    async fn bus(
        &self,
        request: Request<VerbRequest>,
    ) -> Result<Response<Self::BusStream>, Status> {
        self.verb("bus", request).await
    }

    type DetachStream = ReplyStream;
    async fn detach(
        &self,
        request: Request<VerbRequest>,
    ) -> Result<Response<Self::DetachStream>, Status> {
        self.verb("detach", request).await
    }

    type DiscoverStream = ReplyStream;
    async fn discover(
        &self,
        request: Request<VerbRequest>,
    ) -> Result<Response<Self::DiscoverStream>, Status> {
        self.verb("discover", request).await
    }

    type DeleteStream = ReplyStream;
    async fn delete(
        &self,
        request: Request<VerbRequest>,
    ) -> Result<Response<Self::DeleteStream>, Status> {
        self.verb("delete", request).await
    }

    type ThinkStream = ReplyStream;
    async fn think(
        &self,
        request: Request<VerbRequest>,
    ) -> Result<Response<Self::ThinkStream>, Status> {
        self.verb("think", request).await
    }

    type LearnStream = ReplyStream;
    async fn learn(
        &self,
        request: Request<VerbRequest>,
    ) -> Result<Response<Self::LearnStream>, Status> {
        self.verb("learn", request).await
    }

    type RelearnStream = ReplyStream;
    async fn relearn(
        &self,
        request: Request<VerbRequest>,
    ) -> Result<Response<Self::RelearnStream>, Status> {
        self.verb("relearn", request).await
    }

    type ForgetStream = ReplyStream;
    async fn forget(
        &self,
        request: Request<VerbRequest>,
    ) -> Result<Response<Self::ForgetStream>, Status> {
        self.verb("forget", request).await
    }

    type PlanStream = ReplyStream;
    async fn plan(
        &self,
        request: Request<VerbRequest>,
    ) -> Result<Response<Self::PlanStream>, Status> {
        self.verb("plan", request).await
    }

    type StateStream = ReplyStream;
    async fn state(
        &self,
        request: Request<VerbRequest>,
    ) -> Result<Response<Self::StateStream>, Status> {
        self.verb("state", request).await
    }

    type QueryStream = ReplyStream;
    async fn query(
        &self,
        request: Request<VerbRequest>,
    ) -> Result<Response<Self::QueryStream>, Status> {
        self.verb("query", request).await
    }

    // T3b (item 30): the daemon stream service lives in
    // `crate::session_stream` (Register-first handshake, replay,
    // ack-only cursor advance, bounded fanout over the E5
    // EventSource). The handshake runs HERE, before the response
    // exists, so a non-Register first frame refuses the whole
    // RPC with `invalid_argument`.
    type SessionStream = FrameStream;
    async fn session(
        &self,
        request: Request<tonic::Streaming<ClientFrame>>,
    ) -> Result<Response<Self::SessionStream>, Status> {
        let stream =
            crate::session_stream::serve_session(self.app.clone(), request.into_inner()).await?;
        Ok(Response::new(Box::pin(stream) as FrameStream))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encoded(chunk: &ReplyChunk) -> usize {
        <ReplyChunk as prost::Message>::encoded_len(chunk)
    }

    /// Finding 3, at the REAL ceiling: a full data frame AND a full
    /// terminal frame (request_id echoed) encode within the ceiling
    /// even when the configured budget equals the ceiling itself.
    #[test]
    fn full_frames_at_ceiling_budget_fit_the_encoded_ceiling() {
        let terminal = terminal_envelope(true, MAX_MESSAGE_BYTES as u64, "req-boundary");
        let budget = effective_data_budget(MAX_MESSAGE_BYTES, MAX_MESSAGE_BYTES, &terminal);
        assert!(budget > 0);
        assert!(
            budget < MAX_MESSAGE_BYTES,
            "framing headroom must come out of the budget"
        );
        let full_data = ReplyChunk {
            data: vec![0u8; budget],
            seq: 7,
            terminal: None,
        };
        assert!(encoded(&full_data) <= MAX_MESSAGE_BYTES);
        let full_terminal = ReplyChunk {
            data: vec![0u8; budget],
            seq: 7,
            terminal: Some(terminal.clone()),
        };
        assert!(
            encoded(&full_terminal) <= MAX_MESSAGE_BYTES,
            "terminal frame with request_id must fit too"
        );
        // And the un-clamped budget would NOT have fit (the finding).
        let naive = ReplyChunk {
            data: vec![0u8; MAX_MESSAGE_BYTES],
            seq: 7,
            terminal: Some(terminal),
        };
        assert!(encoded(&naive) > MAX_MESSAGE_BYTES);
    }

    /// Finding 3 at a small ceiling (no 64 MiB fixtures): every chunk
    /// the iterator emits — full data frames and the terminal frame —
    /// encodes within the ceiling, with a long request_id priced in.
    #[test]
    fn every_chunk_fits_a_small_ceiling_including_terminal() {
        let ceiling = 2048;
        let request_id = "r".repeat(200);
        let data: Vec<u8> = (0..5000u32).map(|i| (i % 251) as u8).collect();
        let iter = chunk_iter(
            &data,
            100_000,
            ceiling,
            terminal_envelope(true, data.len() as u64, &request_id),
        );
        let effective = iter.data_budget;
        let chunks: Vec<ReplyChunk> = iter.collect();
        assert!(chunks.len() > 2);
        assert!(
            chunks[..chunks.len() - 1]
                .iter()
                .all(|c| c.data.len() == effective),
            "non-final chunks are full effective-budget frames"
        );
        for (i, c) in chunks.iter().enumerate() {
            assert!(encoded(c) <= ceiling, "chunk {i} encodes over ceiling");
        }
        let (bytes, terminal) = reassemble(&chunks).unwrap();
        assert_eq!(bytes, data);
        assert_eq!(terminal.request_id, request_id);
    }

    /// Finding 3: a longer request_id leaves less room for data, and
    /// one that cannot fit at all yields 0 (refused before dispatch).
    #[test]
    fn effective_budget_prices_request_id() {
        let ceiling = 4096;
        let short = effective_data_budget(ceiling, ceiling, &terminal_envelope(false, 10, "r"));
        let long = effective_data_budget(
            ceiling,
            ceiling,
            &terminal_envelope(false, 10, &"r".repeat(1000)),
        );
        assert!(long < short, "request_id bytes come out of the budget");
        assert_eq!(
            effective_data_budget(
                ceiling,
                ceiling,
                &terminal_envelope(false, 10, &"r".repeat(ceiling)),
            ),
            0
        );
        // The configured budget still binds when it is the smaller side.
        assert_eq!(
            effective_data_budget(64, ceiling, &terminal_envelope(false, 10, "r")),
            64
        );
    }

    /// Finding 4 (server half): chunks are produced one `next()` at a
    /// time from the one serialized result — pulling three 1-byte
    /// chunks does not walk or materialize the remaining ten thousand.
    #[test]
    fn chunk_iter_is_lazy() {
        let data = vec![b'x'; 10_000];
        let mut iter = chunk_iter(
            data,
            1,
            MAX_MESSAGE_BYTES,
            terminal_envelope(false, 10_000, "lazy"),
        );
        for seq in 0..3u64 {
            let chunk = iter.next().unwrap();
            assert_eq!(chunk.seq, seq);
            assert_eq!(chunk.data, b"x");
            assert!(chunk.terminal.is_none());
        }
        assert_eq!(iter.offset, 3, "only the pulled chunks were sliced");
        // Dropped here without consuming the rest: no up-front Vec of
        // 10,000 ReplyChunks ever existed.
    }

    /// Finding 2/4 (client half): the incremental receiver refuses a
    /// chunk after the terminal and yields bytes only via `finish`.
    #[test]
    fn reassembler_rejects_chunks_after_terminal() {
        let chunks = chunk_result(b"hello", 2, false, "r");
        let mut receiver = Reassembler::default();
        for c in &chunks {
            receiver.push(c).unwrap();
        }
        let extra = ReplyChunk {
            data: b"!".to_vec(),
            seq: chunks.len() as u64,
            terminal: None,
        };
        assert!(receiver.push(&extra).is_err());
    }

    /// T3a: EVERY ClientFrame/ServerFrame variant prost round-trips
    /// byte-identical through encode/decode.
    #[test]
    fn every_session_frame_variant_round_trips() {
        use pb::{client_frame, server_frame};
        use prost::Message as _;

        let clients = vec![
            ClientFrame {
                frame: Some(client_frame::Frame::Register(RegisterFrame {
                    wake_capable: false,
                    wake_adapter: String::new(),
                    session_id: "s1".into(),
                    harness: "muse".into(),
                    model: "m".into(),
                    harness_session: "hs".into(),
                    cwd: "/w".into(),
                    persona: "p".into(),
                    parent_agent_id: "a0".into(),
                    subscriptions: vec!["bus/".into(), "braind".into()],
                    cursor: vec![1, 2, 3],
                    role: String::new(),
                    force_role: false,
                    joined_supervised: false,
                })),
            },
            ClientFrame {
                frame: Some(client_frame::Frame::Ack(AckFrame {
                    event_ids: vec!["e1".into(), "e2".into()],
                    settlement_target: String::new(),
                    assignment_generation: 0,
                })),
            },
            ClientFrame {
                frame: Some(client_frame::Frame::Read(ReadFrame {
                    event_ids: vec!["e2".into()],
                })),
            },
            ClientFrame {
                frame: Some(client_frame::Frame::Subscribe(SubscribeFrame {
                    prefixes: vec!["plan/".into()],
                })),
            },
            ClientFrame {
                frame: Some(client_frame::Frame::Unsubscribe(UnsubscribeFrame {
                    prefixes: vec!["plan/".into()],
                })),
            },
            ClientFrame {
                frame: Some(client_frame::Frame::Heartbeat(HeartbeatFrame {})),
            },
        ];
        for frame in &clients {
            let bytes = frame.encode_to_vec();
            assert_eq!(&ClientFrame::decode(bytes.as_slice()).unwrap(), frame);
        }

        let servers = vec![
            ServerFrame {
                frame: Some(server_frame::Frame::Registered(RegisteredFrame {
                    agent_id: "a1".into(),
                    restore_status: WireRestoreStatus::ExpiredRebuild as i32,
                    cursor: vec![9],
                })),
            },
            ServerFrame {
                frame: Some(server_frame::Frame::Event(EventFrame {
                    source_incarnation: String::new(),
                    delivery_id: String::new(),
                    settlement_target: String::new(),
                    assignment_generation: 0,
                    wake_eligible: false,
                    event_id: "e1".into(),
                    class: WireEventClass::Blocker as i32,
                    tag: "bus/".into(),
                    preview: "stuck".into(),
                    preview_truncated: true,
                    follow_ref: "space:events:e1".into(),
                    at: "2026-11-27T00:00:00Z".into(),
                })),
            },
            ServerFrame {
                frame: Some(server_frame::Frame::Resync(ResyncFrame {
                    reason: "cursor pre-window".into(),
                    cursor: vec![7],
                })),
            },
            ServerFrame {
                frame: Some(server_frame::Frame::Digest(DigestFrame {
                    counts: vec![ClassCount {
                        class: WireEventClass::Chat as i32,
                        count: 3,
                    }],
                    oldest_unacked_event_ids: vec!["e1".into()],
                    truncated: true,
                })),
            },
            // The recoverable in-stream refusal (item 23/30
            // reconciliation): additive field 5, stream stays open.
            ServerFrame {
                frame: Some(server_frame::Frame::Error(ErrorFrame {
                    code: WireFrameErrorCode::AckRefused as i32,
                    message: "non-contiguous ack at event_id: e3".into(),
                    event_ids: vec!["e3".into()],
                })),
            },
        ];
        for frame in &servers {
            let bytes = frame.encode_to_vec();
            assert_eq!(&ServerFrame::decode(bytes.as_slice()).unwrap(), frame);
        }
    }

    /// T3a: domain<->wire event mapping round-trips, and an
    /// unspecified/unknown class REFUSES — never defaults to chat.
    #[test]
    fn bus_event_wire_mapping_refuses_unknown_class() {
        let event = BusEvent {
            sender_agent_id: None,
            incarnation: None,
            delivery_id: None,
            settlement_target: None,
            generation: None,
            wake_eligible: false,
            event_id: "e9".into(),
            class: EventClass::Delegation,
            tag: "plan/".into(),
            preview: crate::bus::EventPreview::new("do the thing"),
            follow_ref: "space:events:e9".into(),
            at: "2026-11-27T00:00:00Z".into(),
        };
        let frame = bus_event_frame(&event).unwrap();
        let pb::server_frame::Frame::Event(wire) = frame.frame.unwrap() else {
            panic!("expected Event frame");
        };
        assert_eq!(bus_event_from_frame(&wire).unwrap(), event);

        for bad in [WireEventClass::Unspecified as i32, 999] {
            let mut wire = wire.clone();
            wire.class = bad;
            assert_eq!(
                bus_event_from_frame(&wire),
                Err(BusError::UnknownClass(bad)),
                "class {bad} must refuse, not become chat"
            );
        }
    }

    // Review codex-20261127-100653-af71 finding 2: the preview
    // cap holds THROUGH the wire conversions — 200 multibyte
    // chars pass with the truncated flag preserved, 201 refuse.
    #[test]
    fn wire_preview_cap_holds_through_conversion() {
        let base = EventFrame {
            source_incarnation: String::new(),
            delivery_id: String::new(),
            settlement_target: String::new(),
            assignment_generation: 0,
            wake_eligible: false,
            event_id: "e1".into(),
            class: WireEventClass::Chat as i32,
            tag: "bus/".into(),
            preview: "é".repeat(200),
            preview_truncated: true,
            follow_ref: "space:events:e1".into(),
            at: "2026-11-27T00:00:00Z".into(),
        };
        let event = bus_event_from_frame(&base).unwrap();
        assert_eq!(event.preview.text().chars().count(), 200);
        assert!(event.preview.truncated(), "valid flag preserved");
        // …and back out at exactly the cap, never over.
        let pb::server_frame::Frame::Event(wire) = bus_event_frame(&event).unwrap().frame.unwrap()
        else {
            panic!("expected Event frame");
        };
        assert_eq!(wire.preview.chars().count(), 200);

        let over = EventFrame {
            source_incarnation: String::new(),
            delivery_id: String::new(),
            settlement_target: String::new(),
            assignment_generation: 0,
            wake_eligible: false,
            preview: "é".repeat(201),
            preview_truncated: false,
            ..base
        };
        assert_eq!(
            bus_event_from_frame(&over),
            Err(BusError::PreviewTooLong(201))
        );
    }

    // Finding 5: event_id must be present and follow_ref must be
    // the event's OWN `<brain>:events:<event_id>` row — absent,
    // unrelated-collection and wrong-key refs all refuse; the
    // corresponding row passes (see also the mapping test above).
    #[test]
    fn absent_or_unrelated_follow_ref_refuses() {
        let bare = EventFrame {
            source_incarnation: String::new(),
            delivery_id: String::new(),
            settlement_target: String::new(),
            assignment_generation: 0,
            wake_eligible: false,
            class: WireEventClass::Chat as i32,
            ..Default::default()
        };
        assert_eq!(
            bus_event_from_frame(&bare),
            Err(BusError::MissingEventId),
            "a class-only frame has no id to ack and no payload path"
        );
        for bad_ref in ["space:items:9", "space:events:e8", "space:e9", ""] {
            let wire = EventFrame {
                source_incarnation: String::new(),
                delivery_id: String::new(),
                settlement_target: String::new(),
                assignment_generation: 0,
                wake_eligible: false,
                event_id: "e9".into(),
                class: WireEventClass::Chat as i32,
                follow_ref: bad_ref.into(),
                ..Default::default()
            };
            assert_eq!(
                bus_event_from_frame(&wire),
                Err(BusError::InvalidFollowRef(bad_ref.into())),
                "follow_ref {bad_ref:?} must refuse"
            );
        }
        let good = EventFrame {
            source_incarnation: String::new(),
            delivery_id: String::new(),
            settlement_target: String::new(),
            assignment_generation: 0,
            wake_eligible: false,
            event_id: "e9".into(),
            class: WireEventClass::Chat as i32,
            follow_ref: "plan/space:events:e9".into(),
            ..Default::default()
        };
        assert_eq!(
            bus_event_from_frame(&good).unwrap().follow_ref,
            "plan/space:events:e9"
        );
    }

    // Turn-2 finding 2: the OUTBOUND mapper runs the same own-row
    // check as the decoder, so a mismatched (or missing) reference
    // can never be emitted in the first place.
    #[test]
    fn outbound_event_frame_refuses_mismatched_follow_ref() {
        let base = BusEvent {
            sender_agent_id: None,
            incarnation: None,
            delivery_id: None,
            settlement_target: None,
            generation: None,
            wake_eligible: false,
            event_id: "e9".into(),
            class: EventClass::Chat,
            tag: "bus/".into(),
            preview: crate::bus::EventPreview::new("hi"),
            follow_ref: "space:events:e9".into(),
            at: "2026-11-27T00:00:00Z".into(),
        };
        assert!(bus_event_frame(&base).is_ok(), "own row emits");
        for bad_ref in ["space:items:9", "space:events:e8", "space:e9", ""] {
            let bad = BusEvent {
                incarnation: None,
                delivery_id: None,
                settlement_target: None,
                generation: None,
                wake_eligible: false,
                follow_ref: bad_ref.into(),
                ..base.clone()
            };
            assert_eq!(
                bus_event_frame(&bad),
                Err(BusError::InvalidFollowRef(bad_ref.into())),
                "follow_ref {bad_ref:?} must not be emit-able"
            );
        }
        let no_id = BusEvent {
            incarnation: None,
            delivery_id: None,
            settlement_target: None,
            generation: None,
            wake_eligible: false,
            event_id: String::new(),
            ..base
        };
        assert_eq!(bus_event_frame(&no_id), Err(BusError::MissingEventId));
    }

    // Finding 6: the digest bound + closed classes hold THROUGH
    // the wire conversions at the 20/21 boundary, with complete
    // counts preserved across a domain->wire->domain round-trip.
    #[test]
    fn digest_wire_conversion_enforces_bounds_and_classes() {
        let ids = |n: usize| (0..n).map(|i| format!("e{i}")).collect::<Vec<String>>();
        let digest = BusDigest::new(
            vec![(EventClass::Chat, 15), (EventClass::Blocker, 6)],
            ids(20),
            true,
        )
        .unwrap();
        let pb::server_frame::Frame::Digest(wire) = digest_frame(&digest).frame.unwrap() else {
            panic!("expected Digest frame");
        };
        assert_eq!(wire.oldest_unacked_event_ids.len(), 20);
        assert_eq!(digest_from_frame(&wire).unwrap(), digest);

        // 21 ids on the wire refuse, whatever the counts say.
        let over = DigestFrame {
            counts: vec![ClassCount {
                class: WireEventClass::Chat as i32,
                count: 21,
            }],
            oldest_unacked_event_ids: ids(21),
            truncated: false,
        };
        assert_eq!(digest_from_frame(&over), Err(BusError::DigestTooLong(21)));
        // Unspecified/unknown count classes refuse.
        for bad in [WireEventClass::Unspecified as i32, 999] {
            let wire = DigestFrame {
                counts: vec![ClassCount {
                    class: bad,
                    count: 1,
                }],
                oldest_unacked_event_ids: ids(1),
                truncated: false,
            };
            assert_eq!(digest_from_frame(&wire), Err(BusError::UnknownClass(bad)));
        }
        // Turn-2 finding 3, through the wire boundary: repeated or
        // empty oldest ids must not let an incomplete digest claim
        // completeness (truncated=false) against its counts.
        let repeated = DigestFrame {
            counts: vec![ClassCount {
                class: WireEventClass::Chat as i32,
                count: 2,
            }],
            oldest_unacked_event_ids: vec!["e1".into(), "e1".into()],
            truncated: false,
        };
        assert!(matches!(
            digest_from_frame(&repeated),
            Err(BusError::InvalidDigest(_))
        ));
        let empty = DigestFrame {
            counts: vec![ClassCount {
                class: WireEventClass::Chat as i32,
                count: 1,
            }],
            oldest_unacked_event_ids: vec![String::new()],
            truncated: false,
        };
        assert!(matches!(
            digest_from_frame(&empty),
            Err(BusError::InvalidDigest(_))
        ));
    }

    /// T3a: restore mapping matches state::RestoreStatus semantics
    /// (NeverSeen=fresh, Expired=expired_rebuild).
    #[test]
    fn restore_status_wire_mapping() {
        assert_eq!(
            restore_status_to_wire(RestoreStatus::NeverSeen),
            WireRestoreStatus::Fresh
        );
        assert_eq!(
            restore_status_to_wire(RestoreStatus::Live),
            WireRestoreStatus::Live
        );
        assert_eq!(
            restore_status_to_wire(RestoreStatus::Expired),
            WireRestoreStatus::ExpiredRebuild
        );
    }
}
