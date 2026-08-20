//! Daemon hardening tests (DESIGN-v1 §10 P3): the MCP surface end to end
//! against a hash-embedder AppState — refusal semantics, session
//! isolation, cross-session read-after-write, two-daemon exclusion.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use brain_embed::hash_embed::HashEmbedder;
use brain_store::BraindHome;
use braind::config::Config;
use braind::state::AppState;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::util::ServiceExt;

const TOKEN: &str = "test-token";

struct Harness {
    router: axum::Router,
    _home: tempfile::TempDir,
}

fn harness() -> Harness {
    let home = tempfile::tempdir().unwrap();
    let embedder = Arc::new(HashEmbedder::new(64));
    let state = AppState::open(
        BraindHome::new(home.path()),
        Config::default(),
        embedder.clone(),
        embedder,
    )
    .unwrap();
    Harness {
        router: braind::mcp::router(state, TOKEN.to_string()),
        _home: home,
    }
}

async fn raw(
    h: &Harness,
    token: Option<&str>,
    session: Option<&str>,
    body: Value,
) -> (StatusCode, Option<String>, Value) {
    let mut req = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header("content-type", "application/json");
    if let Some(t) = token {
        req = req.header("authorization", format!("Bearer {t}"));
    }
    if let Some(s) = session {
        req = req.header("mcp-session-id", s);
    }
    let resp = h
        .router
        .clone()
        .oneshot(req.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let session_header = resp
        .headers()
        .get("mcp-session-id")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, session_header, value)
}

