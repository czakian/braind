//! T1 native G1 (plan/braind-next item 5): a scripted sequence over the
//! native tonic client against the eleven server-streaming verb RPCs,
//! compared with direct `tools::dispatch` on the SAME AppState (the dual
//! front-ends share one dispatch seam). Refusals ride the terminal
//! envelope; oversized replies chunk and reassemble byte-identical.
//! Real-shim G1 stays item 7.
#![cfg(feature = "grpc")]

use std::sync::Arc;

use brain_embed::hash_embed::HashEmbedder;
use brain_store::BraindHome;
use braind::config::Config;
use braind::grpc::{
    chunk_result, connect, reassemble, serve_with, Client, ReplyChunk, Request, VerbRequest,
};
use braind::state::AppState;
use braind::tools;
use futures::StreamExt;
use serde_json::{json, Value};

const BUDGET: usize = 512;

async fn raw_chunks(
    client: &mut Client,
    session: &str,
    verb: &str,
    args_json: String,
) -> Vec<ReplyChunk> {
    let req = || {
        Request::new(VerbRequest {
            session_id: session.to_string(),
            args_json: args_json.clone(),
            request_id: format!("g1-{verb}"),
        })
    };
    let resp = match verb {
        "attach" => client.attach(req()).await,
        "detach" => client.detach(req()).await,
        "discover" => client.discover(req()).await,
        "delete" => client.delete(req()).await,
        "think" => client.think(req()).await,
        "learn" => client.learn(req()).await,
        "relearn" => client.relearn(req()).await,
        "forget" => client.forget(req()).await,
        "plan" => client.plan(req()).await,
        "state" => client.state(req()).await,
        "query" => client.query(req()).await,
        other => panic!("test bug: unknown verb {other}"),
    }
    .unwrap_or_else(|s| panic!("{verb} transport error: {s}"));
    let mut stream = resp.into_inner();
    let mut chunks = Vec::new();
    while let Some(item) = stream.next().await {
        chunks.push(item.unwrap_or_else(|s| panic!("{verb} stream error: {s}")));
    }
    assert!(!chunks.is_empty(), "{verb}: empty stream is never a result");
    chunks
}

/// One verb call: reassembled result_json bytes + terminal is_error.
async fn call(client: &mut Client, session: &str, verb: &str, args: Value) -> (Vec<u8>, bool) {
    let chunks = raw_chunks(client, session, verb, args.to_string()).await;
    let (bytes, terminal) = reassemble(&chunks).unwrap_or_else(|e| panic!("{verb}: {e}"));
    assert_eq!(terminal.total_bytes as usize, bytes.len(), "{verb}");
    assert_eq!(terminal.request_id, format!("g1-{verb}"), "{verb}");
    // Bus envelope not lit yet in T1: present on terminal, fields empty.
    assert_eq!(terminal.agent_id, "", "{verb}");
    assert_eq!(terminal.digest, "", "{verb}");
    (bytes, terminal.is_error)
}

async fn call_ok(client: &mut Client, session: &str, verb: &str, args: Value) -> Value {
    let (bytes, is_error) = call(client, session, verb, args).await;
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert!(!is_error, "{verb} refused: {body}");
    body
}

