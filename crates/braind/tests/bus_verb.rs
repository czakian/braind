//! M1 (plan/braind-next item 40): the ratified 12th verb `bus` —
//! publish / inbox / ack / read_ack / digest over the
//! E5 daemon API, exercised through all three call paths that share
//! `tools::dispatch`: direct dispatch, real MCP-HTTP, and the real
//! gRPC `Bus` RPC. request_id dedupe consumes the T2b durable
//! receipts (one event per logical publish, any transport).
#![cfg(feature = "grpc")]

use std::sync::Arc;

use brain_core::BrainName;
use brain_embed::hash_embed::HashEmbedder;
use brain_store::partition::PartitionKind;
use brain_store::BraindHome;
use braind::config::Config;
use braind::grpc::{collect, connect, serve_with, Client, Request, VerbRequest};
use braind::state::AppState;
use braind::tools;
use serde_json::{json, Value};

const BUDGET: usize = 512;
const HTTP_TOKEN: &str = "bus-verb-token";
const TOKEN: &str = "bus-verb-grpc-token";

fn test_state(home: &std::path::Path) -> Arc<AppState> {
    let embedder = Arc::new(HashEmbedder::new(64));
    let mut config = Config::default();
    config.origin.user = Some("tester".into());
    config.origin.host = Some("testhost".into());
    config.bus.burst = 1_000_000;
    config.bus.rate_per_min = 1_000_000;
    AppState::open(BraindHome::new(home), config, embedder.clone(), embedder).unwrap()
}

struct Servers {
    client: Client,
    http_addr: std::net::SocketAddr,
}

/// One request carrying the daemon's bearer token.
fn authed<T>(message: T) -> Request<T> {
    braind::grpc::attach_bearer(Request::new(message), Some(TOKEN)).unwrap()
}

async fn serve(state: Arc<AppState>) -> Servers {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let serve_state = state.clone();
    std::fs::write(serve_state.home.token_path(), TOKEN).unwrap();
    tokio::spawn(async move { serve_with(serve_state, listener, BUDGET).await.unwrap() });
    let http_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let http_addr = http_listener.local_addr().unwrap();
    let http_router = braind::mcp::router(state, HTTP_TOKEN.to_string());
    tokio::spawn(async move {
        axum::serve(http_listener, http_router).await.unwrap();
    });
    let client = connect(&format!("http://{addr}")).await.unwrap();
    Servers { client, http_addr }
}

async fn dispatch(state: &AppState, session: &str, tool: &str, args: Value) -> Value {
    tools::dispatch(state, session, tool, args)
        .await
        .unwrap_or_else(|e| panic!("dispatch {tool} refused: {e}"))
}

async fn dispatch_err(state: &AppState, session: &str, tool: &str, args: Value) -> String {
    tools::dispatch(state, session, tool, args)
        .await
        .map(|v| panic!("dispatch {tool} should refuse, got {v}"))
        .unwrap_err()
        .to_string()
}

fn unique_request_id(verb: &str) -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    format!(
        "m1-{verb}-{}",
        NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
    )
}

/// One verb over real gRPC; returns (body, is_error).
async fn grpc_call(client: &mut Client, session: &str, verb: &str, args: Value) -> (Value, bool) {
    let req = authed(VerbRequest {
        session_id: session.to_string(),
        args_json: args.to_string(),
        request_id: unique_request_id(verb),
    });
    let resp = match verb {
        "attach" => client.attach(req).await,
        "bus" => client.bus(req).await,
        other => panic!("test bug: no grpc helper for {other}"),
    }
    .unwrap_or_else(|s| panic!("{verb} transport error: {s}"));
    let (bytes, terminal) = collect(resp.into_inner())
        .await
        .unwrap_or_else(|s| panic!("{verb} collect: {s}"));
    // M1 left the envelope unlit; T3c (item 33) lit it: the digest is
    // empty or the stable-header rendering of this session's unacked.
    assert!(
        terminal.digest.is_empty() || terminal.digest.starts_with("braind-digest:"),
        "{verb}: malformed terminal digest {:?}",
        terminal.digest
    );
    (serde_json::from_slice(&bytes).unwrap(), terminal.is_error)
}

async fn grpc_ok(client: &mut Client, session: &str, verb: &str, args: Value) -> Value {
    let (body, is_error) = grpc_call(client, session, verb, args).await;
    assert!(!is_error, "{verb} refused over gRPC: {body}");
    body
}

/// One verb over the real `/mcp` HTTP socket; returns (body, isError).
async fn mcp_reply(
    http_addr: std::net::SocketAddr,
    session: &str,
    tool: &str,
    args: Value,
) -> Value {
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
    serde_json::from_slice(&raw[split + 4..]).unwrap()
}

