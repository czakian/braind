//! T0 spike (plan/braind-next item 3): a tonic `braind.v1` front-end that
//! drives [`crate::tools::dispatch`] — the exact seam `mcp.rs` drives —
//! with `args_json`/`result_json`, so no verb handler changes. Feature-
//! gated (`grpc`) and NOT wired into `braind serve`: the daemon's default
//! build and its connect/MCP behavior are unchanged. Dual-serving beside
//! `/mcp` is T1 work.

use std::sync::Arc;

use serde_json::{json, Value};
use tonic::{Response, Status};

use crate::state::AppState;
use crate::tools;

#[allow(clippy::double_must_use)]
pub mod pb {
    include!(concat!(env!("OUT_DIR"), "/braind.v1.rs"));
}

pub use pb::{CallRequest, CallResponse};
pub use tonic::{Code, Request};

/// The generated client over a plain HTTP/2 channel.
pub type Client = pb::braind_client::BraindClient<tonic::transport::Channel>;

/// Connect a spike client (`http://127.0.0.1:<port>`).
pub async fn connect(addr: &str) -> Result<Client, tonic::transport::Error> {
    Client::connect(addr.to_string()).await
}

/// Serve the spike front-end on an already-bound listener until it fails
/// or the task is dropped.
pub async fn serve(
    app: Arc<AppState>,
    listener: tokio::net::TcpListener,
) -> Result<(), tonic::transport::Error> {
    tonic::transport::Server::builder()
        .add_service(pb::braind_server::BraindServer::new(BraindService { app }))
        .serve_with_incoming(tokio_stream::wrappers::TcpListenerStream::new(listener))
        .await
}

struct BraindService {
    app: Arc<AppState>,
}

#[tonic::async_trait]
impl pb::braind_server::Braind for BraindService {
    async fn call(&self, request: Request<CallRequest>) -> Result<Response<CallResponse>, Status> {
        let req = request.into_inner();
        // Empty args means {} exactly as a missing MCP `arguments` does;
        // malformed JSON never reaches dispatch (a transport refusal).
        let args: Value = if req.args_json.trim().is_empty() {
            json!({})
        } else {
            serde_json::from_str(&req.args_json).map_err(|e| {
                Status::invalid_argument(format!("args_json is not valid JSON: {e}"))
            })?
        };
        // Tool refusals stay results (is_error), mirroring the MCP isError
        // channel in mcp.rs; only transport failures become statuses.
        let resp = match tools::dispatch(&self.app, &req.session_id, &req.verb, args).await {
            Ok(body) => CallResponse {
                result_json: body.to_string(),
                is_error: false,
            },
            Err(e) => CallResponse {
                result_json: json!({ "error": e.to_string() }).to_string(),
                is_error: true,
            },
        };
        Ok(Response::new(resp))
    }
}
