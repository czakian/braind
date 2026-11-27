//! T1 (plan/braind-next item 5): the tonic `braind.v1` front-end —
//! eleven server-streaming verb RPCs driving [`crate::tools::dispatch`],
//! the exact seam `mcp.rs` drives, so no verb handler changes. Dual-
//! served beside `/mcp` in ONE `braind serve` process (see `main.rs`);
//! one process remains the host's only writer. Feature-gated (`grpc`):
//! a build without the feature is the pre-T1 daemon, and an old config
//! with no `[grpc]` section dual-serves only in a grpc build (see
//! [`crate::config::GrpcConfig`]).
//!
//! Wire shape: every reply streams [`ReplyChunk`]s whose `data`
//! concatenates (in `seq` order) to the complete `result_json` — the
//! same bytes `/mcp` returns. A typical reply is one chunk; an
//! oversized reply splits at the configurable frame budget and is
//! never truncated. Only the final chunk carries the
//! [`TerminalEnvelope`]; a stream ending without one is no result
//! (mid-stream failure), never a partial success.

use std::pin::Pin;
use std::sync::Arc;

use serde_json::{json, Value};
use tokio_stream::Stream;
use tonic::{Response, Status};

use crate::config::validate_loopback;
use crate::state::AppState;
use crate::tools;

#[allow(clippy::double_must_use)]
pub mod pb {
    include!(concat!(env!("OUT_DIR"), "/braind.v1.rs"));
}

pub use pb::{ReplyChunk, TerminalEnvelope, VerbRequest};
pub use tonic::{Code, Request};

/// The generated client over a plain HTTP/2 channel.
pub type Client = pb::braind_client::BraindClient<tonic::transport::Channel>;

/// Default reply frame budget (256 KiB): the `[grpc]` default. See
/// `config::GrpcConfig::frame_budget_bytes` for the sizing worst cases.
pub const DEFAULT_FRAME_BUDGET_BYTES: usize = 256 * 1024;

/// Tonic message ceiling, both directions. Reply FRAMES stay bounded by
/// the frame budget; the ceiling exists for unary REQUESTS, whose
/// `args_json` can carry a whole corpus document — the 4 MiB tonic
/// default would refuse calls `/mcp` accepts.
pub const MAX_MESSAGE_BYTES: usize = 64 * 1024 * 1024;

/// Connect a native client (`http://127.0.0.1:<port>`).
pub async fn connect(addr: &str) -> Result<Client, tonic::transport::Error> {
    let client = Client::connect(addr.to_string()).await?;
    Ok(client
        .max_decoding_message_size(MAX_MESSAGE_BYTES)
        .max_encoding_message_size(MAX_MESSAGE_BYTES))
}

/// Split one complete `result_json` into bounded chunks; only the last
/// carries the terminal envelope (present with its bus fields empty in
/// T1 — the bus is not lit). Pure: the chunking contract is unit-
/// testable without a socket.
pub fn chunk_result(
    result_json: &[u8],
    frame_budget: usize,
    is_error: bool,
    request_id: &str,
) -> Vec<ReplyChunk> {
    let budget = frame_budget.max(1);
    let total_bytes = result_json.len() as u64;
    let terminal = |is_error| {
        Some(TerminalEnvelope {
            is_error,
            agent_id: String::new(),
            digest: String::new(),
            total_bytes,
            request_id: request_id.to_string(),
        })
    };
    if result_json.is_empty() {
        return vec![ReplyChunk {
            data: Vec::new(),
            seq: 0,
            terminal: terminal(is_error),
        }];
    }
    let n = result_json.chunks(budget).count();
    result_json
        .chunks(budget)
        .enumerate()
        .map(|(i, data)| ReplyChunk {
            data: data.to_vec(),
            seq: i as u64,
            terminal: (i + 1 == n).then(|| terminal(is_error)).flatten(),
        })
        .collect()
}