#[test]
fn chunking_is_bounded_and_reassembles_byte_identical() {
    // Worst-case fixture: every byte JSON-escapes to six (\u0001).
    let data: Vec<u8> = "\u{0001}".repeat(5000).into_bytes();
    let escaped = serde_json::to_string(&String::from_utf8(data.clone()).unwrap()).unwrap();
    assert!(
        escaped.len() > data.len() * 5,
        "fixture must exercise 6x escape"
    );
    let chunks = chunk_result(escaped.as_bytes(), BUDGET, false, "r1");
    assert!(
        chunks.len() > 8,
        "oversized reply must chunk: {}",
        chunks.len()
    );
    for (i, c) in chunks.iter().enumerate() {
        assert_eq!(c.seq, i as u64);
        assert!(c.data.len() <= BUDGET, "chunk {i} over budget");
        assert_eq!(c.terminal.is_some(), i + 1 == chunks.len(), "chunk {i}");
    }
    let (bytes, terminal) = reassemble(&chunks).unwrap();
    assert_eq!(
        bytes,
        escaped.as_bytes(),
        "reassembly must be byte-identical"
    );
    assert!(!terminal.is_error);

    // Typical reply: exactly one chunk with terminal envelope present.
    let chunks = chunk_result(b"{}", BUDGET, true, "r2");
    assert_eq!(chunks.len(), 1);
    let t = chunks[0].terminal.as_ref().unwrap();
    assert!(t.is_error && t.agent_id.is_empty() && t.digest.is_empty());

    // No terminal = no result (mid-stream failure), never partial.
    let mut bad = chunk_result(b"abcdef", 2, false, "r3");
    bad.pop();
    assert!(reassemble(&bad).is_err());
    // Out-of-order refuses too.
    let mut bad = chunk_result(b"abcdef", 2, false, "r3");
    bad.swap(0, 1);
    assert!(reassemble(&bad).is_err());
}

