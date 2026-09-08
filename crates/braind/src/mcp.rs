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
    let (a, b) = (presented.as_bytes(), expected.as_bytes());
    if a.len() != b.len() || b.is_empty() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn rpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn tool_result(id: Value, body: Value, is_error: bool) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": {
            "content": [{ "type": "text", "text": body.to_string() }],
            "isError": is_error,
        }
    })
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
                }
            });
            ([("Mcp-Session-Id", new_session)], axum::Json(result)).into_response()
        }
        "ping" => axum::Json(json!({ "jsonrpc": "2.0", "id": id, "result": {} })).into_response(),
        "tools/list" => {
            axum::Json(json!({ "jsonrpc": "2.0", "id": id, "result": { "tools": tool_schemas() } }))
                .into_response()
        }
        "tools/call" => {
            let name = req
                .pointer("/params/name")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let args = req
                .pointer("/params/arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            let outcome = dispatch(&serve.app, &session_id, name, args).await;
            let resp = match outcome {
                Ok(body) => tool_result(id, body, false),
                Err(e) => tool_result(id, json!({ "error": e.to_string() }), true),
            };
            axum::Json(resp).into_response()
        }
        other => {
            axum::Json(rpc_error(id, -32601, &format!("unknown method {other:?}"))).into_response()
        }
    }
}

async fn dispatch(
    app: &Arc<AppState>,
    session_id: &str,
    name: &str,
    args: Value,
) -> tools::Result<Value> {
    match name {
        "attach" => tools::attach(app, session_id, args).await,
        "detach" => tools::detach(app, session_id, args).await,
        "discover" => tools::discover(app, session_id, args).await,
        "delete" => tools::delete(app, session_id, args).await,
        "think" => tools::think(app, session_id, args).await,
        "learn" => tools::learn(app, session_id, args).await,
        "relearn" => tools::relearn(app, session_id, args).await,
        "forget" => tools::forget(app, session_id, args).await,
        "plan" => tools::plan(app, session_id, args).await,
        other => Err(tools::ToolError::Refused(format!("unknown tool {other:?}"))),
    }
}