async fn mcp_call(
    http_addr: std::net::SocketAddr,
    session: &str,
    tool: &str,
    args: Value,
) -> (Value, bool) {
    let resp = mcp_reply(http_addr, session, tool, args).await;
    let text = resp
        .pointer("/result/content/0/text")
        .and_then(|v| v.as_str())
        .unwrap_or_else(|| panic!("{tool} MCP result shape: {resp}"));
    let is_error = resp
        .pointer("/result/isError")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    (serde_json::from_str(text).unwrap(), is_error)
}

async fn mcp_ok(http_addr: std::net::SocketAddr, session: &str, tool: &str, args: Value) -> Value {
    let (body, is_error) = mcp_call(http_addr, session, tool, args).await;
    assert!(!is_error, "{tool} refused over MCP-HTTP: {body}");
    body
}

/// Registered attach (R3): returns the daemon-assigned agent_id.
async fn register(state: &AppState, session: &str, brains: &[&str], subs: &[&str]) -> String {
    let out = dispatch(
        state,
        session,
        "attach",
        json!({
            "brains": brains,
            "create": true,
            "agent": { "harness": "muse", "subscriptions": subs }
        }),
    )
    .await;
    out["agent"]["agent_id"].as_str().unwrap().to_string()
}

fn publish_args(body: &str) -> Value {
    json!({ "op": "publish", "brain": "room", "class": "chat", "body": body })
}

fn event_id_of(reference: &str) -> &str {
    reference
        .strip_prefix("room:events:")
        .unwrap_or_else(|| panic!("ref shape: {reference}"))
}

/// Inbox items of one class on a page (M4: pages also carry the
/// daemon's `presence_delta` notifications for each registration —
/// class-filtered views keep the M1 chat semantics exact).
fn items_of_class<'a>(page: &'a Value, class: &str) -> Vec<&'a Value> {
    page["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["class"] == class)
        .collect()
}

/// (a) Chat round-trips dispatch + gRPC + MCP-HTTP between two
/// sessions (B subscribed via R3 attach): publish -> inbox ->
/// read_ack (cursor still) -> ack (cursor moves) -> digest empty.
#[tokio::test]
async fn m1_chat_round_trip_both_transports_two_sessions() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    let mut srv = serve(st.clone()).await;
    let (a, b) = ("sess-a", "sess-b");
    let agent_a = register(&st, a, &["room"], &["room"]).await;
    let agent_b = register(&st, b, &["room"], &["room"]).await;

    // Publish via direct dispatch.
    let published = dispatch(&st, a, "bus", publish_args("hello from A")).await;
    let reference = published["ref"].as_str().unwrap().to_string();
    let event_id = event_id_of(&reference).to_string();
    assert!(
        event_id.parse::<ulid::Ulid>().is_ok(),
        "event ref carries a ULID: {reference}"
    );

    // The full body is followable through the ordinary think path.
    let followed = dispatch(&st, b, "think", json!({ "ref": reference })).await;
    assert!(
        followed.to_string().contains("hello from A"),
        "follow yields the body: {followed}"
    );

    // Ack before any inbox handoff refuses (nothing was sent yet).
    let err = dispatch_err(
        &st,
        b,
        "bus",
        json!({ "op": "ack", "event_ids": [event_id] }),
    )
    .await;
    assert!(err.contains("not yet sent"), "ack-before-inbox: {err}");

    // B's inbox via dispatch: one unread chat from A, plus the two
    // M4 presence deltas (one per registration in this space).
    let page = dispatch(&st, b, "bus", json!({ "op": "inbox" })).await;
    let presence = items_of_class(&page, "presence_delta");
    assert_eq!(presence.len(), 2, "{page}");
    let presence_from: Vec<&Value> = presence.iter().map(|i| &i["from"]).collect();
    assert!(
        presence_from.contains(&&json!(agent_a)) && presence_from.contains(&&json!(agent_b)),
        "one registered delta per agent: {page}"
    );
    let presence_ids: Vec<Value> = presence.iter().map(|i| i["event_id"].clone()).collect();
    let items = items_of_class(&page, "chat");
    assert_eq!(items.len(), 1, "{page}");
    assert_eq!(items[0]["ref"], json!(reference));
    assert_eq!(items[0]["event_id"], json!(event_id));
    assert_eq!(items[0]["class"], "chat");
    assert_eq!(items[0]["from"], json!(agent_a));
    assert_eq!(items[0]["preview"], "hello from A");
    assert_eq!(items[0]["preview_truncated"], false);
    assert_eq!(items[0]["state"], "unread");
    assert_eq!(items[0]["item_ref"], Value::Null);

    // read_ack over real MCP-HTTP; the cursor must NOT move.
    let read = mcp_ok(
        srv.http_addr,
        b,
        "bus",
        json!({ "op": "read_ack", "event_ids": [event_id] }),
    )
    .await;
    assert_eq!(read["events"][0]["event_id"], json!(event_id));
    assert_eq!(read["events"][0]["ref"], json!(reference));
    let page = dispatch(&st, b, "bus", json!({ "op": "inbox" })).await;
    let chats = items_of_class(&page, "chat");
    assert_eq!(chats.len(), 1, "still unacked: {page}");
    assert_eq!(chats[0]["state"], "read");

    // Digest counts it while unacked (presence counts too, M4).
    let digest = dispatch(&st, b, "bus", json!({ "op": "digest" })).await;
    assert_eq!(digest["counts"]["chat"], 1, "{digest}");
    assert_eq!(digest["counts"]["presence_delta"], 2, "{digest}");
    assert_eq!(digest["truncated"], false);
    assert_eq!(digest["items"][0]["event_id"], json!(event_id));

    // Ack over the real gRPC Bus RPC — the whole handed-out page,
    // presence deltas included (the contiguous-cursor ack law);
    // inbox over gRPC is then empty.
    let mut ack_ids = presence_ids.clone();
    ack_ids.push(json!(event_id));
    let acked = grpc_ok(
        &mut srv.client,
        b,
        "bus",
        json!({ "op": "ack", "event_ids": ack_ids }),
    )
    .await;
    assert_eq!(acked["acked"], json!(ack_ids));
    let page = grpc_ok(&mut srv.client, b, "bus", json!({ "op": "inbox" })).await;
    assert_eq!(page["items"].as_array().unwrap().len(), 0, "{page}");
    let digest = grpc_ok(&mut srv.client, b, "bus", json!({ "op": "digest" })).await;
    assert_eq!(digest["counts"], json!({}), "empty digest: {digest}");
    assert_eq!(digest["items"].as_array().unwrap().len(), 0);

    // Publish over gRPC and over MCP-HTTP; B pulls both, acks both.
    let p2 = grpc_ok(&mut srv.client, a, "bus", publish_args("second over grpc")).await;
    let p3 = mcp_ok(srv.http_addr, a, "bus", publish_args("third over mcp")).await;
    let page = mcp_ok(srv.http_addr, b, "bus", json!({ "op": "inbox" })).await;
    let refs: Vec<&str> = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["ref"].as_str().unwrap())
        .collect();
    assert_eq!(
        refs,
        [p2["ref"].as_str().unwrap(), p3["ref"].as_str().unwrap()],
        "{page}"
    );
    let ids: Vec<Value> = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["event_id"].clone())
        .collect();
    dispatch(&st, b, "bus", json!({ "op": "ack", "event_ids": ids })).await;
    let page = dispatch(&st, b, "bus", json!({ "op": "inbox" })).await;
    assert_eq!(page["items"].as_array().unwrap().len(), 0);
}

