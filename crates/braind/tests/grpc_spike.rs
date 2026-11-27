//! T0 spike (plan/braind-next item 3): one tonic `braind.v1` unary call
//! with `args_json`/`result_json` reaches `tools::dispatch` — the same
//! seam `mcp.rs` drives — without touching any verb handler. Feature-
//! gated: the default build has no gRPC surface at all.
#![cfg(feature = "grpc")]

use std::sync::Arc;

use brain_embed::hash_embed::HashEmbedder;
use brain_store::BraindHome;
use braind::config::Config;
use braind::grpc::{connect, serve, CallRequest, Client, Request};
use braind::state::AppState;
use serde_json::{json, Value};

/// One unary verb call; returns the parsed `result_json` and whether the
/// tool refused (the MCP `isError` channel, not a transport status).
async fn call(client: &mut Client, session: &str, verb: &str, args: Value) -> (Value, bool) {
    let resp = client
        .call(Request::new(CallRequest {
            verb: verb.to_string(),
            session_id: session.to_string(),
            args_json: args.to_string(),
        }))
        .await
        .unwrap_or_else(|s| panic!("{verb} transport error: {s}"))
        .into_inner();
    (
        serde_json::from_str(&resp.result_json).unwrap(),
        resp.is_error,
    )
}

#[tokio::test]
async fn grpc_call_reaches_tools_dispatch() {
    let home = tempfile::tempdir().unwrap();
    let mut config = Config::default();
    config.origin.user = Some("tester".into());
    config.origin.host = Some("testhost".into());
    let e = Arc::new(HashEmbedder::new(64));
    let state = AppState::open(BraindHome::new(home.path()), config, e.clone(), e).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { serve(state, listener).await.unwrap() });
    let mut client = connect(&format!("http://{addr}")).await.unwrap();

    let s = "grpc-session";
    let (body, is_error) = call(
        &mut client,
        s,
        "attach",
        json!({ "brains": ["notes"], "create": true, "write": "notes",
                "description": "grpc spike notes" }),
    )
    .await;
    assert!(!is_error, "attach refused: {body}");

    // No `brain`: lands only if the session's write target carried through
    // the gRPC front-end into dispatch, exactly as over /mcp.
    let (body, is_error) = call(
        &mut client,
        s,
        "learn",
        json!({ "title": "tonic reaches dispatch", "kind": "fact",
                "body": "a tonic unary call drove tools dispatch unchanged" }),
    )
    .await;
    assert!(!is_error, "learn refused: {body}");
    assert_eq!(body["rev"], 1);

    let (body, is_error) = call(
        &mut client,
        s,
        "think",
        json!({ "query": "tonic unary dispatch" }),
    )
    .await;
    assert!(!is_error, "think refused: {body}");
    assert_eq!(body["results"][0]["title"], "tonic reaches dispatch");

    // A tool refusal is an is_error result, not a tonic Status — the same
    // channel distinction /mcp keeps (isError vs JSON-RPC error).
    let (body, is_error) = call(&mut client, s, "maintenance", json!({})).await;
    assert!(is_error, "unknown verb must refuse: {body}");
    assert!(
        body["error"].as_str().unwrap().contains("unknown tool"),
        "{body}"
    );

    // Malformed args_json never reaches dispatch: a transport-level
    // InvalidArgument status instead.
    let status = client
        .call(Request::new(CallRequest {
            verb: "think".into(),
            session_id: s.into(),
            args_json: "not json".into(),
        }))
        .await
        .unwrap_err();
    assert_eq!(
        status.code(),
        braind::grpc::Code::InvalidArgument,
        "{status}"
    );
}