/// Reassemble streamed chunks into the complete `result_json` bytes.
/// Any gap — missing or early terminal, out-of-order `seq`, a
/// `total_bytes` mismatch — is NO result, never a partial one.
pub fn reassemble(chunks: &[ReplyChunk]) -> Result<(Vec<u8>, TerminalEnvelope), String> {
    let last = chunks
        .last()
        .ok_or_else(|| "no chunks: stream ended without a result".to_string())?;
    let terminal = last
        .terminal
        .clone()
        .ok_or_else(|| "stream ended without a terminal envelope: no result".to_string())?;
    let mut bytes = Vec::with_capacity(terminal.total_bytes as usize);
    for (i, c) in chunks.iter().enumerate() {
        if c.seq != i as u64 {
            return Err(format!("chunk seq {} at position {i}: out of order", c.seq));
        }
        if i + 1 != chunks.len() && c.terminal.is_some() {
            return Err(format!("terminal envelope on non-final chunk {}", c.seq));
        }
        bytes.extend_from_slice(&c.data);
    }
    if bytes.len() as u64 != terminal.total_bytes {
        return Err(format!(
            "reassembled {} bytes, terminal envelope says {}",
            bytes.len(),
            terminal.total_bytes
        ));
    }
    Ok((bytes, terminal))
}

/// Drain one streaming verb reply into its reassembled result. A stream
/// error or a missing terminal is an error here, not a partial body.
pub async fn collect(
    mut stream: tonic::Streaming<ReplyChunk>,
) -> Result<(Vec<u8>, TerminalEnvelope), Status> {
    let mut chunks = Vec::new();
    while let Some(chunk) = stream.message().await? {
        chunks.push(chunk);
    }
    reassemble(&chunks).map_err(Status::data_loss)
}

/// Serve the gRPC front-end on an already-bound listener until it fails
/// or the task is dropped, with the default frame budget.
pub async fn serve(
    app: Arc<AppState>,
    listener: tokio::net::TcpListener,
) -> Result<(), tonic::transport::Error> {
    serve_with(app, listener, DEFAULT_FRAME_BUDGET_BYTES).await
}

/// Serve with an explicit reply frame budget (`[grpc] frame_budget_bytes`).
pub async fn serve_with(
    app: Arc<AppState>,
    listener: tokio::net::TcpListener,
    frame_budget: usize,
) -> Result<(), tonic::transport::Error> {
    let svc = pb::braind_server::BraindServer::new(BraindService {
        app,
        frame_budget: frame_budget.max(1),
    })
    .max_decoding_message_size(MAX_MESSAGE_BYTES)
    .max_encoding_message_size(MAX_MESSAGE_BYTES);
    tonic::transport::Server::builder()
        .add_service(svc)
        .serve_with_incoming(tokio_stream::wrappers::TcpListenerStream::new(listener))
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
    let listener = tokio::net::TcpListener::bind(addrs[0])
        .await
        .map_err(|e| format!("bind {}: {e}", addrs[0]))?;
    serve_with(app, listener, frame_budget)
        .await
        .map_err(|e| format!("grpc serve: {e}"))
}

struct BraindService {
    app: Arc<AppState>,
    frame_budget: usize,
}

type ReplyStream = Pin<Box<dyn Stream<Item = Result<ReplyChunk, Status>> + Send>>;

impl BraindService {
    /// One verb, whichever RPC named it: parse `args_json` (malformed
    /// JSON is a transport refusal BEFORE dispatch), drive
    /// `tools::dispatch`, stream the chunked result. Tool refusals stay
    /// results (`is_error` on the terminal chunk), mirroring MCP
    /// `isError`; only transport failures become statuses.
    async fn verb(
        &self,
        name: &str,
        request: Request<VerbRequest>,
    ) -> Result<Response<ReplyStream>, Status> {
        let req = request.into_inner();
        let args: Value = if req.args_json.trim().is_empty() {
            json!({})
        } else {
            serde_json::from_str(&req.args_json).map_err(|e| {
                Status::invalid_argument(format!("args_json is not valid JSON: {e}"))
            })?
        };
        let (result_json, is_error) =
            match tools::dispatch(&self.app, &req.session_id, name, args).await {
                Ok(body) => (body.to_string(), false),
                Err(e) => (json!({ "error": e.to_string() }).to_string(), true),
            };
        let chunks = chunk_result(
            result_json.as_bytes(),
            self.frame_budget,
            is_error,
            &req.request_id,
        );
        Ok(Response::new(
            Box::pin(tokio_stream::iter(chunks.into_iter().map(Ok))) as ReplyStream,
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
}