/// (a′) Tag routing through the verb: a session attached to the
/// source brain but subscribed only to a topic sees tagged events.
#[tokio::test]
async fn m1_tag_subscription_routes_through_verb() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    register(&st, "sess-a", &["room"], &["room"]).await;
    register(&st, "sess-c", &["room"], &["topic/"]).await;

    dispatch(
        &st,
        "sess-a",
        "bus",
        json!({ "op": "publish", "brain": "room", "class": "chat",
                "body": "untagged" }),
    )
    .await;
    let tagged = dispatch(
        &st,
        "sess-a",
        "bus",
        json!({ "op": "publish", "brain": "room", "class": "chat",
                "body": "tagged one", "tags": ["topic/x"] }),
    )
    .await;
    let page = dispatch(&st, "sess-c", "bus", json!({ "op": "inbox" })).await;
    let items = page["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "topic subscription only: {page}");
    assert_eq!(items[0]["ref"], tagged["ref"]);
}

/// (b) request_id retry = ONE event, via the T2b receipts: same id
/// + same payload replays the original ref on every transport;
/// same id + different payload refuses.
#[tokio::test]
async fn m1_request_id_retry_is_one_event_via_receipts() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    let mut srv = serve(st.clone()).await;
    let s = "sess-retry";
    register(&st, s, &["room"], &["room"]).await;

    let args = json!({ "op": "publish", "brain": "room", "class": "chat",
                       "body": "retry me", "request_id": "m1-retry-1" });
    let first = dispatch(&st, s, "bus", args.clone()).await;
    let second = dispatch(&st, s, "bus", args.clone()).await;
    assert_eq!(first, second, "retry replays the original result");
    // The same logical publish over gRPC (fresh envelope request_id,
    // same arg request_id, same session) still replays — receipts.
    let third = grpc_ok(&mut srv.client, s, "bus", args.clone()).await;
    assert_eq!(third["ref"], first["ref"]);
    // And over MCP-HTTP.
    let (fourth, is_error) = mcp_call(srv.http_addr, s, "bus", args).await;
    assert!(!is_error, "{fourth}");
    assert_eq!(fourth["ref"], first["ref"]);

    let page = dispatch(&st, s, "bus", json!({ "op": "inbox" })).await;
    assert_eq!(
        items_of_class(&page, "chat").len(),
        1,
        "exactly one chat event (plus the M4 registration delta): {page}"
    );
    assert_eq!(items_of_class(&page, "presence_delta").len(), 1, "{page}");

    let err = dispatch_err(
        &st,
        s,
        "bus",
        json!({ "op": "publish", "brain": "room", "class": "chat",
                "body": "different body", "request_id": "m1-retry-1" }),
    )
    .await;
    assert!(err.contains("different payload"), "{err}");
    let page = dispatch(&st, s, "bus", json!({ "op": "inbox" })).await;
    assert_eq!(items_of_class(&page, "chat").len(), 1, "still one chat");
}