#[tokio::test]
async fn native_g1_scripted_sequence_matches_dispatch() {
    let home = tempfile::tempdir().unwrap();
    let mut config = Config::default();
    config.origin.user = Some("tester".into());
    config.origin.host = Some("testhost".into());
    let e = Arc::new(HashEmbedder::new(64));
    let state = AppState::open(BraindHome::new(home.path()), config, e.clone(), e).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let serve_state = state.clone();
    tokio::spawn(async move { serve_with(serve_state, listener, BUDGET).await.unwrap() });
    let mut client = connect(&format!("http://{addr}")).await.unwrap();
    let s = "g1-session";

    // attach (write via gRPC; session state must be the dispatch session).
    call_ok(
        &mut client,
        s,
        "attach",
        json!({
        "brains": ["notes", "plan/x"], "create": true, "write": "notes",
        "description": "g1 notes" }),
    )
    .await;

    // learn with quote + U+0001 size/escape fixture.
    let body_text = "he said \"hi\" \u{0001} then \u{0001}\u{0001} — café";
    let learned = call_ok(
        &mut client,
        s,
        "learn",
        json!({
        "title": "quote fixture", "kind": "fact", "body": body_text }),
    )
    .await;
    let r = learned["ref"].as_str().unwrap().to_string();

    // think (record view): gRPC bytes == direct dispatch bytes, verbatim.
    let (grpc_bytes, is_error) = call(
        &mut client,
        s,
        "think",
        json!({ "ref": r.clone(), "view": "record" }),
    )
    .await;
    assert!(!is_error);
    let direct = tools::dispatch(
        &state,
        s,
        "think",
        json!({ "ref": r.clone(), "view": "record" }),
    )
    .await
    .unwrap();
    assert_eq!(
        grpc_bytes,
        direct.to_string().into_bytes(),
        "gRPC result_json must be byte-identical to dispatch body"
    );
    let rec: Value = serde_json::from_slice(&grpc_bytes).unwrap();
    assert_eq!(
        rec["body"], body_text,
        "quote/U+0001 fixture must round-trip"
    );

    // relearn via gRPC.
    let rev = call_ok(
        &mut client,
        s,
        "relearn",
        json!({
        "ref": r.clone(),
        "changes": { "body": "second \"version\" \u{0001}" },
        "reason": "g1 update" }),
    )
    .await;
    assert_eq!(rev["rev"], 2);

    // plan: seed a huge ledger, then a chunked list vs dispatch.
    let mut first_id = None;
    for i in 0..60 {
        let item = call_ok(
            &mut client,
            s,
            "plan",
            json!({
                "brain": "plan/x", "op": "add", "item_type": "task",
                "title": format!("fixture item {i:03} \"quoted\""),
                "description": format!("payload {i} \u{0001} {}", "x".repeat(120)),
            }),
        )
        .await;
        first_id.get_or_insert(item["id"].as_i64().unwrap());
    }
    let chunks = raw_chunks(
        &mut client,
        s,
        "plan",
        json!({ "brain": "plan/x", "op": "list" }).to_string(),
    )
    .await;
    assert!(
        chunks.len() > 8,
        "huge plan list must stream in chunks: {}",
        chunks.len()
    );
    for c in &chunks {
        assert!(c.data.len() <= BUDGET);
    }
    let (list_bytes, _t) = reassemble(&chunks).unwrap();
    assert!(
        list_bytes.len() > 8192,
        "fixture must actually be oversized"
    );
    let direct = tools::dispatch(
        &state,
        s,
        "plan",
        json!({ "brain": "plan/x", "op": "list" }),
    )
    .await
    .unwrap();
    assert_eq!(
        list_bytes,
        direct.to_string().into_bytes(),
        "chunked plan list must reassemble byte-identical to dispatch"
    );

    // state + query via gRPC.
    call_ok(
        &mut client,
        s,
        "state",
        json!({
        "brain": "plan/x", "op": "declare", "collection": "decisions",
        "schema": { "fields": [{ "name": "title", "kind": "string",
                                  "required": true, "project": true }] },
        "description": "g1 decisions" }),
    )
    .await;
    call_ok(
        &mut client,
        s,
        "state",
        json!({
        "brain": "plan/x", "op": "put", "collection": "decisions",
        "key": "adr-1", "body": { "title": "stream everything" } }),
    )
    .await;
    let (q_bytes, is_error) = call(
        &mut client,
        s,
        "query",
        json!({
        "brain": "plan/x",
        "sql": "SELECT COUNT(*) AS n FROM items" }),
    )
    .await;
    assert!(!is_error);
    let q: Value = serde_json::from_slice(&q_bytes).unwrap();
    assert_eq!(q["rows"][0][0], 60, "{q}");

    // discover: read-only, gRPC vs dispatch identical.
    let (d_bytes, is_error) = call(&mut client, s, "discover", json!({})).await;
    assert!(!is_error);
    let direct = tools::dispatch(&state, s, "discover", json!({}))
        .await
        .unwrap();
    assert_eq!(d_bytes, direct.to_string().into_bytes());

    // ── refusals: terminal is_error results, not transport statuses ──
    // Unknown argument key (deny_unknown_fields).
    let (bytes, is_error) = call(
        &mut client,
        s,
        "think",
        json!({ "query": "x", "locus": true }),
    )
    .await;
    assert!(is_error);
    assert!(String::from_utf8(bytes)
        .unwrap()
        .contains("invalid arguments"));

    // CAS miss.
    let (bytes, is_error) = call(
        &mut client,
        s,
        "plan",
        json!({
        "brain": "plan/x", "op": "update", "id": first_id.unwrap(),
        "status": "done", "expect_status": "blocked" }),
    )
    .await;
    assert!(is_error);
    assert!(String::from_utf8(bytes)
        .unwrap()
        .contains("status conflict"));

    // SELECT-only.
    let (bytes, is_error) = call(
        &mut client,
        s,
        "query",
        json!({
        "brain": "plan/x", "sql": "DELETE FROM items" }),
    )
    .await;
    assert!(is_error);
    let msg = String::from_utf8(bytes).unwrap();
    assert!(msg.contains("SELECT"), "{msg}");

    // forget + detach + delete complete the eleven RPCs.
    call_ok(
        &mut client,
        s,
        "forget",
        json!({
        "ref": r.clone(), "reason": "g1 done with it" }),
    )
    .await;
    call_ok(&mut client, s, "detach", json!({ "brains": ["notes"] })).await;
    call_ok(
        &mut client,
        s,
        "attach",
        json!({
        "brains": ["scratch"], "create": true }),
    )
    .await;
    let deleted = call_ok(
        &mut client,
        s,
        "delete",
        json!({
        "brain": "scratch", "confirm": "scratch" }),
    )
    .await;
    assert_eq!(deleted["deleted"], "scratch");

    // Malformed args_json never reaches dispatch: InvalidArgument status.
    let status = client
        .think(Request::new(VerbRequest {
            session_id: s.into(),
            args_json: "not json".into(),
            request_id: "bad".into(),
        }))
        .await
        .unwrap_err();
    assert_eq!(
        status.code(),
        braind::grpc::Code::InvalidArgument,
        "{status}"
    );
}