fn tool_schemas() -> Value {
    let str_ty = |d: &str| json!({ "type": "string", "description": d });
    let str_arr =
        |d: &str| json!({ "type": "array", "items": { "type": "string" }, "description": d });
    json!([
        {
            "name": "attach",
            "description": "Bind brain partitions to this session, composing its merged search space. create:true creates-then-attaches; write names the session's learn target.",
            "inputSchema": { "type": "object", "properties": {
                "brains": str_arr("brain names (hierarchical: plan/foo) or prefix subscriptions with a trailing slash (plan/)"),
                "cwd": str_ty("repo path for auto-discovery (.braind/brain.toml)"),
                "auto": { "type": "boolean" },
                "window": { "type": "integer", "description": "retrieval window override in days; 0 = unbounded" },
                "create": { "type": "boolean" },
                "write": str_ty("default learn target (must be attached)"),
            }, "additionalProperties": false }
        },
        {
            "name": "detach",
            "description": "Unbind brains from this session.",
            "inputSchema": { "type": "object", "properties": { "brains": str_arr("names or prefixes to detach") }, "required": ["brains"], "additionalProperties": false }
        },
        {
            "name": "discover",
            "description": "List registered brain partitions with manifest detail; rescan rebuilds the catalog from disk (how a copied-in partition appears).",
            "inputSchema": { "type": "object", "properties": {
                "query": str_ty("substring filter on name/description (semantic ranking lands in P5)"),
                "rescan": { "type": "boolean" },
            }, "additionalProperties": false }
        },
        {
            "name": "delete",
            "description": "Retire a partition: closes handles, removes its directory, updates the catalog. confirm must echo the brain name.",
            "inputSchema": { "type": "object", "properties": {
                "brain": str_ty("brain to delete"),
                "confirm": str_ty("must equal brain"),
            }, "required": ["brain", "confirm"], "additionalProperties": false }
        },
        {
            "name": "think",
            "description": "Search the session's merged space (query mode) or follow one pointer (ref mode). Results are typed pointers (ref, source, follow hint, leads) with a source-specific payload.",
            "inputSchema": { "type": "object", "properties": {
                "query": str_ty("search query"),
                "ref": str_ty("pointer to follow: brain:entity (record), brain:entity#n or #a-b (chunk / range), brain:items:<id> (row)"),
                "view": str_ty("follow view — records/chunks: context (default for a chunk) | section | outline | record (default for a record) | evidence | chain; rows: row"),
                "before": { "type": "integer", "description": "context view: chunks before the focus (default 2)" },
                "after": { "type": "integer", "description": "context view: chunks after the focus (default 2)" },
                "section": str_ty("section view: a breadcrumb substring"),
                "n": { "type": "integer" },
                "brains": str_arr("explicit search set — names or prefixes (overrides the session attach set)"),
                "filter": { "type": "object", "properties": {
                    "kind": str_ty("record kind"),
                    "topics": str_arr("taxonomy paths; parents match subtrees"),
                    "tags": str_arr("free-form tags"),
                    "min_confidence": { "type": "number" },
                    "window": { "type": "integer", "description": "days; 0 = unbounded" },
                }, "additionalProperties": false },
                "budget_tokens": { "type": "integer" },
                "offset": { "type": "integer" },
                "focus": str_ty("brain to report focus telemetry for"),
            }, "additionalProperties": false }
        },
        {
            "name": "learn",
            "description": "Write a new record (version 1 of a new entity). brain defaults to the session's write target and refuses when neither is set.",
            "inputSchema": { "type": "object", "properties": {
                "brain": str_ty("target brain"),
                "title": str_ty("unique among current records"),
                "body": str_ty("markdown body"),
                "kind": str_ty("fact | procedure | insight | decision | metric | episode | source | skill | persona"),
                "topics": str_arr("taxonomy paths"),
                "tags": str_arr("free-form tags"),
                "evidence": { "type": "array", "description": "evidence objects" },
                "links": { "type": "array", "description": "[rel, brain:entity_id] pairs" },
                "confidence": { "type": "number" },
                "tier": str_ty("seed | learned"),
            }, "required": ["title", "body", "kind"], "additionalProperties": false }
        },
        {
            "name": "relearn",
            "description": "Revise a record (changes + reason appends a new current version) OR report an outcome (used | misleading | stale) as feedback. Not both.",
            "inputSchema": { "type": "object", "properties": {
                "ref": str_ty("brain:entity_id"),
                "changes": { "type": "object", "properties": {
                    "title": { "type": "string" }, "body": { "type": "string" },
                    "topics": { "type": "array", "items": { "type": "string" } },
                    "tags": { "type": "array", "items": { "type": "string" } },
                    "confidence": { "type": "number" },
                    "evidence": { "type": "array" },
                    "links": { "type": "array" },
                }, "additionalProperties": false },
                "reason": str_ty("why this revision exists (required with changes)"),
                "outcome": str_ty("used | misleading | stale"),
            }, "required": ["ref"], "additionalProperties": false }
        },
        {
            "name": "plan",
            "description": "The plan ledger, one verb: exact operational state (items, deps, events, refs). An assignment is brain + id, fetched exact via get — the dispatch contract.",
            "inputSchema": { "type": "object", "properties": {
                "brain": str_ty("the plan's brain"),
                "op": str_ty("add | update | get | list | link"),
                "item_type": str_ty("short slug (phase, bug, task, ...)"),
                "title": str_ty("item title"),
                "description": str_ty("the embedded, searchable part"),
                "priority": { "type": "integer" },
                "requires": { "type": "array", "items": { "type": "integer" }, "description": "dependency item ids" },
                "data": { "type": "object", "description": "JSON escape hatch" },
                "id": { "type": "integer" },
                "status": str_ty("open | in_progress | blocked | done | dropped"),
                "add_refs": { "type": "array", "description": "[type, ref] pairs wiring commits/records/files to the task" },
                "note": str_ty("event note on a status change"),
                "expect_status": str_ty("CAS guard: refuse unless current status matches"),
                "ready": { "type": "boolean", "description": "list only the derived frontier (open, deps done)" },
            }, "required": ["brain", "op"], "additionalProperties": false }
        },
        {
            "name": "forget",
            "description": "Retire a record with a tombstone version. hard schedules physical drop at the next compaction.",
            "inputSchema": { "type": "object", "properties": {
                "ref": str_ty("brain:entity_id"),
                "reason": str_ty("why"),
                "hard": { "type": "boolean" },
            }, "required": ["ref", "reason"], "additionalProperties": false }
        },
    ])
}