/// (b′) Publish refusals: unpublishable classes name their phase,
/// M2 classes without their required routing refuse naming it,
/// unknown classes refuse as off-vocabulary, oversize refuses, a
/// bundle target refuses (space-owned) while its space accepts.
/// (Updated at M2: blocker/owner_question publish since item 41 —
/// their refusals here are the item_id / recipient requirements.)
#[tokio::test]
async fn m1_publish_refusals_class_bundle_oversize() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    let s = "sess-refusals";
    register(&st, s, &["room"], &["room"]).await;

    let publish =
        |class: &str| json!({ "op": "publish", "brain": "room", "class": class, "body": "x" });
    let err = dispatch_err(&st, s, "bus", publish("blocker")).await;
    assert!(err.contains("item_id"), "blocker requires item_id: {err}");
    let err = dispatch_err(&st, s, "bus", publish("delegation")).await;
    assert!(err.contains("M3"), "delegation names M3: {err}");
    let err = dispatch_err(&st, s, "bus", publish("owner_question")).await;
    assert!(
        err.contains("recipient"),
        "owner_question requires recipient: {err}"
    );
    for class in ["completion", "presence_delta"] {
        let err = dispatch_err(&st, s, "bus", publish(class)).await;
        assert!(
            err.contains("daemon-emitted"),
            "{class} refused as daemon-emitted: {err}"
        );
    }
    let err = dispatch_err(&st, s, "bus", publish("bogus")).await;
    assert!(err.contains("bogus"), "unknown class: {err}");

    let big = "x".repeat(brain_store::bus::EVENT_BODY_MAX + 1);
    let err = dispatch_err(
        &st,
        s,
        "bus",
        json!({ "op": "publish", "brain": "room", "class": "chat", "body": big }),
    )
    .await;
    assert!(!err.is_empty(), "oversize refuses loudly");

    // Missing-required refusals.
    assert!(dispatch_err(
        &st,
        s,
        "bus",
        json!({ "op": "publish", "class": "chat", "body": "x" })
    )
    .await
    .contains("brain"));
    assert!(dispatch_err(
        &st,
        s,
        "bus",
        json!({ "op": "publish", "brain": "room", "body": "x" })
    )
    .await
    .contains("class"));
    assert!(
        dispatch_err(&st, s, "bus", json!({ "op": "ack", "event_ids": [] }))
            .await
            .contains("event_ids")
    );
    assert!(dispatch_err(&st, s, "bus", json!({ "op": "nope" }))
        .await
        .contains("invalid arguments"));

    // Bundle target refuses; its space (and plain brains) accept.
    st.create_brain_with_kind(
        &BrainName::parse("plan/space").unwrap(),
        "space",
        &PartitionKind::Space,
    )
    .await
    .unwrap();
    st.create_brain_with_kind(
        &BrainName::parse("plan/run").unwrap(),
        "bundle",
        &PartitionKind::Bundle {
            space: BrainName::parse("plan/space").unwrap(),
        },
    )
    .await
    .unwrap();
    let err = dispatch_err(
        &st,
        s,
        "bus",
        json!({ "op": "publish", "brain": "plan/run", "class": "chat", "body": "x" }),
    )
    .await;
    assert!(err.contains("bundle"), "bundle refusal: {err}");
    assert!(err.contains("plan/space"), "names its space: {err}");
    let ok = dispatch(
        &st,
        s,
        "bus",
        json!({ "op": "publish", "brain": "plan/space", "class": "chat", "body": "in space" }),
    )
    .await;
    assert!(
        ok["ref"]
            .as_str()
            .unwrap()
            .starts_with("plan/space:events:"),
        "{ok}"
    );
}

