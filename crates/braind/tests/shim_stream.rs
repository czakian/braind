//! T3c (plan/braind-next item 33): the shim Session-stream client +
//! MCP-visible digest. The shim holds the bidi Session stream beside
//! its verb RPCs; daemon frames (events, gap digests, resyncs) and
//! the daemon-rendered terminal digest surface on the NEXT
//! `tools/call` reply ONLY as `content[1]` — `content[0].text` stays
//! byte-identical to the reassembled `result_json` (real-shim G1
//! invariant), and an absent digest means no `content[1]` at all.
//! Acks are observed on the bus verb surface (`bus` op `ack`, item
//! 40/M1) and forwarded as stream Ack frames; the shim NEVER
//! self-acks on send, flush, or digest inclusion.
#![cfg(feature = "grpc")]

use std::sync::Arc;
use std::time::Duration;

use brain_core::BrainName;
use brain_embed::hash_embed::HashEmbedder;
use brain_store::BraindHome;
use braind::config::Config;
use braind::grpc::{collect, connect, serve_with, Request, VerbRequest};
use braind::shim::{shim, ShimClient, ShimLabels};
use braind::state::AppState;
use serde_json::{json, Value};

const A: &str = "space/a";
const SID: &str = "shim-stream-sess";

fn test_config() -> Config {
    let mut config = Config::default();
    config.origin.user = Some("tester".into());
    config.origin.host = Some("testhost".into());
    // Bus ingest caps are not what this file tests.
    config.bus.burst = 1_000_000;
    config.bus.rate_per_min = 1_000_000;
    config
}

const TOKEN: &str = "shim-stream-token";

/// One request carrying the daemon's bearer token.
fn authed<T>(message: T) -> Request<T> {
    braind::grpc::attach_bearer(Request::new(message), Some(TOKEN)).unwrap()
}

/// A daemon (real AppState + real gRPC front-end) over `home`.
async fn daemon(home: &std::path::Path) -> (Arc<AppState>, std::net::SocketAddr) {
    let e = Arc::new(HashEmbedder::new(64));
    let state = AppState::open(BraindHome::new(home), test_config(), e.clone(), e).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let serve_state = state.clone();
    std::fs::write(serve_state.home.token_path(), TOKEN).unwrap();
    tokio::spawn(async move {
        let _ = serve_with(serve_state, listener, 512).await;
    });
    (state, addr)
}

async fn create(state: &AppState, name: &str) {
    state
        .create_brain(&BrainName::parse(name).unwrap(), "shim stream test space")
        .await
        .unwrap();
}

fn eid(n: u128) -> String {
    ulid::Ulid::from(n).to_string()
}

/// Direct bus append with an explicit stable id (the E5 test API).
async fn publish(
    state: &AppState,
    n: u128,
    class: brain_store::EventClass,
    body: &str,
    tags: &[&str],
) -> String {
    publish_in(state, A, n, class, body, tags).await
}

async fn publish_in(
    state: &AppState,
    space: &str,
    n: u128,
    class: brain_store::EventClass,
    body: &str,
    tags: &[&str],
) -> String {
    let b = state
        .brain(&BrainName::parse(space).unwrap())
        .await
        .unwrap();
    let mut ev = brain_store::NewEvent::new(eid(n), class, body.to_string());
    ev.agent_id = Some("writer-agent".into());
    ev.tags = tags.iter().map(|t| t.to_string()).collect();
    b.partition
        .bus()
        .append_with_caps(&ev, &state.config.bus.caps(), chrono::Utc::now())
        .unwrap()
        .event_id
}

fn labels(subscriptions: &[&str]) -> ShimLabels {
    ShimLabels {
        harness: Some("muse-test".into()),
        model: Some("test-model".into()),
        harness_session: Some("hs-shim-stream".into()),
        cwd: Some("/repo/shim-stream-test".into()),
        persona: None,
        role: None,
        parent_agent_id: None,
        subscriptions: subscriptions.iter().map(|s| s.to_string()).collect(),
    }
}

