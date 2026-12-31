//! Streamable-HTTP MCP endpoint (DESIGN-v1 §8): plain JSON-RPC responses
//! on `POST /mcp`, bearer-gated, with sessions riding the transport's own
//! `Mcp-Session-Id` — assigned at `initialize`, echoed by conforming
//! clients on every request. No custom headers, no bootstrap hooks.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use serde_json::{json, Value};

use crate::state::AppState;
use crate::tools;

#[derive(Clone)]
pub struct Serve {
    pub app: Arc<AppState>,
    pub token: Arc<str>,
}

pub fn router(app: Arc<AppState>, token: String) -> Router {
    let serve = Serve {
        app,
        token: token.into(),
    };
    Router::new()
        .route("/mcp", post(handle_mcp))
        .route("/healthz", get(|| async { "ok" }))
        .with_state(serve)
}

/// Constant-time bearer comparison: a timing oracle on the token would
/// undo the 0600 file permissions.
fn token_ok(headers: &HeaderMap, expected: &str) -> bool {
    let presented = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("");
    crate::constant_time_eq(presented.as_bytes(), expected.as_bytes())
}

fn rpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

/// The refusal for a message that is neither a request nor a
/// notification: a batch (not supported), a bare value, or an object with
/// no `id` and no `method`. It is answered so that it is never mistaken
/// for a notification and dropped with the sender still waiting. `None`
/// for a message to handle.
pub(crate) fn refuse_malformed(msg: &Value) -> Option<Value> {
    let reason = match msg {
        Value::Object(m)
            if m.contains_key("id") || m.get("method").is_some_and(Value::is_string) =>
        {
            return None
        }
        Value::Array(_) => "batch requests are not supported; send one message at a time",
        _ => "not a JSON-RPC request or notification",
    };
    Some(rpc_error(
        Value::Null,
        -32600,
        &format!("invalid request: {reason}"),
    ))
}

/// One tool result. The T3d envelope digest rides ONLY as
/// `content[1]` `{type: text}` when present and non-empty — absent
/// digest means no second item at all (the pre-bus reply shape),
/// and `content[0].text` / `isError` are always the bare dispatch
/// outcome, byte-unchanged (item 37; mirrors the shim's
/// `tool_result_with_digest`).
fn tool_result_with_digest(
    id: Value,
    body: Value,
    is_error: bool,
    digest: Option<String>,
) -> Value {
    let mut content = vec![json!({ "type": "text", "text": body.to_string() })];
    if let Some(digest) = digest.filter(|d| !d.trim().is_empty()) {
        content.push(json!({ "type": "text", "text": digest }));
    }
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": { "content": content, "isError": is_error }
    })
}

/// The legacy envelope digest for a settled `tools/call`: the ONE
/// P1 envelope render the gRPC terminal envelope stamps
/// ([`AppState::envelope_digest`] +
/// [`crate::bus::render_envelope_digest`], seam-clamped; the
/// durable Session's subscriptions/cursor — no legacy-only
/// state), so this string is byte-identical to the shim's
/// `content[1]` for the same session state. A session that can
/// have no inbox — no subscriptions and no registered agent —
/// skips the scan entirely (the unregistered legacy shape keeps
/// the pre-bus reply bytes). Two failure shapes, neither of which
/// may fail the verb: a resync the stored cursor can no longer
/// honor rides as the loud resync line (the legacy surface has no
/// Session stream to surface it, so the envelope is the only
/// non-silent seam); anything else logs and rides as the bounded
/// unavailable notice, never as an absent digest.
async fn legacy_envelope_digest(app: &AppState, session_id: &str, tool: &str) -> Option<String> {
    let session = app.session_snapshot(session_id);
    if session.subscriptions.is_empty() && session.agent_id.is_none() {
        return None;
    }
    match app.envelope_digest(session_id).await {
        Ok(digest) => {
            let rendered = crate::bus::render_envelope_digest(&digest);
            (!rendered.is_empty()).then_some(rendered)
        }
        Err(crate::bus::BusError::ResyncRequired { reason, .. }) => {
            Some(crate::bus::render_resync_envelope(&reason))
        }
        Err(e) => {
            tracing::warn!(
                session = %session_id, tool = tool, error = %e,
                "legacy envelope digest unavailable"
            );
            Some(crate::bus::render_digest_unavailable(&e.to_string()))
        }
    }
}

async fn handle_mcp(State(serve): State<Serve>, headers: HeaderMap, body: Bytes) -> Response {
    if !token_ok(&headers, &serve.token) {
        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    let req: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => {
            return axum::Json(rpc_error(Value::Null, -32700, &format!("parse error: {e}")))
                .into_response()
        }
    };
    if let Some(refusal) = refuse_malformed(&req) {
        return axum::Json(refusal).into_response();
    }
    let id = req.get("id").cloned().unwrap_or(Value::Null);
    let method = req.get("method").and_then(|m| m.as_str()).unwrap_or("");

    // Notifications (no id) get 202 Accepted per streamable HTTP.
    if req.get("id").is_none() {
        return StatusCode::ACCEPTED.into_response();
    }

    let session_id = headers
        .get("mcp-session-id")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();

    match method {
        "initialize" => {
            let new_session = ulid::Ulid::new().to_string();
            let client_version = req
                .pointer("/params/protocolVersion")
                .and_then(|v| v.as_str())
                .unwrap_or("2025-03-26");
            let result = json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "protocolVersion": client_version,
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "braind", "version": env!("CARGO_PKG_VERSION") },
                    "instructions": tools::MCP_SERVER_INSTRUCTIONS,
                }
            });
            ([("Mcp-Session-Id", new_session)], axum::Json(result)).into_response()
        }
        "ping" => axum::Json(json!({ "jsonrpc": "2.0", "id": id, "result": {} })).into_response(),
        "tools/list" => axum::Json(
            json!({ "jsonrpc": "2.0", "id": id, "result": { "tools": tools::schemas() } }),
        )
        .into_response(),
        "tools/call" => {
            let name = req
                .pointer("/params/name")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let args = req
                .pointer("/params/arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            let outcome = tools::dispatch(&serve.app, &session_id, name, args).await;
            // T3d (item 37): after the dispatch settles, the same
            // envelope digest the shim carries rides as content[1]
            // — on refusals too, exactly like the gRPC terminal
            // envelope. Only tools/call reaches here; initialize /
            // ping / tools/list and JSON-RPC errors never digest.
            let digest = legacy_envelope_digest(&serve.app, &session_id, name).await;
            let resp = match outcome {
                Ok(body) => tool_result_with_digest(id, body, false, digest),
                Err(e) => {
                    tool_result_with_digest(id, json!({ "error": e.to_string() }), true, digest)
                }
            };
            axum::Json(resp).into_response()
        }
        other => {
            axum::Json(rpc_error(id, -32601, &format!("unknown method {other:?}"))).into_response()
        }
    }
}