/// (e) Unregistered legacy session: publishes (sender stamped
/// null), pulls its subscription inbox, acks — no addressed route.
#[tokio::test]
async fn m1_unregistered_legacy_publish_and_subscription_inbox() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    let legacy = "sess-legacy";
    dispatch(
        &st,
        legacy,
        "attach",
        json!({ "brains": ["room"], "create": true }),
    )
    .await;
    // Same daemon-internal subscription seed the E5 legacy test uses
    // (the wire sets subscriptions only via the agent intake).
    st.update_session(legacy, |sess| sess.subscriptions = vec!["room".into()])
        .unwrap();
    assert!(st.session(legacy).agent_id.is_none());

    let published = dispatch(&st, legacy, "bus", publish_args("legacy hello")).await;
    let event_id = event_id_of(published["ref"].as_str().unwrap()).to_string();

    let page = dispatch(&st, legacy, "bus", json!({ "op": "inbox" })).await;
    let items = page["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{page}");
    assert_eq!(items[0]["from"], Value::Null, "unregistered sender is null");
    assert_eq!(items[0]["preview"], "legacy hello");

    dispatch(
        &st,
        legacy,
        "bus",
        json!({ "op": "ack", "event_ids": [event_id] }),
    )
    .await;
    let page = dispatch(&st, legacy, "bus", json!({ "op": "inbox" })).await;
    assert_eq!(page["items"].as_array().unwrap().len(), 0);
}

/// Addressed routing through the verb: a chat addressed to B's
/// agent reaches B's inbox in an attached brain even without a
/// matching subscription; an unaddressed peer does not see it.
#[tokio::test]
async fn m1_addressed_chat_reaches_recipient_inbox() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    register(&st, "sess-a", &["room"], &["room"]).await;
    let agent_b = register(&st, "sess-b", &["room"], &["elsewhere/"]).await;
    register(&st, "sess-c", &["room"], &["elsewhere/"]).await;

    dispatch(
        &st,
        "sess-a",
        "bus",
        json!({ "op": "publish", "brain": "room", "class": "chat",
                "body": "for B", "recipient_agent_id": agent_b }),
    )
    .await;
    let page_b = dispatch(&st, "sess-b", "bus", json!({ "op": "inbox" })).await;
    assert_eq!(page_b["items"].as_array().unwrap().len(), 1, "{page_b}");
    assert_eq!(page_b["items"][0]["preview"], "for B");
    let page_c = dispatch(&st, "sess-c", "bus", json!({ "op": "inbox" })).await;
    assert_eq!(page_c["items"].as_array().unwrap().len(), 0, "{page_c}");
}

/// (c) The E5 think battery through the VERB: chats published via
/// `bus` never enter search — ordered think refs are identical
/// before/after, and no `events:` ref surfaces.
#[tokio::test]
async fn m1_think_unchanged_by_verb_chats() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    let s = "sess-think";
    register(&st, s, &["room"], &["room"]).await;
    dispatch(
        &st,
        s,
        "learn",
        json!({ "brain": "room", "title": "vector store choice", "kind": "fact",
                "body": "columnar storage with versioned appends for vectors" }),
    )
    .await;
    async fn think_refs(st: &AppState, s: &str) -> Vec<String> {
        let out = dispatch(
            st,
            s,
            "think",
            json!({ "query": "columnar storage versioned appends vectors", "brains": ["room"] }),
        )
        .await;
        out["results"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| format!("{}:{}", r["ref"], r["score"]))
            .collect::<Vec<_>>()
    }
    let before = think_refs(&st, s).await;
    assert!(!before.is_empty(), "corpus is searchable");
    for i in 0..50 {
        dispatch(
            &st,
            s,
            "bus",
            publish_args(&format!(
                "columnar storage versioned appends vectors chat {i}"
            )),
        )
        .await;
    }
    let after = think_refs(&st, s).await;
    assert_eq!(before, after, "think refs+scores identical");
    assert!(
        after.iter().all(|r| !r.contains("events:")),
        "no events refs in think: {after:?}"
    );
}

/// Inbox paging through the verb: limit bounds the page, and a page
/// never advances the cursor (the same page returns until ack).
#[tokio::test]
async fn m1_inbox_limit_pages_without_advancing() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    let s = "sess-page";
    register(&st, s, &["room"], &["room"]).await;
    for i in 0..3 {
        dispatch(&st, s, "bus", publish_args(&format!("m{i}"))).await;
    }
    let page = dispatch(&st, s, "bus", json!({ "op": "inbox", "limit": 2 })).await;
    assert_eq!(page["items"].as_array().unwrap().len(), 2);
    let again = dispatch(&st, s, "bus", json!({ "op": "inbox", "limit": 2 })).await;
    assert_eq!(page, again, "paging never advances the cursor");
    let all = dispatch(&st, s, "bus", json!({ "op": "inbox" })).await;
    // Three chats + the one M4 presence delta from registration.
    assert_eq!(items_of_class(&all, "chat").len(), 3, "{all}");
    assert_eq!(items_of_class(&all, "presence_delta").len(), 1, "{all}");
    assert_eq!(all["items"].as_array().unwrap().len(), 4);
}