fn shim_for(addr: std::net::SocketAddr, subscriptions: &[&str]) -> ShimClient {
    ShimClient::with_session_id(
        format!("http://{addr}"),
        labels(subscriptions),
        SID.to_string(),
    )
    .with_token(Some(TOKEN.into()))
    .unwrap()
}

/// Feed one batch of JSON-RPC lines through the shim loop; parsed replies.
async fn drive(client: &mut ShimClient, lines: &[String]) -> Vec<Value> {
    let input = lines.join("\n") + "\n";
    let mut out = Vec::new();
    shim(client, input.as_bytes(), &mut out).await.unwrap();
    String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn call_line(id: u64, tool: &str, args: Value) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call",
            "params": { "name": tool, "arguments": args } })
    .to_string()
}

async fn call_one(client: &mut ShimClient, id: u64, tool: &str, args: Value) -> Value {
    let replies = drive(client, &[call_line(id, tool, args)]).await;
    assert_eq!(replies.len(), 1, "one reply per request: {replies:?}");
    replies.into_iter().next().unwrap()
}

/// The reply's content array (MCP tool result).
fn content(reply: &Value) -> Vec<Value> {
    reply["result"]["content"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

fn content0(reply: &Value) -> String {
    content(reply)[0]["text"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

fn content1(reply: &Value) -> Option<String> {
    content(reply)
        .get(1)
        .and_then(|c| c["text"].as_str().map(String::from))
}

/// A call whose `content[0]` is deterministic either side of a bus
/// publish: the empty plan list of the subscribed space.
async fn probe(client: &mut ShimClient, id: u64) -> Value {
    call_one(client, id, "plan", json!({ "brain": A, "op": "list" })).await
}

/// Probe (idempotently) until the digest carries `needle` — the
/// daemon's live tail polls, so presentation is near-immediate but a
/// test must not race one poll interval. Returns the winning reply.
async fn probe_until_digest(client: &mut ShimClient, needle: &str) -> Value {
    for i in 0..200u64 {
        let reply = probe(client, 1000 + i).await;
        if content1(&reply).is_some_and(|d| d.contains(needle)) {
            return reply;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("digest naming {needle} never surfaced")
}

/// Attach the shim session to the space (first forwarded call also
/// registers the agent + opens the Session stream).
async fn attach_space(client: &mut ShimClient) {
    let reply = call_one(client, 1, "attach", json!({ "brains": [A] })).await;
    assert_eq!(reply["result"]["isError"], false, "attach: {reply}");
}

// ── (a) digest as content[1], content[0] invariant ───────────────────────

#[tokio::test]
async fn digest_rides_content1_and_content0_is_byte_identical() {
    use brain_store::EventClass as StoreClass;
    let home = tempfile::tempdir().unwrap();
    let (state, addr) = daemon(home.path()).await;
    create(&state, A).await;
    let mut client = shim_for(addr, &[A]);
    attach_space(&mut client).await;

    // Baseline before any publish: at most the M4 registration
    // presence_delta may ride content[1] (whether the stream
    // Register landed after the attach commit — and thus emitted
    // into this space — is an ordering race inside the shim; both
    // are lawful "attached at that moment" outcomes). No other
    // class may appear yet. (The pure absent-digest invariant is
    // covered by `no_subscriptions_no_digest_content` below.)
    let baseline = probe(&mut client, 2).await;
    if let Some(digest) = content1(&baseline) {
        assert!(
            digest.contains("presence_delta"),
            "only the registration delta before publishes: {digest}"
        );
        assert!(
            !digest.contains("chat") && !digest.contains("blocker"),
            "no published classes before publishes: {digest}"
        );
    }

    let chat = publish(&state, 101, StoreClass::Chat, "standup notes", &[]).await;
    let blocker = publish(
        &state,
        102,
        StoreClass::Blocker,
        "waiting on the fixture",
        &["space/topic"],
    )
    .await;

    let reply = probe_until_digest(&mut client, &blocker).await;
    assert_eq!(
        content0(&reply),
        content0(&baseline),
        "content[0] byte-identical to the no-event run"
    );
    let items = content(&reply);
    assert_eq!(items.len(), 2, "result plus exactly one digest item");
    assert_eq!(items[1]["type"], "text");
    let digest = content1(&reply).unwrap();
    assert!(
        digest.starts_with("braind-digest:"),
        "stable machine-findable header line: {digest}"
    );
    for needle in [
        "blocker",
        "chat",
        &chat,
        &blocker,
        &format!("{A}:events:{chat}"),
        &format!("{A}:events:{blocker}"),
        "space/topic",
        "waiting on the fixture",
    ] {
        assert!(digest.contains(needle), "digest names {needle}: {digest}");
    }

    // The stream client really consumed the frames: both events sit
    // in the shim's bounded buffer, unacked (digest inclusion and
    // presentation NEVER ack — the daemon cursor is unmoved).
    // (Filtered of the possible M4 registration presence_delta,
    // whose arrival races the attach — see the baseline above.)
    let mut buffered: Vec<String> = Vec::new();
    for _ in 0..200 {
        buffered = client
            .buffered_events()
            .iter()
            .filter(|e| e.class != braind::bus::EventClass::PresenceDelta)
            .map(|e| e.event_id.clone())
            .collect();
        if buffered.len() == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(buffered, [chat.clone(), blocker.clone()], "stream buffer");
    assert!(
        state.session(SID).cursor_blob.is_none(),
        "receiving/previewing must not advance the cursor"
    );
}

// ── (b) dropped reply (no ack) redelivers the same ids ───────────────────

#[tokio::test]
async fn dropped_reply_without_ack_redelivers_same_ids_after_relaunch() {
    use brain_store::EventClass as StoreClass;
    let home = tempfile::tempdir().unwrap();
    let (state, addr) = daemon(home.path()).await;
    create(&state, A).await;
    {
        let mut client = shim_for(addr, &[A]);
        attach_space(&mut client).await;
        let e1 = publish(&state, 201, StoreClass::Chat, "hello again", &[]).await;
        let reply = probe_until_digest(&mut client, &e1).await;
        assert!(content1(&reply).unwrap().contains(&e1));
        // The shim dies here without any ack (dropped reply): the
        // client, its stream and its local buffer all vanish.
    }
    assert!(
        state.session(SID).cursor_blob.is_none(),
        "a dropped reply settles exactly like never receiving it"
    );

    // Relaunch: a fresh shim process on the same session re-Registers
    // and the SAME event_id is presented again — redelivery, not loss.
    let mut client = shim_for(addr, &[A]);
    let e1 = eid(201);
    let reply = probe_until_digest(&mut client, &e1).await;
    assert!(content1(&reply)
        .unwrap()
        .contains(&format!("{A}:events:{e1}")));
}

// ── (c) ack via the frozen bus surface advances the durable cursor ───────

#[tokio::test]
async fn ack_on_the_bus_surface_advances_cursor_across_restarts() {
    use brain_store::EventClass as StoreClass;
    let home = tempfile::tempdir().unwrap();
    let (state, addr) = daemon(home.path()).await;
    create(&state, A).await;
    let e1 = publish(&state, 301, StoreClass::Chat, "first", &[]).await;
    let e2 = publish(&state, 302, StoreClass::Chat, "second", &[]).await;

    {
        let mut client = shim_for(addr, &[A]);
        attach_space(&mut client).await;
        let reply = probe_until_digest(&mut client, &e2).await;
        let digest = content1(&reply).unwrap();
        assert!(digest.contains(&e1) && digest.contains(&e2), "{digest}");

        // The agent acks ONLY e1 on the frozen surface (the `bus`
        // verb's ack op, item 40/M1). The shim parses it
        // pre-dispatch and forwards an Ack frame; whether the verb
        // RPC itself exists in this build, the forwarded ack is what
        // must move the daemon cursor.
        let _ack_reply = call_one(
            &mut client,
            50,
            "bus",
            json!({ "op": "ack", "event_ids": [e1] }),
        )
        .await;
        for _ in 0..200 {
            if state.session(SID).cursor_blob.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(
            state.session(SID).cursor_blob.is_some(),
            "forwarded ack advanced the durable cursor"
        );
    }

    // Daemon restart over the same home + shim relaunch on the same
    // session: the acked event never reappears, the unacked does.
    let (state2, addr2) = daemon(home.path()).await;
    assert!(
        state2.session(SID).cursor_blob.is_some(),
        "cursor is durable"
    );
    let mut client = shim_for(addr2, &[A]);
    let e3 = publish(&state2, 303, StoreClass::Chat, "third, later", &[]).await;
    let reply = probe_until_digest(&mut client, &e3).await;
    let digest = content1(&reply).unwrap();
    assert!(digest.contains(&e2), "unacked remainder survives: {digest}");
    assert!(digest.contains(&e3), "the later event shows: {digest}");
    assert!(
        !digest.contains(&e1),
        "acked event never reappears after restart: {digest}"
    );
}

// ── (d) Resync surfaces as a loud digest line ────────────────────────────

#[tokio::test]
async fn resync_frame_surfaces_as_a_loud_digest_line() {
    use brain_store::EventClass as StoreClass;
    let home = tempfile::tempdir().unwrap();
    let (state, addr) = daemon(home.path()).await;
    create(&state, A).await;
    let e1 = publish(&state, 401, StoreClass::Chat, "after resync", &[]).await;

    // The shim carries an unusable stored cursor (as if written by an
    // older build): Register presents it, the daemon answers Resync,
    // and the shim must show that loudly — never a silent gap.
    let mut client = shim_for(addr, &[A]).with_cursor(b"not-a-real-cursor".to_vec());
    // The notice lands on whichever tools/call reply is next after
    // the Resync frame — the attach reply itself when the frame
    // wins the race with the attach dispatch, else a later probe.
    let attach_reply = call_one(&mut client, 1, "attach", json!({ "brains": [A] })).await;
    assert_eq!(
        attach_reply["result"]["isError"], false,
        "attach: {attach_reply}"
    );
    let digest = match content1(&attach_reply) {
        Some(d) if d.contains("RESYNC REQUIRED") => d,
        _ => content1(&probe_until_digest(&mut client, "RESYNC REQUIRED").await).unwrap(),
    };
    assert!(
        digest.contains("RESYNC REQUIRED"),
        "loud resync line: {digest}"
    );
    // And replay continues from the resync point: the event shows.
    let reply = probe_until_digest(&mut client, &e1).await;
    assert!(content1(&reply)
        .unwrap()
        .contains(&format!("{A}:events:{e1}")));
}

// ── (e) no subscriptions / no events: no content[1] at all ───────────────

#[tokio::test]
async fn no_subscriptions_no_digest_content() {
    use brain_store::EventClass as StoreClass;
    let home = tempfile::tempdir().unwrap();
    let (state, addr) = daemon(home.path()).await;
    create(&state, A).await;
    publish(&state, 501, StoreClass::Chat, "not for you", &[]).await;

    let mut client = shim_for(addr, &[]);
    attach_space(&mut client).await;
    for i in 0..3u64 {
        let reply = probe(&mut client, 10 + i).await;
        assert_eq!(
            content(&reply).len(),
            1,
            "unsubscribed session gets no digest: {reply}"
        );
    }
    assert!(client.buffered_events().is_empty(), "nothing streamed");
}

// ── native terminal envelope: agent_id + the same rendered digest ────────

#[tokio::test]
async fn terminal_envelope_carries_agent_id_and_digest() {
    use brain_store::EventClass as StoreClass;
    let home = tempfile::tempdir().unwrap();
    let (state, addr) = daemon(home.path()).await;
    create(&state, A).await;
    let mut client = connect(&format!("http://{addr}")).await.unwrap();

    // Register + subscribe + attach over the native verb RPCs.
    let attach_args = json!({
        "brains": [A],
        "agent": { "harness": "native-test", "subscriptions": [A] },
    });
    let resp = client
        .attach(authed(VerbRequest {
            session_id: "native-sess".into(),
            args_json: attach_args.to_string(),
            request_id: String::new(),
        }))
        .await
        .unwrap();
    let (_bytes, terminal) = collect(resp.into_inner()).await.unwrap();
    let agent_id = terminal.agent_id.clone();
    assert!(!agent_id.is_empty(), "envelope names the session's agent");
    assert_eq!(
        state.session("native-sess").agent_id.as_deref(),
        Some(agent_id.as_str())
    );
    // M4: this very registration's presence_delta (emitted into the
    // just-attached space, after the registry commit and before
    // this reply's terminal digest was computed) is the ONLY
    // unacked event the envelope can name yet.
    assert!(
        terminal.digest.starts_with("braind-digest:")
            && terminal.digest.contains("presence_delta")
            && !terminal.digest.contains("blocker"),
        "attach envelope names only its own registration delta: {}",
        terminal.digest
    );

    let e1 = publish(&state, 601, StoreClass::Blocker, "native blocker", &[]).await;
    let resp = client
        .plan(authed(VerbRequest {
            session_id: "native-sess".into(),
            args_json: json!({ "brain": A, "op": "list" }).to_string(),
            request_id: String::new(),
        }))
        .await
        .unwrap();
    let (bytes, terminal) = collect(resp.into_inner()).await.unwrap();
    assert_eq!(terminal.agent_id, agent_id);
    assert!(
        terminal.digest.starts_with("braind-digest:"),
        "same rendered digest the shim computes: {}",
        terminal.digest
    );
    assert!(terminal.digest.contains(&e1), "{}", terminal.digest);
    assert!(terminal.digest.contains(&format!("{A}:events:{e1}")));
    // The digest rides the envelope only: result_json is the bare
    // verb result, exactly as /mcp returns it.
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert!(body.get("items").is_some(), "bare plan list result: {body}");

    // A session with neither agent nor subscriptions: frozen empties.
    let resp = client
        .plan(authed(VerbRequest {
            session_id: "bare-sess".into(),
            args_json: json!({ "brain": A, "op": "list" }).to_string(),
            request_id: String::new(),
        }))
        .await
        .unwrap();
    let (_bytes, terminal) = collect(resp.into_inner()).await.unwrap();
    assert!(terminal.agent_id.is_empty() && terminal.digest.is_empty());
}

// ── plan/braind-next item 65 (transport review 472f) ─────────────────────

const B: &str = "space/b";

/// The full `agent` labels object a labelled attach carries — the
/// same labels `labels()` launches with, plus a subscription set.
fn agent_labels(subscriptions: &[&str]) -> Value {
    json!({
        "harness": "muse-test",
        "model": "test-model",
        "harness_session": "hs-shim-stream",
        "cwd": "/repo/shim-stream-test",
        "subscriptions": subscriptions,
    })
}

fn durable_subscriptions(state: &AppState) -> Vec<String> {
    state
        .registry
        .restore(SID)
        .unwrap()
        .and_then(|r| r.state)
        .map(|s| s.subscriptions)
        .unwrap_or_default()
}

fn buffered_ids(client: &ShimClient) -> Vec<String> {
    client
        .buffered_events()
        .iter()
        .filter(|e| e.class != braind::bus::EventClass::PresenceDelta)
        .map(|e| e.event_id.clone())
        .collect()
}

async fn wait_buffered(client: &ShimClient, id: &str) {
    for _ in 0..200 {
        if buffered_ids(client).iter().any(|b| b == id) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("event {id} never reached the stream buffer");
}

// F4: a refused bus acknowledgement is refused EVERYWHERE — the MCP
// reply, the durable checkpoint, the local stream buffer and the
// daemon inbox — because the bus verb's result is the one authority
// (no second, independent forwarded Ack frame, no early buffer drop).
#[tokio::test]
async fn refused_bus_ack_leaves_checkpoint_buffer_and_replay_untouched() {
    use brain_store::EventClass as StoreClass;
    let home = tempfile::tempdir().unwrap();
    let (state, addr) = daemon(home.path()).await;
    create(&state, A).await;
    let e1 = publish(&state, 701, StoreClass::Chat, "first", &[]).await;
    let e2 = publish(&state, 702, StoreClass::Chat, "second", &[]).await;
    let mut client = shim_for(addr, &[A]);
    attach_space(&mut client).await;
    probe_until_digest(&mut client, &e2).await;
    wait_buffered(&client, &e1).await;
    wait_buffered(&client, &e2).await;

    // Gap: e2 before e1 — the daemon refuses the ack.
    let reply = call_one(
        &mut client,
        60,
        "bus",
        json!({ "op": "ack", "event_ids": [e2] }),
    )
    .await;
    assert_eq!(reply["result"]["isError"], true, "refused ack: {reply}");
    // Give any (wrongly) forwarded stream frame time to act.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        durable_cursor(&state).is_none(),
        "a refused ack advanced no checkpoint"
    );
    assert_eq!(
        buffered_ids(&client),
        [e1.clone(), e2.clone()],
        "a refused ack settles nothing locally"
    );
    let next = probe_until_digest(&mut client, &e2).await;
    let digest = content1(&next).unwrap();
    assert!(digest.contains(&e1) && digest.contains(&e2), "{digest}");
    assert!(
        !digest.contains("stream error") && !digest.contains("frame refused"),
        "no second refusal surfaced from a forwarded frame: {digest}"
    );

    // The lawful ack of e1 then moves the checkpoint and settles
    // e1 locally only after the verb confirmed it.
    let ok = call_one(
        &mut client,
        61,
        "bus",
        json!({ "op": "ack", "event_ids": [e1] }),
    )
    .await;
    assert_eq!(ok["result"]["isError"], false, "lawful ack: {ok}");
    assert!(durable_cursor(&state).is_some(), "checkpoint advanced");
    assert!(
        !buffered_ids(&client).contains(&e1),
        "confirmed ack settled the local buffer"
    );
}

fn durable_cursor(state: &AppState) -> Option<Vec<u8>> {
    state
        .registry
        .restore(SID)
        .unwrap()
        .and_then(|r| r.state)
        .and_then(|s| s.cursor_blob)
}

// F5: an attach REPLACES the subscription set — A to B to empty —
// and the open stream follows the committed set; a relaunch carrying
// startup defaults must not clobber a durable change.
#[tokio::test]
async fn attach_subscription_replacement_governs_the_open_stream_and_relaunch() {
    use brain_store::EventClass as StoreClass;
    let home = tempfile::tempdir().unwrap();
    let (state, addr) = daemon(home.path()).await;
    create(&state, A).await;
    create(&state, B).await;
    let mut client = shim_for(addr, &[A]);
    attach_space(&mut client).await;
    assert_eq!(durable_subscriptions(&state), [A], "launch defaults apply");

    // A -> B.
    let reply = call_one(
        &mut client,
        2,
        "attach",
        json!({ "agent": agent_labels(&[B]) }),
    )
    .await;
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(
        durable_subscriptions(&state),
        [B],
        "the stream never re-adds the removed A"
    );
    let a1 = publish(&state, 801, StoreClass::Blocker, "a after replacement", &[]).await;
    let b1 = publish_in(
        &state,
        B,
        802,
        StoreClass::Blocker,
        "b after replacement",
        &[],
    )
    .await;
    wait_buffered(&client, &b1).await;
    assert!(
        !buffered_ids(&client).contains(&a1),
        "A no longer streams: {:?}",
        buffered_ids(&client)
    );

    // B -> empty.
    let reply = call_one(
        &mut client,
        3,
        "attach",
        json!({ "agent": agent_labels(&[]) }),
    )
    .await;
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(durable_subscriptions(&state).is_empty());
    let b2 = publish_in(&state, B, 803, StoreClass::Blocker, "b after clear", &[]).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(
        !buffered_ids(&client).contains(&b2),
        "an empty replacement streams nothing: {:?}",
        buffered_ids(&client)
    );

    // Relaunch with startup defaults [A] over a durable [B].
    let reply = call_one(
        &mut client,
        4,
        "attach",
        json!({ "agent": agent_labels(&[B]) }),
    )
    .await;
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    drop(client);
    let mut relaunched = shim_for(addr, &[A]);
    let reply = probe(&mut relaunched, 5).await;
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(
        durable_subscriptions(&state),
        [B],
        "startup defaults never overwrite the restored set"
    );
    let a2 = publish(&state, 804, StoreClass::Blocker, "a after relaunch", &[]).await;
    let b3 = publish_in(&state, B, 805, StoreClass::Blocker, "b after relaunch", &[]).await;
    wait_buffered(&relaunched, &b3).await;
    assert!(!buffered_ids(&relaunched).contains(&a2));
}

// F11: a locally synthesized unknown-tool refusal carries the same
// pending-event digest as the HTTP edge's refusal of the same call.
#[tokio::test]
async fn unknown_tool_refusal_digest_matches_the_http_edge() {
    use brain_store::EventClass as StoreClass;
    let home = tempfile::tempdir().unwrap();
    let (state, addr) = daemon(home.path()).await;
    create(&state, A).await;
    // The HTTP edge over the same daemon state.
    let http = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let http_port = http.local_addr().unwrap().port();
    let http_state = state.clone();
    tokio::spawn(async move {
        let _ = axum::serve(http, braind::mcp::router(http_state, TOKEN.into())).await;
    });
    let mut config = test_config();
    config.daemon.bind = "127.0.0.1".into();
    config.daemon.port = http_port;
    let mut edge = braind::client::McpClient::for_home(home.path(), &config).unwrap();
    edge.resume_session(SID.to_string());

    let mut client = shim_for(addr, &[A]);
    attach_space(&mut client).await;
    let blocker = publish(&state, 901, StoreClass::Blocker, "needs an answer", &[]).await;
    probe_until_digest(&mut client, &blocker).await;

    let msg = |id: u64| {
        json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call",
                "params": { "name": "wat", "arguments": {} } })
    };
    let over_http = edge.forward(&msg(77)).await.unwrap().expect("http reply");
    assert!(
        content1(&over_http).is_some_and(|d| d.contains(&blocker)),
        "HTTP refusal carries the pending digest: {over_http}"
    );
    // The shim's digest is its stream buffer's: eventually the same
    // inbox the daemon renders for HTTP (the poll absorbs the lag).
    let mut over_shim = call_one(&mut client, 77, "wat", json!({})).await;
    for _ in 0..200 {
        if over_shim == over_http {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
        over_shim = call_one(&mut client, 77, "wat", json!({})).await;
    }
    assert_eq!(
        over_shim, over_http,
        "the unknown-tool refusal is identical on both edges"
    );
}

/// A severable TCP proxy in front of the daemon's gRPC listener:
/// `sever` drops every live connection (what a daemon bounce does to
/// a held stream) while the daemon state — and the proxy listener —
/// stay up, so the shim's stream must reconnect and re-Register.
struct Proxy {
    addr: std::net::SocketAddr,
    kill: tokio::sync::watch::Sender<u64>,
}

impl Proxy {
    async fn start(target: std::net::SocketAddr) -> Proxy {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (kill, kill_rx) = tokio::sync::watch::channel(0u64);
        tokio::spawn(async move {
            loop {
                let Ok((mut inbound, _)) = listener.accept().await else {
                    return;
                };
                let mut kill_rx = kill_rx.clone();
                // A connection accepted after a sever is a NEW one.
                kill_rx.borrow_and_update();
                tokio::spawn(async move {
                    let Ok(mut outbound) = tokio::net::TcpStream::connect(target).await else {
                        return;
                    };
                    tokio::select! {
                        _ = tokio::io::copy_bidirectional(&mut inbound, &mut outbound) => {}
                        _ = kill_rx.changed() => {}
                    }
                });
            }
        });
        Proxy { addr, kill }
    }

    fn sever(&self) {
        self.kill.send_modify(|n| *n += 1);
    }
}

fn register_events(state: &AppState, agent: &str) -> usize {
    state
        .registry
        .presence_events(agent)
        .unwrap()
        .iter()
        .filter(|e| e.kind == "register")
        .count()
}

// F6: a label change committed by a later attach survives the stream's
// reconnect — the reconnect resumes the COMMITTED registration rather
// than re-sending the launch labels over it — so the next stored write
// is still attributed to the new persona without resupplying labels.
#[tokio::test]
async fn stream_reconnect_keeps_labels_changed_by_a_later_attach() {
    let home = tempfile::tempdir().unwrap();
    let (state, addr) = daemon(home.path()).await;
    create(&state, A).await;
    let proxy = Proxy::start(addr).await;
    let mut launch = labels(&[A]);
    launch.persona = Some("persona-v1".into());
    let mut client =
        ShimClient::with_session_id(format!("http://{}", proxy.addr), launch, SID.to_string())
            .with_token(Some(TOKEN.into()))
            .unwrap();
    let reply = call_one(
        &mut client,
        1,
        "attach",
        json!({ "brains": [A], "write": A }),
    )
    .await;
    assert_eq!(reply["result"]["isError"], false, "{reply}");

    // A later attach legitimately changes the persona.
    let mut changed = agent_labels(&[A]);
    changed["persona"] = json!("persona-v2");
    let reply = call_one(&mut client, 2, "attach", json!({ "agent": changed })).await;
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    let ack: Value = serde_json::from_str(&content0(&reply)).unwrap();
    assert_eq!(ack["agent"]["persona"], "persona-v2", "{ack}");
    let agent = ack["agent"]["agent_id"].as_str().unwrap().to_string();

    // The held stream dies and reconnects (a fresh Register).
    let before = register_events(&state, &agent);
    proxy.sever();
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while register_events(&state, &agent) <= before {
        assert!(
            std::time::Instant::now() < deadline,
            "the stream never re-Registered after the sever"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    // A stored write without resupplying labels is still v2.
    let reply = call_one(
        &mut client,
        3,
        "learn",
        json!({ "title": "label survives reconnect", "kind": "fact", "body": "after the sever" }),
    )
    .await;
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    let learned: Value = serde_json::from_str(&content0(&reply)).unwrap();
    let record_ref = learned["ref"].as_str().unwrap();
    let brain = state.brain(&BrainName::parse(A).unwrap()).await.unwrap();
    let entity = record_ref.split(':').nth(1).unwrap();
    let shadow = brain.partition.resolve(entity).unwrap().expect("shadow");
    let rows = brain
        .knowledge
        .fetch_records(std::slice::from_ref(&shadow.current_version_id))
        .await
        .unwrap();
    let origin: Value = serde_json::from_str(&rows[0].origin).unwrap();
    assert_eq!(
        origin["agent"]["persona"], "persona-v2",
        "reconnect must not revert the committed persona: {origin}"
    );
}