/// tools/call returning the parsed body; panics on transport errors.
async fn call(h: &Harness, session: &str, tool: &str, args: Value) -> Value {
    let (status, _, resp) = raw(
        h,
        Some(TOKEN),
        Some(session),
        json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": { "name": tool, "arguments": args } }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let is_error = resp
        .pointer("/result/isError")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let text = resp
        .pointer("/result/content/0/text")
        .and_then(|v| v.as_str())
        .unwrap_or("{}");
    let body: Value = serde_json::from_str(text).unwrap_or(Value::Null);
    assert!(!is_error, "{tool} refused: {body}");
    body
}

/// tools/call expected to REFUSE; returns the refusal message.
async fn call_err(h: &Harness, session: &str, tool: &str, args: Value) -> String {
    let (status, _, resp) = raw(
        h,
        Some(TOKEN),
        Some(session),
        json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": { "name": tool, "arguments": args } }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let is_error = resp
        .pointer("/result/isError")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    assert!(is_error, "{tool} unexpectedly succeeded: {resp}");
    resp.pointer("/result/content/0/text")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string()
}

#[tokio::test]
async fn bearer_auth_gates_mcp_but_not_health() {
    let h = harness();
    let (status, _, _) = raw(
        &h,
        None,
        None,
        json!({"jsonrpc":"2.0","id":1,"method":"ping"}),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _, _) = raw(
        &h,
        Some("wrong"),
        None,
        json!({"jsonrpc":"2.0","id":1,"method":"ping"}),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let resp = h
        .router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/healthz")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
}

#[tokio::test]
async fn initialize_assigns_a_transport_session() {
    let h = harness();
    let (status, session, resp) = raw(
        &h,
        Some(TOKEN),
        None,
        json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": { "protocolVersion": "2025-06-18", "capabilities": {} } }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(session.is_some(), "initialize must assign Mcp-Session-Id");
    assert_eq!(
        resp.pointer("/result/serverInfo/name")
            .and_then(|v| v.as_str()),
        Some("braind")
    );
}

#[tokio::test]
async fn learn_think_roundtrip_with_leads_and_expand() {
    let h = harness();
    let s = "session-a";
    call(
        &h,
        s,
        "attach",
        json!({ "brains": ["proj"], "create": true, "write": "proj" }),
    )
    .await;

    let learned = call(
        &h,
        s,
        "learn",
        json!({
            "title": "tokio channels",
            "body": "tokio mpsc channels beat crossbeam for async fan-in",
            "kind": "insight",
            "topics": ["rust/async"],
        }),
    )
    .await;
    let r = learned["ref"].as_str().unwrap().to_string();
    assert!(r.starts_with("proj:"));
    assert_eq!(learned["rev"], 1);

    let resp = call(
        &h,
        s,
        "think",
        json!({ "query": "tokio mpsc async fan-in" }),
    )
    .await;
    assert_eq!(resp["results"][0]["title"], "tokio channels");
    assert_eq!(resp["results"][0]["record"], r);

    // Subtree topic filter matches the parent path.
    let resp = call(
        &h,
        s,
        "think",
        json!({ "query": "tokio", "filter": { "topics": ["rust"] } }),
    )
    .await;
    assert_eq!(resp["results"].as_array().unwrap().len(), 1);

    // Expand: record view carries the body; chain shows one rev.
    let rec = call(&h, s, "think", json!({ "ref": r, "view": "record" })).await;
    assert_eq!(rec["title"], "tokio channels");
    assert!(rec["body"].as_str().unwrap().contains("crossbeam"));
    let chain = call(&h, s, "think", json!({ "ref": r, "view": "chain" })).await;
    assert_eq!(chain["current_rev"], 1);
    assert_eq!(chain["versions"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn writes_are_read_after_write_visible_across_sessions() {
    let h = harness();
    call(
        &h,
        "writer",
        "attach",
        json!({ "brains": ["shared"], "create": true, "write": "shared" }),
    )
    .await;
    call(
        &h,
        "writer",
        "learn",
        json!({ "title": "fresh fact", "body": "the answer is forty two", "kind": "fact" }),
    )
    .await;

    // A DIFFERENT session, attached read-only, sees the write immediately.
    call(&h, "reader", "attach", json!({ "brains": ["shared"] })).await;
    let resp = call(
        &h,
        "reader",
        "think",
        json!({ "query": "answer forty two" }),
    )
    .await;
    assert_eq!(resp["results"][0]["title"], "fresh fact");
}

#[tokio::test]
async fn sessions_are_isolated_but_explicit_args_override() {
    let h = harness();
    call(
        &h,
        "a",
        "attach",
        json!({ "brains": ["brain-a"], "create": true, "write": "brain-a" }),
    )
    .await;
    call(
        &h,
        "b",
        "attach",
        json!({ "brains": ["brain-b"], "create": true, "write": "brain-b" }),
    )
    .await;
    call(
        &h,
        "a",
        "learn",
        json!({ "title": "in a", "body": "alpha content lives here", "kind": "fact" }),
    )
    .await;

    // Session b's default scope is brain-b only: no hits.
    let resp = call(&h, "b", "think", json!({ "query": "alpha content" })).await;
    assert!(resp["results"].as_array().unwrap().is_empty());

    // Session b's attach did not mutate session a's set.
    let resp = call(&h, "a", "think", json!({ "query": "alpha content" })).await;
    assert_eq!(resp["results"].as_array().unwrap().len(), 1);

    // Explicit args override the session scope (the sub-agent contract).
    let resp = call(
        &h,
        "b",
        "think",
        json!({ "query": "alpha content", "brains": ["brain-a"] }),
    )
    .await;
    assert_eq!(resp["results"].as_array().unwrap().len(), 1);

    // Detach empties b's scope; bare think then refuses loudly.
    call(&h, "b", "detach", json!({ "brains": ["brain-b"] })).await;
    let msg = call_err(&h, "b", "think", json!({ "query": "anything" })).await;
    assert!(msg.contains("no brains attached"), "{msg}");
}

#[tokio::test]
async fn refusals_are_loud_and_specific() {
    let h = harness();
    let s = "session-r";
    call(
        &h,
        s,
        "attach",
        json!({ "brains": ["r"], "create": true, "write": "r" }),
    )
    .await;

    // Unknown argument key.
    let msg = call_err(&h, s, "think", json!({ "query": "x", "locus": true })).await;
    assert!(msg.contains("invalid arguments"), "{msg}");
    // Unknown kind.
    let msg = call_err(
        &h,
        s,
        "learn",
        json!({ "title": "t", "body": "b", "kind": "wisdom" }),
    )
    .await;
    assert!(msg.contains("unknown kind"), "{msg}");
    // Unknown tier.
    let msg = call_err(
        &h,
        s,
        "learn",
        json!({ "title": "t", "body": "b", "kind": "fact", "tier": "gold" }),
    )
    .await;
    assert!(msg.contains("unknown tier"), "{msg}");
    // n = 0 would spin a pager forever.
    let msg = call_err(&h, s, "think", json!({ "query": "x", "n": 0 })).await;
    assert!(msg.contains("n must be"), "{msg}");
    // query and ref together.
    let msg = call_err(&h, s, "think", json!({ "query": "x", "ref": "r:y" })).await;
    assert!(msg.contains("not both"), "{msg}");
    // Unknown expand view.
    call(
        &h,
        s,
        "learn",
        json!({ "title": "v", "body": "b", "kind": "fact" }),
    )
    .await;
    let resp = call(&h, s, "think", json!({ "query": "b" })).await;
    let r = resp["results"][0]["record"].as_str().unwrap().to_string();
    let msg = call_err(&h, s, "think", json!({ "ref": r, "view": "hologram" })).await;
    assert!(msg.contains("unknown view"), "{msg}");
    // Unknown tool.
    let msg = call_err(&h, s, "maintenance", json!({})).await;
    assert!(msg.contains("unknown tool"), "{msg}");
    // Learn without a write target.
    let msg = call_err(
        &h,
        "fresh-session",
        "learn",
        json!({ "title": "t", "body": "b", "kind": "fact" }),
    )
    .await;
    assert!(msg.contains("no write target"), "{msg}");
}

#[tokio::test]
async fn title_dup_gate_relearn_and_forget_lifecycle() {
    let h = harness();
    let s = "session-l";
    call(
        &h,
        s,
        "attach",
        json!({ "brains": ["l"], "create": true, "write": "l" }),
    )
    .await;
    let learned = call(
        &h,
        s,
        "learn",
        json!({ "title": "the fact", "body": "first version body", "kind": "fact" }),
    )
    .await;
    let r = learned["ref"].as_str().unwrap().to_string();

    // Duplicate title refused against the CURRENT version.
    let msg = call_err(
        &h,
        s,
        "learn",
        json!({ "title": "the fact", "body": "other", "kind": "fact" }),
    )
    .await;
    assert!(msg.contains("already exists"), "{msg}");

    // Revision requires a reason.
    let msg = call_err(
        &h,
        s,
        "relearn",
        json!({ "ref": r, "changes": { "body": "second version body" } }),
    )
    .await;
    assert!(msg.contains("reason"), "{msg}");

    // Revision; newest wins in think and in expand.
    let rev = call(
        &h,
        s,
        "relearn",
        json!({ "ref": r, "changes": { "body": "second version body" }, "reason": "test update" }),
    )
    .await;
    assert_eq!(rev["rev"], 2);
    let rec = call(&h, s, "think", json!({ "ref": r })).await;
    assert!(rec["body"].as_str().unwrap().contains("second"));

    // changes + outcome together refused; unknown outcome refused.
    let msg = call_err(
        &h,
        s,
        "relearn",
        json!({ "ref": r, "changes": { "body": "x" }, "reason": "y", "outcome": "used" }),
    )
    .await;
    assert!(msg.contains("not both"), "{msg}");
    let msg = call_err(&h, s, "relearn", json!({ "ref": r, "outcome": "amazing" })).await;
    assert!(msg.contains("unknown outcome"), "{msg}");
    // Feedback outcome accepted.
    call(&h, s, "relearn", json!({ "ref": r, "outcome": "used" })).await;

    // Old title freed after a rename revision.
    call(
        &h,
        s,
        "relearn",
        json!({ "ref": r, "changes": { "title": "renamed fact" }, "reason": "rename" }),
    )
    .await;
    call(
        &h,
        s,
        "learn",
        json!({ "title": "the fact", "body": "new record under freed title", "kind": "fact" }),
    )
    .await;

    // Forget tombstones; the record leaves search and refuses further writes.
    call(
        &h,
        s,
        "forget",
        json!({ "ref": r, "reason": "test retire" }),
    )
    .await;
    let resp = call(&h, s, "think", json!({ "query": "second version body" })).await;
    assert!(resp["results"]
        .as_array()
        .unwrap()
        .iter()
        .all(|e| e["record"] != Value::String(r.clone())));
    let msg = call_err(&h, s, "relearn", json!({ "ref": r, "outcome": "used" })).await;
    assert!(msg.contains("no live record"), "{msg}");
}

#[tokio::test]
async fn discover_and_delete_flow() {
    let h = harness();
    let s = "session-d";
    call(
        &h,
        s,
        "attach",
        json!({ "brains": ["keep", "drop"], "create": true }),
    )
    .await;
    let listing = call(&h, s, "discover", json!({})).await;
    let names: Vec<&str> = listing["brains"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"keep") && names.contains(&"drop"));

    // Delete refuses without the echoed confirm.
    let msg = call_err(
        &h,
        s,
        "delete",
        json!({ "brain": "drop", "confirm": "dorp" }),
    )
    .await;
    assert!(msg.contains("confirm"), "{msg}");
    call(
        &h,
        s,
        "delete",
        json!({ "brain": "drop", "confirm": "drop" }),
    )
    .await;

    let listing = call(&h, s, "discover", json!({})).await;
    let names: Vec<&str> = listing["brains"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"keep") && !names.contains(&"drop"));

    // The deleted brain also left the session's default scope.
    let msg = call_err(&h, s, "think", json!({ "query": "x", "brains": ["drop"] })).await;
    assert!(!msg.is_empty());
}

#[test]
fn two_daemons_are_mutually_exclusive() {
    let home = tempfile::tempdir().unwrap();
    let first = braind::acquire_daemon_lock(home.path()).unwrap();
    let second = braind::acquire_daemon_lock(home.path());
    assert!(second.is_err(), "second daemon must be refused");
    drop(first);
    braind::acquire_daemon_lock(home.path()).expect("lock releases with the holder");
}