/// P6 (item 49) copy audit: the owner inbox is PULL-ONLY, so no
/// model-facing bus surface may promise push delivery. Audited
/// surfaces: the bus tool description + its input-schema strings
/// (tools/list bytes) and the owner_question publish reply. The
/// seam renderer/pointer have their own lint in `bus.rs` (P1);
/// this extends the same law to the schema copy an agent reads
/// before it ever publishes. "Queued durably" is the strongest
/// claim allowed; a bare ref (a durable row) is the publish reply.
#[tokio::test]
async fn p6_bus_copy_never_promises_push_delivery() {
    const BANNED: &[&str] = &[
        "is sent",
        "will be sent",
        "will be notified",
        "notified",
        "has been delivered",
        "delivered to the",
        "reached the recipient",
        "wakes the",
        "notification",
    ];
    let schemas = tools::schemas();
    let bus = schemas
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "bus")
        .expect("bus verb listed")
        .clone();
    let text = serde_json::to_string(&bus).unwrap().to_lowercase();
    for banned in BANNED {
        assert!(
            !text.contains(banned),
            "bus schema copy promises push delivery ({banned:?}): {text}"
        );
    }
    let desc = bus["description"].as_str().unwrap();
    assert!(
        desc.contains("queued durably"),
        "completion clause states the pull ceiling: {desc}"
    );
    assert!(
        desc.contains("pulled by owner-labeled sessions"),
        "owner_question clause stays pull-only: {desc}"
    );

    // The publish acceptance reply is the bare durable ref — no
    // field claims delivery, notification, or a time bound.
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    register(&st, "sess-asker", &["room"], &["room"]).await;
    let q = dispatch(
        &st,
        "sess-asker",
        "bus",
        json!({ "op": "publish", "brain": "room", "class": "owner_question",
                "body": "queued?", "recipient_agent_id": "owner" }),
    )
    .await;
    let keys: Vec<&str> = q.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(keys, ["ref"], "publish reply is the bare ref: {q}");
}

// ── a digest that cannot be built, or only partly ────────────────────────

/// Pin `brain`'s manifest to another model revision: it stays on disk and
/// in the catalog, and refuses to open.
fn make_unopenable(home: &std::path::Path, brain: &str) {
    let db = home.join("brains").join(brain).join("state.sqlite");
    let raw = rusqlite::Connection::open(db).unwrap();
    raw.execute(
        "UPDATE manifest SET value = 'other-revision' WHERE key = 'model_revision'",
        [],
    )
    .unwrap();
}

/// The terminal/`content[1]` digest of one `bus wake_diag` reply (a verb
/// that reads no brain) on each transport.
async fn digests(servers: &mut Servers, session: &str) -> [String; 2] {
    let args = json!({ "op": "wake_diag" });
    let req = authed(VerbRequest {
        session_id: session.to_string(),
        args_json: args.to_string(),
        request_id: unique_request_id("bus"),
    });
    let resp = servers.client.bus(req).await.unwrap();
    let (_, terminal) = collect(resp.into_inner()).await.unwrap();
    assert!(!terminal.is_error);
    let reply = mcp_reply(servers.http_addr, session, "bus", args).await;
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    let http = reply["result"]["content"][1]["text"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    [terminal.digest, http]
}

#[tokio::test]
async fn m1_a_failed_digest_is_announced_not_absent() {
    let home = tempfile::tempdir().unwrap();
    {
        let state = test_state(home.path());
        register(&state, "sess-broken", &["team/beta"], &["team/beta"]).await;
    }
    make_unopenable(home.path(), "team/beta");
    let mut servers = serve(test_state(home.path())).await;

    for digest in digests(&mut servers, "sess-broken").await {
        assert!(
            digest.starts_with("braind-digest: bus digest unavailable: "),
            "{digest:?}"
        );
        assert!(digest.contains("model pin mismatch"), "{digest}");
        assert!(digest.ends_with("; pull the inbox"), "{digest}");
        assert_eq!(digest.lines().count(), 1, "{digest}");
        assert!(digest.len() <= 300, "bounded: {} bytes", digest.len());
    }
}

#[tokio::test]
async fn m1_one_unopenable_prefix_member_is_skipped_and_reported() {
    let home = tempfile::tempdir().unwrap();
    let chat = {
        let state = test_state(home.path());
        for brain in ["team/alpha", "team/beta"] {
            state
                .create_brain(&BrainName::parse(brain).unwrap(), "team space")
                .await
                .unwrap();
        }
        dispatch(
            &state,
            "sess-team",
            "attach",
            json!({ "brains": ["team/"],
                    "agent": { "harness": "muse", "subscriptions": ["team/"] } }),
        )
        .await;
        let out = dispatch(
            &state,
            "sess-writer",
            "bus",
            json!({ "op": "publish", "brain": "team/alpha", "class": "chat",
                    "body": "the build finished" }),
        )
        .await;
        out["ref"].as_str().unwrap().to_string()
    };
    make_unopenable(home.path(), "team/beta");
    let state = test_state(home.path());
    let mut servers = serve(state.clone()).await;

    for digest in digests(&mut servers, "sess-team").await {
        assert!(digest.contains(&chat), "{digest}");
        assert!(digest.contains("chat=1"), "{digest}");
        let skipped = digest
            .lines()
            .find(|l| l.contains("skipped"))
            .unwrap_or_else(|| panic!("the skipped brain is reported: {digest}"));
        assert!(skipped.contains("team/beta"), "{skipped}");
        // Composing stream notices onto it keeps the report.
        let composed = braind::bus::compose_terminal_digest(
            &digest,
            &[],
            &["cursor expired".to_string()],
            &[],
            0,
        );
        assert!(composed.contains(skipped), "{composed}");
        assert!(composed.contains("RESYNC REQUIRED"), "{composed}");
    }
    // The explicit pull reports it too.
    let pulled = dispatch(&state, "sess-team", "bus", json!({ "op": "digest" })).await;
    assert!(
        pulled["notices"][0]
            .as_str()
            .is_some_and(|n| n.contains("team/beta")),
        "{pulled}"
    );
    // The healthy brain stays usable: its events page and ack.
    let page = dispatch(&state, "sess-team", "bus", json!({ "op": "inbox" })).await;
    let ids: Vec<&str> = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["event_id"].as_str().unwrap())
        .collect();
    assert_eq!(ids.len(), 2, "registration delta and chat: {page}");
    dispatch(
        &state,
        "sess-team",
        "bus",
        json!({ "op": "ack", "event_ids": ids }),
    )
    .await;
    // With nothing left unacked the skip is still announced.
    for digest in digests(&mut servers, "sess-team").await {
        assert!(digest.contains("team/beta"), "{digest:?}");
    }
}

