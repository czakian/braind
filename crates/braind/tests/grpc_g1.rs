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
    chunk_result, collect, connect, reassemble, serve_with, Client, ReplyChunk, Request,
    TerminalEnvelope, VerbRequest,
};
use braind::state::AppState;
use braind::tools;
use futures::StreamExt;
use serde_json::{json, Value};

const BUDGET: usize = 512;

/// Every G1 call carries a UNIQUE request_id (T2b, item 28): under
/// durable receipts, reusing one id across different payloads in a
/// session refuses `already_exists` — the old `g1-{verb}` reuse
/// would now (correctly) refuse most of this sequence. The one
/// deliberate same-id replay lives in the scripted test below.
fn unique_request_id(verb: &str) -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    format!(
        "g1-{verb}-{}",
        NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
    )
}

async fn raw_chunks(
    client: &mut Client,
    session: &str,
    verb: &str,
    args_json: String,
) -> (Vec<ReplyChunk>, String) {
    let request_id = unique_request_id(verb);
    let req = || {
        authed(VerbRequest {
            session_id: session.to_string(),
            args_json: args_json.clone(),
            request_id: request_id.clone(),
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
        "bus" => client.bus(req()).await,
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
    (chunks, request_id)
}

/// One verb call: reassembled result_json bytes + terminal is_error.
async fn call(client: &mut Client, session: &str, verb: &str, args: Value) -> (Vec<u8>, bool) {
    let (chunks, request_id) = raw_chunks(client, session, verb, args.to_string()).await;
    let (bytes, terminal) = reassemble(&chunks).unwrap_or_else(|e| panic!("{verb}: {e}"));
    assert_eq!(terminal.total_bytes as usize, bytes.len(), "{verb}");
    assert_eq!(terminal.request_id, request_id, "{verb}");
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

const HTTP_TOKEN: &str = "g1-http-token";
const TOKEN: &str = "g1-grpc-token";

/// One request carrying the daemon's bearer token.
fn authed<T>(message: T) -> Request<T> {
    braind::grpc::attach_bearer(Request::new(message), Some(TOKEN)).unwrap()
}

/// One verb over the REAL `/mcp` HTTP socket (finding 1): returns the
/// decoded `result.content[0].text` bytes and `result.isError`, the
/// exact pair G1 compares against the reassembled gRPC reply.
async fn mcp_call(
    http_addr: std::net::SocketAddr,
    session: &str,
    tool: &str,
    args: Value,
) -> (Vec<u8>, bool) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let payload = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                          "params": { "name": tool, "arguments": args } })
    .to_string();
    let mut sock = tokio::net::TcpStream::connect(http_addr).await.unwrap();
    let req = format!(
        "POST /mcp HTTP/1.1\r\nhost: {http_addr}\r\ncontent-type: application/json\r\n\
         authorization: Bearer {HTTP_TOKEN}\r\nmcp-session-id: {session}\r\n\
         content-length: {}\r\nconnection: close\r\n\r\n{payload}",
        payload.len()
    );
    sock.write_all(req.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    sock.read_to_end(&mut raw).await.unwrap();
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("HTTP response must have a header block");
    let head = String::from_utf8_lossy(&raw[..split]).into_owned();
    assert!(head.contains(" 200 "), "{tool} HTTP status: {head}");
    let resp: Value = serde_json::from_slice(&raw[split + 4..])
        .unwrap_or_else(|e| panic!("{tool} HTTP body: {e}"));
    let text = resp
        .pointer("/result/content/0/text")
        .and_then(|v| v.as_str())
        .unwrap_or_else(|| panic!("{tool} MCP result shape: {resp}"))
        .to_string();
    let is_error = resp
        .pointer("/result/isError")
        .and_then(|v| v.as_bool())
        .unwrap_or_else(|| panic!("{tool} MCP isError: {resp}"));
    (text.into_bytes(), is_error)
}

/// One verb drained through the native `grpc::collect` (the incremental
/// collector real clients use), not the test's raw-chunk path.
async fn call_collect(
    client: &mut Client,
    session: &str,
    verb: &str,
    args: Value,
) -> (Vec<u8>, bool) {
    let req = authed(VerbRequest {
        session_id: session.to_string(),
        args_json: args.to_string(),
        request_id: unique_request_id(verb),
    });
    let resp = match verb {
        "think" => client.think(req).await,
        "plan" => client.plan(req).await,
        "discover" => client.discover(req).await,
        other => panic!("test bug: collect helper has no {other}"),
    }
    .unwrap_or_else(|s| panic!("{verb} transport error: {s}"));
    let (bytes, terminal) = collect(resp.into_inner())
        .await
        .unwrap_or_else(|s| panic!("{verb} collect: {s}"));
    (bytes, terminal.is_error)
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

/// Finding 2: a malformed terminal `total_bytes` must REFUSE (DataLoss
/// upstream), never panic or pre-allocate from the untrusted length.
/// Validation happens before any allocation sized by the envelope.
#[test]
fn malformed_terminal_lengths_refuse_without_panicking() {
    let term = |total_bytes: u64| {
        Some(TerminalEnvelope {
            is_error: false,
            agent_id: String::new(),
            digest: String::new(),
            total_bytes,
            request_id: "r".into(),
        })
    };
    let one = |total_bytes: u64| {
        vec![ReplyChunk {
            data: b"ab".to_vec(),
            seq: 0,
            terminal: term(total_bytes),
        }]
    };
    // Extreme declared lengths (a `Vec::with_capacity` on either of
    // these panics with capacity overflow before validation can run).
    assert!(reassemble(&one(u64::MAX)).is_err());
    assert!(reassemble(&one((isize::MAX as u64) + 1)).is_err());
    assert!(reassemble(&one(u64::MAX - 1)).is_err());
    // Ordinary mismatches, both directions.
    assert!(reassemble(&one(999)).is_err());
    assert!(reassemble(&one(1)).is_err());
    assert!(reassemble(&one(0)).is_err());
    // The honest envelope still reassembles.
    let (bytes, _) = reassemble(&one(2)).unwrap();
    assert_eq!(bytes, b"ab");

    // Early terminal: a terminal envelope followed by MORE chunks is
    // no result, whether or not the last chunk also carries one.
    let early = vec![
        ReplyChunk {
            data: b"ab".to_vec(),
            seq: 0,
            terminal: term(4),
        },
        ReplyChunk {
            data: b"cd".to_vec(),
            seq: 1,
            terminal: term(4),
        },
    ];
    assert!(reassemble(&early).is_err());
    let early = vec![
        ReplyChunk {
            data: b"ab".to_vec(),
            seq: 0,
            terminal: term(4),
        },
        ReplyChunk {
            data: b"cd".to_vec(),
            seq: 1,
            terminal: None,
        },
    ];
    assert!(reassemble(&early).is_err());
    // A gap in seq with an honest-looking terminal total still refuses.
    let gap = vec![
        ReplyChunk {
            data: b"ab".to_vec(),
            seq: 0,
            terminal: None,
        },
        ReplyChunk {
            data: b"cd".to_vec(),
            seq: 7,
            terminal: term(4),
        },
    ];
    assert!(reassemble(&gap).is_err());
    // No chunks at all.
    assert!(reassemble(&[]).is_err());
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
    std::fs::write(serve_state.home.token_path(), TOKEN).unwrap();
    tokio::spawn(async move { serve_with(serve_state, listener, BUDGET).await.unwrap() });
    // Finding 1: the /mcp HTTP router over the SAME AppState, on a real
    // socket, so each fixture reads through BOTH adapters. The same
    // session id strings ride both transports (one dispatch seam).
    let http_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let http_addr = http_listener.local_addr().unwrap();
    let http_router = braind::mcp::router(state.clone(), HTTP_TOKEN.to_string());
    tokio::spawn(async move {
        axum::serve(http_listener, http_router).await.unwrap();
    });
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

    // learn with quote + U+0001 size/escape fixture. ae77: reuse the
    // chunking unit test's 5000-char worst case (every U+0001 escapes
    // sixfold as \u{5c}u0001) over the REAL sockets, plus a quote, so the
    // escaped result_json itself is oversized against the frame budget.
    let body_text = format!("he said \"hi\" {} — café", "\u{0001}".repeat(5000));
    let escaped_body = serde_json::to_string(&body_text).unwrap();
    assert!(
        escaped_body.len() > BUDGET,
        "escaped oversized fixture must exceed frame budget {BUDGET}: {}",
        escaped_body.len()
    );
    // kind source: the 5000-char body is ~1254 est. tokens, over the
    // 600-token cap every non-source kind refuses (§8.4); source is the
    // cap-exempt kind for undistilled long material.
    let learned = call_ok(
        &mut client,
        s,
        "learn",
        json!({
        "title": "quote fixture", "kind": "source", "body": body_text.clone() }),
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
        rec["body"],
        body_text.as_str(),
        "quote/U+0001 fixture must round-trip"
    );
    assert!(
        grpc_bytes.len() > BUDGET,
        "reassembled oversized escape reply must exceed frame budget {BUDGET}: {}",
        grpc_bytes.len()
    );
    // ae77 / Finding 1 (oversized sixfold-escape fixture over HTTP):
    // decoded MCP content[0].text bytes == reassembled gRPC bytes, and
    // the native collect() path agrees with both.
    let (http_bytes, http_is_error) = mcp_call(
        http_addr,
        s,
        "think",
        json!({ "ref": r.clone(), "view": "record" }),
    )
    .await;
    assert!(!http_is_error);
    assert_eq!(
        http_bytes, grpc_bytes,
        "oversized escape fixture: HTTP content bytes must equal reassembled gRPC"
    );
    let (collect_bytes, collect_is_error) = call_collect(
        &mut client,
        s,
        "think",
        json!({ "ref": r.clone(), "view": "record" }),
    )
    .await;
    assert!(!collect_is_error);
    assert_eq!(
        collect_bytes, http_bytes,
        "oversized escape fixture: grpc::collect bytes must equal HTTP content bytes"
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

    // T2b deliberate replay: the SAME request_id + payload twice
    // returns the stored result — the second learn succeeds with
    // the original ref where a re-dispatch would refuse the
    // duplicate title (see tests/receipts.rs for the full G4).
    let replay_args = json!({
        "title": "replay fixture", "kind": "fact", "body": "stored, not re-run"
    });
    let mut replay_refs = Vec::new();
    for _ in 0..2 {
        let resp = client
            .learn(authed(VerbRequest {
                session_id: s.into(),
                args_json: replay_args.to_string(),
                request_id: "g1-replay-learn".into(),
            }))
            .await
            .unwrap();
        let (bytes, terminal) = collect(resp.into_inner()).await.unwrap();
        assert!(!terminal.is_error, "replay must succeed: {bytes:?}");
        assert_eq!(terminal.request_id, "g1-replay-learn");
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        replay_refs.push(body["ref"].as_str().unwrap().to_string());
    }
    assert_eq!(replay_refs[0], replay_refs[1], "one original ref, replayed");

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
    let (chunks, _request_id) = raw_chunks(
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
    // Finding 1 (huge plan list over HTTP): the oversized fixture reads
    // through /mcp too; decoded content bytes == reassembled gRPC.
    let (http_bytes, http_is_error) = mcp_call(
        http_addr,
        s,
        "plan",
        json!({ "brain": "plan/x", "op": "list" }),
    )
    .await;
    assert!(!http_is_error);
    assert_eq!(
        http_bytes, list_bytes,
        "huge plan list: HTTP content bytes must equal reassembled gRPC"
    );
    let (collect_bytes, _) = call_collect(
        &mut client,
        s,
        "plan",
        json!({ "brain": "plan/x", "op": "list" }),
    )
    .await;
    assert_eq!(collect_bytes, http_bytes, "collect() must agree with HTTP");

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
    assert!(String::from_utf8(bytes.clone())
        .unwrap()
        .contains("invalid arguments"));
    // Finding 1 (deterministic refusal over HTTP): FULL refusal body +
    // isError flag, byte-identical across adapters — not a substring.
    let (http_bytes, http_is_error) = mcp_call(
        http_addr,
        s,
        "think",
        json!({ "query": "x", "locus": true }),
    )
    .await;
    assert!(http_is_error, "HTTP refusal must carry isError");
    assert_eq!(
        http_bytes, bytes,
        "refusal body must be byte-identical on HTTP vs gRPC"
    );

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
        .think(authed(VerbRequest {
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

    // Finding 6: only the EMPTY string is the proto default ({}). A
    // whitespace-only payload is nonempty input for serde, and serde
    // refuses it; whitespace AROUND a valid object parses fine.
    let resp = client
        .discover(authed(VerbRequest {
            session_id: s.into(),
            args_json: String::new(),
            request_id: "empty-args".into(),
        }))
        .await
        .unwrap();
    let (_, terminal) = collect(resp.into_inner()).await.unwrap();
    assert!(!terminal.is_error, "empty args_json means {{}}");

    let status = client
        .discover(authed(VerbRequest {
            session_id: s.into(),
            args_json: "  \n\t ".into(),
            request_id: "ws-args".into(),
        }))
        .await
        .unwrap_err();
    assert_eq!(
        status.code(),
        braind::grpc::Code::InvalidArgument,
        "whitespace-only args_json must reach serde and refuse: {status}"
    );

    let resp = client
        .discover(authed(VerbRequest {
            session_id: s.into(),
            args_json: "  {}  ".into(),
            request_id: "ws-obj".into(),
        }))
        .await
        .unwrap();
    let (_, terminal) = collect(resp.into_inner()).await.unwrap();
    assert!(
        !terminal.is_error,
        "a valid object with surrounding whitespace parses"
    );
}

/// (9605 turn-2 F8) G1 for EMITTING writes whose delivery is
/// failing: a tagged learn and a plan ->done transition, each
/// through HTTP and gRPC, must return the pre-E3 response bytes
/// and error flags even while the publisher cannot append (a
/// trigger aborts every bus_events insert, so the rows stay
/// visibly unpublished). Each transport is compared BYTE FOR
/// BYTE against a golden fixture derived from f6f7428 (the last
/// pre-E3 commit): at that revision `learn` replies
/// `{"ref","rev","version_id"}` (tools/learn.rs), to which the
/// reply has since added `needs_evidence`, `search` and
/// `unembedded_chunks`, and a plan
/// update replies the serialized `Item` plus `"projection"`
/// (tools/plan.rs `with_projection` over ledger.rs `Item`), with
/// serde_json's sorted object keys. Only the volatile GENERATED
/// spans (entity/version ULIDs, item timestamps) are normalized
/// — by span-capture against the fixture literals, never by
/// parse-and-reserialize — and each captured span is validated
/// (a ULID really is a ULID, a timestamp really is RFC 3339).
#[tokio::test]
async fn emitting_writes_keep_g1_bytes_while_delivery_fails() {
    let home = tempfile::tempdir().unwrap();
    let mut config = Config::default();
    config.origin.user = Some("tester".into());
    config.origin.host = Some("testhost".into());
    let e = Arc::new(HashEmbedder::new(64));
    let state = AppState::open(BraindHome::new(home.path()), config, e.clone(), e).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let serve_state = state.clone();
    std::fs::write(serve_state.home.token_path(), TOKEN).unwrap();
    tokio::spawn(async move { serve_with(serve_state, listener, BUDGET).await.unwrap() });
    let http_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let http_addr = http_listener.local_addr().unwrap();
    let http_router = braind::mcp::router(state.clone(), HTTP_TOKEN.to_string());
    tokio::spawn(async move {
        axum::serve(http_listener, http_router).await.unwrap();
    });
    let mut client = connect(&format!("http://{addr}")).await.unwrap();

    // One brain pair per transport (identical fixtures, separate
    // partitions so ids/seqs line up), then break delivery in all.
    for (session, kb, plan) in [
        ("g1-http", "kb-http", "plan/http"),
        ("g1-grpc", "kb-grpc", "plan/grpc"),
    ] {
        tools::dispatch(
            &state,
            session,
            "attach",
            json!({"brains": [kb, plan], "create": true, "write": kb}),
        )
        .await
        .unwrap();
        for brain in [kb, plan] {
            let db = home.path().join("brains").join(brain).join("state.sqlite");
            let raw = rusqlite::Connection::open(&db).unwrap();
            raw.execute_batch(
                "CREATE TRIGGER g1_kill_append BEFORE INSERT ON bus_events \
                 BEGIN SELECT RAISE(ABORT, 'delivery down'); END;",
            )
            .unwrap();
        }
    }

    // Match `bytes` against a golden template whose only slack
    // is the `<ULID>` / `<TS>` generated spans: every other byte
    // — key order, punctuation, literal values — must be the
    // fixture's own, and each captured span must be what it
    // claims (Crockford ULID / RFC 3339 timestamp).
    fn assert_golden(what: &str, bytes: &[u8], template: &str) {
        let actual = std::str::from_utf8(bytes)
            .unwrap_or_else(|_| panic!("{what}: response is not UTF-8: {bytes:?}"));
        let mut rest = actual;
        let mut tmpl = template;
        while let Some(open) = tmpl.find('<') {
            let (literal, after_open) = tmpl.split_at(open);
            assert!(
                rest.starts_with(literal),
                "{what}: bytes diverge from the f6f7428 fixture\n  actual:  {actual}\n  fixture: {template}"
            );
            rest = &rest[literal.len()..];
            let close = after_open.find('>').expect("fixture placeholder closes");
            let span_kind = &after_open[1..close];
            tmpl = &after_open[close + 1..];
            let next_literal_end = tmpl.find('<').unwrap_or(tmpl.len());
            let next_literal = &tmpl[..next_literal_end];
            let span_end = if next_literal.is_empty() {
                rest.len()
            } else {
                rest.find(next_literal).unwrap_or_else(|| {
                    panic!("{what}: fixture literal {next_literal:?} missing after <{span_kind}> span in {actual}")
                })
            };
            let span = &rest[..span_end];
            match span_kind {
                "ULID" => assert!(
                    span.len() == 26 && span.parse::<ulid::Ulid>().is_ok(),
                    "{what}: generated id span is not a ULID: {span:?} in {actual}"
                ),
                "TS" => assert!(
                    chrono::DateTime::parse_from_rfc3339(span).is_ok(),
                    "{what}: generated timestamp span is not RFC 3339: {span:?} in {actual}"
                ),
                other => panic!("test bug: unknown fixture span <{other}>"),
            }
            rest = &rest[span_end..];
        }
        assert_eq!(
            rest, tmpl,
            "{what}: trailing bytes diverge from the f6f7428 fixture\n  actual:  {actual}\n  fixture: {template}"
        );
    }
    // The f6f7428 fixtures (see the test doc): learn's reply for
    // either transport's brain, and the plan ->done reply.
    let learn_golden = |kb: &str| {
        format!(
            r#"{{"needs_evidence":false,"ref":"{kb}:<ULID>","rev":1,"search":"indexed","unembedded_chunks":0,"version_id":"<ULID>"}}"#
        )
    };
    const DONE_GOLDEN: &str = r#"{"created_at":"<TS>","data":{},"description":"","id":1,"item_type":"task","priority":0,"projection":"unchanged","status":"done","title":"g1 task","updated_at":"<TS>"}"#;

    // Tagged learn (an emitting knowledge write) on both transports.
    let learn_args = json!({
        "title": "g1 tagged fact", "body": "g1 tagged body", "kind": "fact",
        "topics": ["rust/async"],
        "evidence": [{"type": "command", "ref": "true"}]
    });
    let (http_bytes, http_err) = mcp_call(http_addr, "g1-http", "learn", learn_args.clone()).await;
    let (grpc_bytes, grpc_err) = call(&mut client, "g1-grpc", "learn", learn_args).await;
    assert!(
        !http_err && !grpc_err,
        "tagged learn must succeed while delivery fails"
    );
    assert_golden("tagged learn (HTTP)", &http_bytes, &learn_golden("kb-http"));
    assert_golden("tagged learn (gRPC)", &grpc_bytes, &learn_golden("kb-grpc"));

    // Emitting plan transition (-> done) on both transports.
    let (http_add, e1) = mcp_call(
        http_addr,
        "g1-http",
        "plan",
        json!({"brain": "plan/http", "op": "add", "item_type": "task", "title": "g1 task"}),
    )
    .await;
    let (grpc_add, e2) = call(
        &mut client,
        "g1-grpc",
        "plan",
        json!({"brain": "plan/grpc", "op": "add", "item_type": "task", "title": "g1 task"}),
    )
    .await;
    assert!(!e1 && !e2);
    let http_id: Value = serde_json::from_slice(&http_add).unwrap();
    let grpc_id: Value = serde_json::from_slice(&grpc_add).unwrap();
    let (http_done, e1) = mcp_call(
        http_addr,
        "g1-http",
        "plan",
        json!({"brain": "plan/http", "op": "update", "id": http_id["id"], "status": "done"}),
    )
    .await;
    let (grpc_done, e2) = call(
        &mut client,
        "g1-grpc",
        "plan",
        json!({"brain": "plan/grpc", "op": "update", "id": grpc_id["id"], "status": "done"}),
    )
    .await;
    assert!(
        !e1 && !e2,
        "emitting transition must succeed while delivery fails"
    );
    assert_golden("plan ->done (HTTP)", &http_done, DONE_GOLDEN);
    assert_golden("plan ->done (gRPC)", &grpc_done, DONE_GOLDEN);

    // The deliveries really are pending: each brain holds exactly
    // one unpublished outbox row (counted, never dropped).
    for brain in ["kb-http", "kb-grpc", "plan/http", "plan/grpc"] {
        let b = state
            .brain(&brain_core::BrainName::parse(brain).unwrap())
            .await
            .unwrap();
        assert_eq!(
            b.partition.bus().outbox_backlog().unwrap().0,
            1,
            "{brain}: the emit is queued behind the failed delivery"
        );
    }
}

/// One registered-session verb over real gRPC, parsed (M4): unlike
/// `call`, the terminal envelope here may carry the session's
/// agent_id + rendered digest (T3c), so only the error flag gates.
async fn registered_grpc_ok(client: &mut Client, session: &str, verb: &str, args: Value) -> Value {
    let (chunks, _id) = raw_chunks(client, session, verb, args.to_string()).await;
    let (bytes, terminal) = reassemble(&chunks).unwrap_or_else(|e| panic!("{verb}: {e}"));
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert!(!terminal.is_error, "{verb} refused over gRPC: {body}");
    body
}

/// One registered-session verb over real MCP-HTTP, parsed (M4).
async fn registered_mcp_ok(
    http_addr: std::net::SocketAddr,
    session: &str,
    tool: &str,
    args: Value,
) -> Value {
    let (bytes, is_error) = mcp_call(http_addr, session, tool, args).await;
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert!(!is_error, "{tool} refused over MCP-HTTP: {body}");
    body
}

/// (b) M4 cross-transport delegation: one daemon, the delegator on
/// gRPC and the worker on MCP-HTTP (differently labeled) — delegate
/// -> inbox -> claim -> propose -> accept across the transport seam,
/// ending with exactly one completion addressed to the delegator.
#[tokio::test]
async fn m4_delegated_walk_grpc_delegator_http_worker() {
    let home = tempfile::tempdir().unwrap();
    let mut config = Config::default();
    config.origin.user = Some("tester".into());
    config.origin.host = Some("testhost".into());
    config.bus.burst = 1_000_000;
    config.bus.rate_per_min = 1_000_000;
    let e = Arc::new(HashEmbedder::new(64));
    let state = AppState::open(BraindHome::new(home.path()), config, e.clone(), e).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let serve_state = state.clone();
    std::fs::write(serve_state.home.token_path(), TOKEN).unwrap();
    tokio::spawn(async move { serve_with(serve_state, listener, BUDGET).await.unwrap() });
    let http_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let http_addr = http_listener.local_addr().unwrap();
    let http_router = braind::mcp::router(state.clone(), HTTP_TOKEN.to_string());
    tokio::spawn(async move {
        axum::serve(http_listener, http_router).await.unwrap();
    });
    let mut client = connect(&format!("http://{addr}")).await.unwrap();

    // Delegator on gRPC, worker on MCP-HTTP — differently labeled.
    let a = registered_grpc_ok(
        &mut client,
        "m4-grpc-a",
        "attach",
        json!({ "brains": ["room"], "create": true,
                "agent": { "harness": "muse", "persona": "orchestrator",
                           "subscriptions": ["room"] } }),
    )
    .await;
    let agent_a = a["agent"]["agent_id"].as_str().unwrap().to_string();
    let b = registered_mcp_ok(
        http_addr,
        "m4-http-b",
        "attach",
        json!({ "brains": ["room"],
                "agent": { "harness": "codex", "persona": "implementer",
                           "subscriptions": ["room"] } }),
    )
    .await;
    let agent_b = b["agent"]["agent_id"].as_str().unwrap().to_string();
    assert_ne!(agent_a, agent_b);

    // Presence is visible on the wire too: each registration left
    // exactly one presence_delta for its own agent in the room.
    let brain = state
        .brain(&brain_core::BrainName::parse("room").unwrap())
        .await
        .unwrap();
    for agent in [&agent_a, &agent_b] {
        let deltas: Vec<_> = brain
            .partition
            .bus()
            .after(0, 1000)
            .unwrap()
            .into_iter()
            .filter(|e| {
                e.class == brain_store::EventClass::PresenceDelta
                    && e.agent_id.as_deref() == Some(agent.as_str())
            })
            .collect();
        assert_eq!(deltas.len(), 1, "one registered delta for {agent}");
    }

    // A delegates over gRPC; B sees it over HTTP.
    let delegated = registered_grpc_ok(
        &mut client,
        "m4-grpc-a",
        "bus",
        json!({ "op": "delegate", "brain": "room", "to_agent_id": agent_b,
                "title": "cross-transport investigation",
                "description": "claim me over http, propose, wait for the gate",
                "mode": "read", "request_id": "m4-walk-1" }),
    )
    .await;
    let item_id = delegated["item_id"].as_i64().unwrap();
    let event_id = delegated["event_id"].as_str().unwrap().to_string();

    let page = registered_mcp_ok(http_addr, "m4-http-b", "bus", json!({ "op": "inbox" })).await;
    let seen = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["event_id"] == json!(event_id))
        .unwrap_or_else(|| panic!("delegation visible to the HTTP worker: {page}"));
    assert_eq!(seen["class"], "delegation");
    assert_eq!(seen["from"], json!(agent_a));

    // B claims + proposes over HTTP.
    let claimed = registered_mcp_ok(
        http_addr,
        "m4-http-b",
        "plan",
        json!({ "brain": "room", "op": "claim", "id": item_id, "lease_secs": 3600 }),
    )
    .await;
    assert_eq!(claimed["status"], "in_progress", "{claimed}");
    assert_eq!(claimed["claim_agent_id"], json!(agent_b));
    assert_eq!(claimed["claim_epoch"], 1);
    let proposed = registered_mcp_ok(
        http_addr,
        "m4-http-b",
        "plan",
        json!({ "brain": "room", "op": "propose", "id": item_id,
                "evidence": [format!("room:items:{item_id}")],
                "checklist": [{ "text": "crossed transports", "done": true }] }),
    )
    .await;
    assert_eq!(proposed["status"], "awaiting_review", "{proposed}");

    // Gate A reads the proposal and accepts over gRPC.
    let got = registered_grpc_ok(
        &mut client,
        "m4-grpc-a",
        "plan",
        json!({ "brain": "room", "op": "get", "id": item_id, "related": false }),
    )
    .await;
    assert_eq!(got["claim"]["agent_id"], json!(agent_b), "{got}");
    assert_eq!(got["proposal"]["epoch"], 1, "{got}");
    let accepted = registered_grpc_ok(
        &mut client,
        "m4-grpc-a",
        "plan",
        json!({ "brain": "room", "op": "accept", "id": item_id }),
    )
    .await;
    assert_eq!(accepted["status"], "done", "{accepted}");

    // Exactly one completion, addressed to the delegator; both
    // transports pull the same event.
    let events = brain.partition.bus().after(0, 1000).unwrap();
    let completions: Vec<_> = events
        .iter()
        .filter(|e| e.class == brain_store::EventClass::Completion && e.item_id == Some(item_id))
        .collect();
    assert_eq!(completions.len(), 1, "events: {events:?}");
    assert_eq!(
        completions[0].recipient_agent_id.as_deref(),
        Some(agent_a.as_str())
    );
    let page_a =
        registered_grpc_ok(&mut client, "m4-grpc-a", "bus", json!({ "op": "inbox" })).await;
    let page_b = registered_mcp_ok(http_addr, "m4-http-b", "bus", json!({ "op": "inbox" })).await;
    for page in [&page_a, &page_b] {
        let hits: Vec<_> = page["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|i| i["event_id"] == json!(completions[0].event_id))
            .collect();
        assert_eq!(hits.len(), 1, "same completion on both transports: {page}");
    }
}

// ── plan/braind-next item 64 F13: mixed-transport blocker restart walk ──

/// One daemon incarnation over `home`: a real gRPC listener and a
/// real `/mcp` HTTP listener on one AppState.
struct Daemon {
    state: Arc<AppState>,
    grpc: Client,
    http_addr: std::net::SocketAddr,
    servers: Vec<tokio::task::JoinHandle<()>>,
}

async fn start_daemon(home: &std::path::Path) -> Daemon {
    let mut config = Config::default();
    config.origin.user = Some("tester".into());
    config.origin.host = Some("testhost".into());
    config.bus.burst = 1_000_000;
    config.bus.rate_per_min = 1_000_000;
    let e = Arc::new(HashEmbedder::new(64));
    let state = AppState::open(BraindHome::new(home), config, e.clone(), e).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let serve_state = state.clone();
    std::fs::write(serve_state.home.token_path(), TOKEN).unwrap();
    let grpc_task =
        tokio::spawn(async move { serve_with(serve_state, listener, BUDGET).await.unwrap() });
    let http_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let http_addr = http_listener.local_addr().unwrap();
    let http_router = braind::mcp::router(state.clone(), HTTP_TOKEN.to_string());
    let http_task = tokio::spawn(async move {
        axum::serve(http_listener, http_router).await.unwrap();
    });
    let grpc = connect(&format!("http://{addr}")).await.unwrap();
    Daemon {
        state,
        grpc,
        http_addr,
        servers: vec![grpc_task, http_task],
    }
}

/// The daemon process dies: both servers stop and every handle to
/// its AppState drops before the next incarnation opens the home.
async fn stop_daemon(d: Daemon) {
    for task in &d.servers {
        task.abort();
    }
    for task in d.servers {
        let _ = task.await;
    }
    drop(d.grpc);
    drop(d.state);
}

/// Blocker later-seam round-trip across a daemon restart over OPPOSITE
/// real transports: the worker publishes the blocker over gRPC on the
/// first daemon; after the restart a differently-labeled gate pulls
/// and resolves it over MCP-HTTP on the second; the original worker
/// session (still gRPC) then pulls the threaded reply. The gate row
/// survives the restart and clears on resolve, and the thread pins
/// into a decision that remains discoverable.
#[tokio::test]
async fn m4_blocker_restart_walk_grpc_publisher_http_resolver() {
    let home = tempfile::tempdir().unwrap();
    let (blocker_id, item_id, worker_agent);
    {
        let mut d1 = start_daemon(home.path()).await;
        let w = registered_grpc_ok(
            &mut d1.grpc,
            "m4-blk-worker",
            "attach",
            json!({ "brains": ["room"], "create": true,
                    "agent": { "harness": "muse", "persona": "implementer",
                               "subscriptions": ["room"] } }),
        )
        .await;
        worker_agent = w["agent"]["agent_id"].as_str().unwrap().to_string();
        let added = registered_grpc_ok(
            &mut d1.grpc,
            "m4-blk-worker",
            "plan",
            json!({ "brain": "room", "op": "add", "item_type": "task",
                    "title": "ship the release" }),
        )
        .await;
        item_id = added["id"].as_i64().unwrap();
        let published = registered_grpc_ok(
            &mut d1.grpc,
            "m4-blk-worker",
            "bus",
            json!({ "op": "publish", "brain": "room", "class": "blocker",
                    "body": "waiting on signing credentials", "item_id": item_id }),
        )
        .await;
        blocker_id = published["ref"]
            .as_str()
            .unwrap()
            .rsplit(':')
            .next()
            .unwrap()
            .to_string();
        stop_daemon(d1).await;
    }

    let mut d2 = start_daemon(home.path()).await;
    // The gate registers and acts over HTTP only.
    registered_mcp_ok(
        d2.http_addr,
        "m4-blk-gate",
        "attach",
        json!({ "brains": ["room"],
                "agent": { "harness": "codex", "persona": "orchestrator",
                           "subscriptions": ["room"] } }),
    )
    .await;
    let page =
        registered_mcp_ok(d2.http_addr, "m4-blk-gate", "bus", json!({ "op": "inbox" })).await;
    let seen = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["event_id"] == json!(blocker_id))
        .unwrap_or_else(|| panic!("blocker pulled over HTTP after restart: {page}"));
    assert_eq!(seen["class"], "blocker");
    assert_eq!(seen["from"], json!(worker_agent));
    let brain = d2
        .state
        .brain(&brain_core::BrainName::parse("room").unwrap())
        .await
        .unwrap();
    assert_eq!(
        brain
            .partition
            .ledger()
            .unresolved_blockers(item_id)
            .unwrap(),
        vec![blocker_id.clone()],
        "the gate row survived the restart"
    );

    let resolved = registered_mcp_ok(
        d2.http_addr,
        "m4-blk-gate",
        "bus",
        json!({ "op": "resolve", "brain": "room", "event_id": blocker_id,
                "body": "credentials landed" }),
    )
    .await;
    assert_eq!(resolved["resolved"], true, "{resolved}");
    assert!(brain
        .partition
        .ledger()
        .unresolved_blockers(item_id)
        .unwrap()
        .is_empty());

    // The ORIGINAL worker session, still on gRPC, receives the
    // resolution threaded onto its pre-restart blocker.
    let page = registered_grpc_ok(
        &mut d2.grpc,
        "m4-blk-worker",
        "bus",
        json!({ "op": "inbox" }),
    )
    .await;
    let reply = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["preview"] == "credentials landed")
        .unwrap_or_else(|| panic!("worker pulls the resolve reply over gRPC: {page}"));
    let followed = registered_grpc_ok(
        &mut d2.grpc,
        "m4-blk-worker",
        "think",
        json!({ "ref": reply["ref"].as_str().unwrap() }),
    )
    .await;
    assert!(
        followed.to_string().contains(&blocker_id),
        "the reply threads onto the pre-restart blocker: {followed}"
    );

    // Pin survival: the gate pins the blocker thread over HTTP; the
    // worker finds the single decision over gRPC, and a re-pin from
    // the other transport returns the SAME decision.
    let pinned = registered_mcp_ok(
        d2.http_addr,
        "m4-blk-gate",
        "bus",
        json!({ "op": "pin", "brain": "room", "event_id": blocker_id }),
    )
    .await;
    let decision_ref = pinned["ref"].as_str().unwrap().to_string();
    let repinned = registered_grpc_ok(
        &mut d2.grpc,
        "m4-blk-worker",
        "bus",
        json!({ "op": "pin", "brain": "room", "event_id": blocker_id,
                "title": "a second title must not mint a second decision" }),
    )
    .await;
    assert_eq!(repinned["ref"], json!(decision_ref), "{repinned}");
    stop_daemon(d2).await;
}