// ── reading what was acked ───────────────────────────────────────────────

#[tokio::test]
async fn m1_an_acked_event_stays_readable_after_unsubscribing() {
    let home = tempfile::tempdir().unwrap();
    let state = test_state(home.path());
    register(&state, "sess-reader", &["room"], &["room"]).await;
    let out = dispatch(&state, "sess-writer", "bus", publish_args("note")).await;
    let id = event_id_of(out["ref"].as_str().unwrap()).to_string();
    let page = dispatch(&state, "sess-reader", "bus", json!({ "op": "inbox" })).await;
    let ids: Vec<&str> = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["event_id"].as_str().unwrap())
        .collect();
    assert!(ids.contains(&id.as_str()), "{page}");
    let args = json!({ "op": "ack", "event_ids": ids });
    dispatch(&state, "sess-reader", "bus", args).await;
    state
        .update_session("sess-reader", |s| {
            s.subscriptions = vec!["elsewhere".into()]
        })
        .unwrap();

    let args = json!({ "op": "read_ack", "event_ids": [id] });
    let read = dispatch(&state, "sess-reader", "bus", args).await;
    assert!(read.to_string().contains(&id), "{read}");
    // An event this session was never given stays foreign.
    let out = dispatch(&state, "sess-writer", "bus", publish_args("later")).await;
    let later = event_id_of(out["ref"].as_str().unwrap()).to_string();
    let args = json!({ "op": "read_ack", "event_ids": [later] });
    let refusal = dispatch_err(&state, "sess-reader", "bus", args).await;
    assert!(refusal.contains(&later), "{refusal}");
}

// ── subscribe ────────────────────────────────────────────────────────────

/// `subscribe` replaces the stored set, so an omitted argument is
/// refused rather than read as "clear"; only an explicit `[]` clears.
#[tokio::test]
async fn subscribe_requires_its_argument_and_an_empty_list_clears() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    let s = "sess-subscribe";
    register(&st, s, &["room"], &[]).await;
    let subs = ["room", "hall/"];
    dispatch(
        &st,
        s,
        "bus",
        json!({ "op": "subscribe", "subscriptions": subs }),
    )
    .await;

    let refusal = dispatch_err(&st, s, "bus", json!({ "op": "subscribe" })).await;
    assert!(
        refusal.contains("bus subscribe requires subscriptions (pass [] to clear)"),
        "{refusal}"
    );
    assert_eq!(st.session(s).subscriptions, subs);

    let cleared = dispatch(
        &st,
        s,
        "bus",
        json!({ "op": "subscribe", "subscriptions": [] }),
    )
    .await;
    assert_eq!(cleared["subscriptions"], json!([]));
    assert!(st.session(s).subscriptions.is_empty());
}

// ── publish receipts and refusals ────────────────────────────────────────

/// The same home under other `[bus]` caps: a restart with a changed config.
fn test_state_capped(
    home: &std::path::Path,
    set: impl FnOnce(&mut braind::config::BusConfig),
) -> Arc<AppState> {
    let embedder = Arc::new(HashEmbedder::new(64));
    let mut config = Config::default();
    config.origin.user = Some("tester".into());
    config.origin.host = Some("testhost".into());
    set(&mut config.bus);
    AppState::open(BraindHome::new(home), config, embedder.clone(), embedder).unwrap()
}

/// A rate refusal passes with time, so it leaves no receipt behind: the
/// same `request_id` lands once capacity is free, and only once.
#[tokio::test]
async fn a_rate_limited_publish_is_retryable_under_the_same_request_id() {
    let home = tempfile::tempdir().unwrap();
    let s = "sess-limited";
    register(&test_state(home.path()), s, &["room"], &["room"]).await;
    let args = json!({ "op": "publish", "brain": "room", "class": "chat",
                       "body": "blocked for now", "request_id": "retry-rate" });
    {
        let st = test_state_capped(home.path(), |bus| {
            bus.burst = 0;
            bus.rate_per_min = 0;
        });
        let refusal = dispatch_err(&st, s, "bus", args.clone()).await;
        assert!(refusal.contains("bus rate limited"), "{refusal}");
    }
    let st = test_state(home.path());
    let first = dispatch(&st, s, "bus", args.clone()).await;
    let again = dispatch(&st, s, "bus", args).await;
    assert_eq!(first, again, "the landed publish replays");
    let page = dispatch(&st, s, "bus", json!({ "op": "inbox" })).await;
    assert_eq!(items_of_class(&page, "chat").len(), 1, "{page}");
}

/// A refusal the request itself decides stays the stored answer for its
/// `request_id`, whatever changes afterwards.
#[tokio::test]
async fn a_validation_refusal_stays_stored_for_its_request_id() {
    let home = tempfile::tempdir().unwrap();
    let s = "sess-oversize";
    register(&test_state(home.path()), s, &["room"], &["room"]).await;
    let args = json!({ "op": "publish", "brain": "room", "class": "chat",
                       "body": "x".repeat(100), "request_id": "retry-oversize" });
    let refusal = {
        let st = test_state_capped(home.path(), |bus| bus.max_body_bytes = 10);
        dispatch_err(&st, s, "bus", args.clone()).await
    };
    assert!(refusal.contains("event body is 100 bytes"), "{refusal}");
    let st = test_state(home.path());
    assert_eq!(dispatch_err(&st, s, "bus", args).await, refusal);
}

/// A store another writer holds past the busy timeout refuses the
/// append without consuming the `request_id`.
#[tokio::test]
async fn a_busy_store_refusal_is_retryable_under_the_same_request_id() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    let s = "sess-busy";
    register(&st, s, &["room"], &["room"]).await;
    let args = json!({ "op": "publish", "brain": "room", "class": "chat",
                       "body": "held up", "request_id": "retry-busy" });
    let state_db = BraindHome::new(home.path())
        .brain_dir(&BrainName::parse("room").unwrap())
        .join(brain_store::partition::STATE_DB);
    let holder = rusqlite::Connection::open(state_db).unwrap();
    holder.execute_batch("BEGIN IMMEDIATE").unwrap();
    let refusal = dispatch_err(&st, s, "bus", args.clone()).await;
    assert!(refusal.contains("database is locked"), "{refusal}");
    holder.execute_batch("ROLLBACK").unwrap();

    dispatch(&st, s, "bus", args).await;
    let page = dispatch(&st, s, "bus", json!({ "op": "inbox" })).await;
    assert_eq!(items_of_class(&page, "chat").len(), 1, "{page}");
}

// ── inbox paging ─────────────────────────────────────────────────────────

/// A page the limit cut says so and counts what is left; the items
/// left behind are not handed over, so they cannot be acked yet.
#[tokio::test]
async fn inbox_reports_what_the_page_left_behind() {
    let home = tempfile::tempdir().unwrap();
    let st = test_state(home.path());
    let s = "sess-long";
    register(&st, s, &["room"], &["room"]).await;
    let mut chats = Vec::new();
    for i in 0..60 {
        let out = dispatch(&st, s, "bus", publish_args(&format!("m{i}"))).await;
        chats.push(event_id_of(out["ref"].as_str().unwrap()).to_string());
    }

    // 60 chats and the one registration delta are owed.
    let page = dispatch(&st, s, "bus", json!({ "op": "inbox" })).await;
    assert_eq!(page["items"].as_array().unwrap().len(), 50);
    assert_eq!(page["truncated"], true, "{page}");
    assert_eq!(page["remaining"], 11, "{page}");

    let beyond = chats.last().unwrap();
    let refusal = dispatch_err(&st, s, "bus", json!({ "op": "ack", "event_ids": [beyond] })).await;
    assert!(refusal.contains(beyond.as_str()), "{refusal}");

    let all = dispatch(&st, s, "bus", json!({ "op": "inbox", "limit": 500 })).await;
    assert_eq!(all["items"].as_array().unwrap().len(), 61);
    assert_eq!(all["truncated"], false, "{all}");
    assert_eq!(all["remaining"], 0, "{all}");
}
