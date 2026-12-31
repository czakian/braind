//! T3b (plan/braind-next item 30): the daemon Session bidi stream
//! service over the REAL E5 `EventSource` (item 35) — Register-first
//! framing, replay, ack-only cursor advance, crash-before-ack
//! redelivery, Resync on an unusable cursor, bounded-fanout overflow
//! policy, ack refusals, ended-agent re-registration, and durable
//! Subscribe/Unsubscribe/Read/Heartbeat handling.
#![cfg(feature = "grpc")]

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use brain_core::{BrainName, NameSpec};
use brain_embed::hash_embed::HashEmbedder;
use brain_store::BraindHome;
use braind::bus::{BusEvent, EventClass as BusClass, EventPreview, EventSource};
use braind::config::Config;
use braind::grpc::pb::{client_frame, server_frame};
use braind::grpc::{
    connect, serve_with, AckFrame, Client, ClientFrame, Code, EventFrame, HeartbeatFrame,
    ReadFrame, RegisterFrame, RegisteredFrame, Request, ServerFrame, SubscribeFrame,
    UnsubscribeFrame, WireFrameErrorCode, WireRestoreStatus,
};
use braind::session_stream::{OutboundQueue, PushOutcome, QueuedFrame};
use braind::state::{AppState, Attachment};
use futures::StreamExt;
use tokio::sync::mpsc;

const A: &str = "space/a";
const B: &str = "space/b";

const TOKEN: &str = "session-stream-token";

/// One request carrying the daemon's bearer token.
fn authed<T>(message: T) -> Request<T> {
    braind::grpc::attach_bearer(Request::new(message), Some(TOKEN)).unwrap()
}

fn test_config(session_buffer_events: usize) -> Config {
    let mut config = Config::default();
    config.origin.user = Some("tester".into());
    config.origin.host = Some("testhost".into());
    config.grpc.session_buffer_events = session_buffer_events;
    // The overflow integration test publishes hundreds of chats;
    // bus ingest caps are not what this file tests.
    config.bus.burst = 1_000_000;
    config.bus.rate_per_min = 1_000_000;
    config
}

fn open_state(home: &std::path::Path, session_buffer_events: usize) -> Arc<AppState> {
    let e = Arc::new(HashEmbedder::new(64));
    AppState::open(
        BraindHome::new(home),
        test_config(session_buffer_events),
        e.clone(),
        e,
    )
    .unwrap()
}

async fn serve(state: Arc<AppState>) -> (Client, std::net::SocketAddr) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    std::fs::write(state.home.token_path(), TOKEN).unwrap();
    tokio::spawn(async move {
        let _ = serve_with(state, listener, 512).await;
    });
    let client = connect(&format!("http://{addr}")).await.unwrap();
    (client, addr)
}

async fn create(state: &AppState, name: &str) {
    state
        .create_brain(
            &BrainName::parse(name).unwrap(),
            "session stream test space",
        )
        .await
        .unwrap();
}

fn eid(n: u128) -> String {
    ulid::Ulid::from(n).to_string()
}

/// Direct bus append with an explicit stable id (the E5 test pattern).
async fn publish(
    state: &AppState,
    brain: &str,
    n: u128,
    class: brain_store::EventClass,
    body: &str,
) -> String {
    let b = state
        .brain(&BrainName::parse(brain).unwrap())
        .await
        .unwrap();
    let mut ev = brain_store::NewEvent::new(eid(n), class, body.to_string());
    ev.agent_id = Some("writer-agent".into());
    b.partition
        .bus()
        .append_with_caps(&ev, &state.config.bus.caps(), chrono::Utc::now())
        .unwrap()
        .event_id
}

// ── stream client harness ────────────────────────────────────────────────

struct Stream {
    tx: mpsc::Sender<ClientFrame>,
    rx: tonic::Streaming<ServerFrame>,
}

/// Open the RPC with `first` pre-loaded as the first client frame
/// (the handler reads frame one before returning the stream).
async fn open_stream_first(
    client: &mut Client,
    first: ClientFrame,
) -> Result<Stream, tonic::Status> {
    let (tx, rx) = mpsc::channel::<ClientFrame>(32);
    tx.send(first).await.unwrap();
    let resp = client
        .session(authed(tokio_stream::wrappers::ReceiverStream::new(rx)))
        .await?;
    Ok(Stream {
        tx,
        rx: resp.into_inner(),
    })
}

fn register(session: &str, subs: &[&str], cursor: Vec<u8>) -> ClientFrame {
    ClientFrame {
        frame: Some(client_frame::Frame::Register(RegisterFrame {
            wake_capable: false,
            wake_adapter: String::new(),
            session_id: session.to_string(),
            harness: "muse".into(),
            model: "test-model".into(),
            harness_session: "hs-1".into(),
            cwd: "/repo".into(),
            persona: String::new(),
            parent_agent_id: String::new(),
            subscriptions: subs.iter().map(|s| s.to_string()).collect(),
            cursor,
            role: String::new(),
            force_role: false,
            joined_supervised: false,
        })),
    }
}

fn ack(ids: &[&str]) -> ClientFrame {
    ClientFrame {
        frame: Some(client_frame::Frame::Ack(AckFrame {
            event_ids: ids.iter().map(|s| s.to_string()).collect(),
            settlement_target: String::new(),
            assignment_generation: 0,
        })),
    }
}

async fn send(st: &Stream, frame: ClientFrame) {
    st.tx.send(frame).await.unwrap();
}

/// Open + Register; returns the stream and the Registered frame.
async fn register_stream(
    client: &mut Client,
    session: &str,
    subs: &[&str],
    cursor: Vec<u8>,
) -> (Stream, RegisteredFrame) {
    // Pre-load the Register frame before the RPC: the handler reads
    // the first frame before it returns the response stream.
    let (tx, rx) = mpsc::channel::<ClientFrame>(32);
    tx.send(register(session, subs, cursor)).await.unwrap();
    let resp = client
        .session(authed(tokio_stream::wrappers::ReceiverStream::new(rx)))
        .await
        .expect("session RPC opens");
    let mut st = Stream {
        tx,
        rx: resp.into_inner(),
    };
    let registered = match next_frame(&mut st).await {
        server_frame::Frame::Registered(r) => r,
        other => panic!("first server frame must be Registered, got {other:?}"),
    };
    (st, registered)
}

async fn next_frame(st: &mut Stream) -> server_frame::Frame {
    let item = tokio::time::timeout(Duration::from_secs(15), st.rx.next())
        .await
        .expect("server frame within 15s")
        .expect("stream still open")
        .expect("frame is not a transport error");
    item.frame.expect("server frame carries a variant")
}

async fn next_event(st: &mut Stream) -> EventFrame {
    match next_frame(st).await {
        server_frame::Frame::Event(e) => e,
        other => panic!("expected Event frame, got {other:?}"),
    }
}

/// No frame arrives within `ms` (the stream stays open and quiet).
async fn assert_quiet(st: &mut Stream, ms: u64) {
    match tokio::time::timeout(Duration::from_millis(ms), st.rx.next()).await {
        Err(_) => {}
        Ok(item) => panic!("expected quiet stream, got {item:?}"),
    }
}

// ── first-frame law ──────────────────────────────────────────────────────

#[tokio::test]
async fn first_frame_must_be_register() {
    let home = tempfile::tempdir().unwrap();
    let state = open_state(home.path(), 16);
    let (mut client, _) = serve(state).await;

    // An Ack first refuses the whole RPC with invalid_argument.
    let err = match open_stream_first(&mut client, ack(&[&eid(1)])).await {
        Ok(_) => panic!("ack-first stream must refuse"),
        Err(status) => status,
    };
    assert_eq!(err.code(), Code::InvalidArgument, "{err}");

    // A Register with no session id refuses the same way.
    let err = match open_stream_first(&mut client, register("", &[A], vec![])).await {
        Ok(_) => panic!("empty session id must refuse"),
        Err(status) => status,
    };
    assert_eq!(err.code(), Code::InvalidArgument, "{err}");
}

// ── (a) two-space interleave + ack + replay-only-unacked ─────────────────

#[tokio::test]
async fn two_space_interleave_ack_then_replay_only_unacked() {
    use brain_store::EventClass as StoreClass;
    let home = tempfile::tempdir().unwrap();
    let state = open_state(home.path(), 16);
    create(&state, A).await;
    create(&state, B).await;
    let a1 = publish(&state, A, 101, StoreClass::Chat, "a one").await;
    let b1 = publish(&state, B, 201, StoreClass::Blocker, "b blocked").await;
    let a2 = publish(&state, A, 102, StoreClass::Chat, "a two").await;
    let b2 = publish(&state, B, 202, StoreClass::Chat, "b two").await;

    let (mut client, _) = serve(state.clone()).await;
    let (mut st, registered) = register_stream(&mut client, "sess-a", &[A, B], vec![]).await;
    assert!(!registered.agent_id.is_empty());
    assert_eq!(
        registered.restore_status,
        WireRestoreStatus::Fresh as i32,
        "never-seen registers fresh"
    );
    assert!(registered.cursor.is_empty(), "no checkpoint yet");

    let mut got: Vec<String> = Vec::new();
    for _ in 0..4 {
        got.push(next_event(&mut st).await.event_id);
    }
    let pos = |id: &str| got.iter().position(|g| g == id).expect("delivered");
    assert!(pos(&a1) < pos(&a2), "per-source order for A: {got:?}");
    assert!(pos(&b1) < pos(&b2), "per-source order for B: {got:?}");

    // Live tail: an event published after Register arrives too.
    let a3 = publish(&state, A, 103, StoreClass::Chat, "a three live").await;
    assert_eq!(next_event(&mut st).await.event_id, a3);

    // Ack the first event of each source (contiguous per source).
    send(&st, ack(&[&a1, &b1])).await;
    // Give the ack a moment to be honored, then drop the stream: the
    // durable cursor is the only evidence. Poll the session until
    // the checkpoint lands (bounded), instead of sleeping blind.
    for _ in 0..100 {
        if state.session("sess-a").cursor_blob.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        state.session("sess-a").cursor_blob.is_some(),
        "ack advanced the durable cursor"
    );
    drop(st);

    // Reconnect: ONLY the unacked remainder replays.
    let (mut st, registered) = register_stream(&mut client, "sess-a", &[A, B], vec![]).await;
    assert_eq!(registered.restore_status, WireRestoreStatus::Live as i32);
    assert!(!registered.cursor.is_empty(), "checkpoint rides Registered");
    let mut replayed: HashSet<String> = HashSet::new();
    for _ in 0..3 {
        replayed.insert(next_event(&mut st).await.event_id);
    }
    assert_eq!(
        replayed,
        HashSet::from([a2, b2, a3]),
        "acked events never replay; unacked never skip"
    );
    assert_quiet(&mut st, 400).await;
}

// ── (b) crash before ack redelivers the same ids ─────────────────────────

#[tokio::test]
async fn crash_before_ack_redelivers_same_ids() {
    use brain_store::EventClass as StoreClass;
    let home = tempfile::tempdir().unwrap();
    let state = open_state(home.path(), 16);
    create(&state, A).await;
    let e1 = publish(&state, A, 111, StoreClass::Chat, "one").await;
    let e2 = publish(&state, A, 112, StoreClass::Delegation, "do the thing").await;

    let (mut client, _) = serve(state.clone()).await;
    let (mut st, _) = register_stream(&mut client, "sess-b", &[A], vec![]).await;
    assert_eq!(next_event(&mut st).await.event_id, e1);
    assert_eq!(next_event(&mut st).await.event_id, e2);
    // "Crash": the whole stream drops with no Ack ever sent.
    drop(st);
    assert!(
        state.session("sess-b").cursor_blob.is_none(),
        "receiving alone never advances the cursor"
    );

    let (mut st, _) = register_stream(&mut client, "sess-b", &[A], vec![]).await;
    assert_eq!(next_event(&mut st).await.event_id, e1, "same id redelivers");
    assert_eq!(next_event(&mut st).await.event_id, e2, "same id redelivers");
}

// ── (c) unusable cursor -> exactly one Resync, then events ───────────────

#[tokio::test]
async fn unusable_cursor_resyncs_once_then_events_flow() {
    use brain_store::EventClass as StoreClass;
    let home = tempfile::tempdir().unwrap();
    let state = open_state(home.path(), 16);
    create(&state, A).await;
    let e1 = publish(&state, A, 121, StoreClass::Chat, "before").await;

    let (mut client, _) = serve(state.clone()).await;
    let (mut st, _registered) =
        register_stream(&mut client, "sess-c", &[A], b"not-a-real-cursor".to_vec()).await;
    match next_frame(&mut st).await {
        server_frame::Frame::Resync(r) => {
            assert!(!r.reason.is_empty(), "resync says why");
            assert!(!r.cursor.is_empty(), "resync carries the replay point");
        }
        other => panic!("expected Resync after Registered, got {other:?}"),
    }
    assert_eq!(
        next_event(&mut st).await.event_id,
        e1,
        "replay follows resync"
    );
    // Live events after the resync arrive as plain events: no second
    // Resync ever shows up.
    let e2 = publish(&state, A, 122, StoreClass::Chat, "after").await;
    assert_eq!(next_event(&mut st).await.event_id, e2);
    assert_quiet(&mut st, 400).await;
}

// ── (d) overflow: queue policy (deterministic) ───────────────────────────

fn bus_ev(id: &str, class: BusClass) -> BusEvent {
    BusEvent {
        incarnation: None,
        delivery_id: None,
        settlement_target: None,
        generation: None,
        sender_agent_id: None,
        wake_eligible: false,
        event_id: id.to_string(),
        class,
        tag: A.to_string(),
        preview: EventPreview::new("body"),
        follow_ref: format!("{A}:events:{id}"),
        at: "2026-11-27T00:00:00Z".into(),
    }
}

fn queued_event_ids(q: &mut OutboundQueue) -> Vec<String> {
    let mut ids = Vec::new();
    while let Some(item) = q.pop_front() {
        if let QueuedFrame::Event(ev) = item {
            ids.push(ev.event_id);
        }
    }
    ids
}

#[test]
fn queue_never_drops_blockers_and_backpressures_at_capacity() {
    let mut q = OutboundQueue::new(2);
    assert_eq!(
        q.push_event(bus_ev("b1", BusClass::Blocker)),
        PushOutcome::Queued
    );
    assert_eq!(
        q.push_event(bus_ev("b2", BusClass::Blocker)),
        PushOutcome::Queued
    );
    // Full of never-droppable events: a third blocker (and a
    // delegation / owner question) blocks the pump — it is handed
    // back, never silently dropped.
    assert_eq!(
        q.push_event(bus_ev("b3", BusClass::Blocker)),
        PushOutcome::WouldBlock(bus_ev("b3", BusClass::Blocker))
    );
    assert!(matches!(
        q.push_event(bus_ev("d1", BusClass::Delegation)),
        PushOutcome::WouldBlock(_)
    ));
    assert!(matches!(
        q.push_event(bus_ev("o1", BusClass::OwnerQuestion)),
        PushOutcome::WouldBlock(_)
    ));
    // Drain one, the held blocker queues; order is preserved.
    assert!(matches!(q.pop_front(), Some(QueuedFrame::Event(e)) if e.event_id == "b1"));
    assert_eq!(
        q.push_event(bus_ev("b3", BusClass::Blocker)),
        PushOutcome::Queued
    );
    assert_eq!(queued_event_ids(&mut q), ["b2", "b3"]);
}

#[test]
fn queue_coalesces_chats_oldest_first_with_a_digest_gap_note() {
    let mut q = OutboundQueue::new(2);
    // Five chats into a two-deep queue with no draining: the three
    // oldest are coalesce-dropped and a Digest in the queue reports
    // the gap by id and complete count.
    for id in ["c1", "c2", "c3", "c4", "c5"] {
        q.push_event(bus_ev(id, BusClass::Chat));
    }
    let mut events = Vec::new();
    let mut digest = None;
    while let Some(item) = q.pop_front() {
        match item {
            QueuedFrame::Event(ev) => events.push(ev.event_id),
            QueuedFrame::Frame(frame) => match frame.frame {
                Some(server_frame::Frame::Digest(d)) => digest = Some(d),
                other => panic!("unexpected control frame {other:?}"),
            },
        }
    }
    assert_eq!(events, ["c4", "c5"], "only the newest chats survive");
    let digest = digest.expect("a Digest reports the coalescing gap");
    let parsed = braind::grpc::digest_from_frame(&digest).unwrap();
    assert_eq!(parsed.counts(), [(BusClass::Chat, 3)], "complete gap count");
    assert_eq!(
        parsed.oldest_unacked_event_ids(),
        ["c1", "c2", "c3"],
        "dropped ids named oldest-first"
    );

    // A blocker arriving at a chat-full queue evicts the OLDEST
    // chat (with the same Digest note) instead of blocking behind
    // droppable traffic.
    let mut q = OutboundQueue::new(2);
    q.push_event(bus_ev("c1", BusClass::Chat));
    q.push_event(bus_ev("c2", BusClass::PresenceDelta));
    assert_eq!(
        q.push_event(bus_ev("b1", BusClass::Blocker)),
        PushOutcome::Queued
    );
    assert_eq!(queued_event_ids(&mut q), ["c2", "b1"]);
}

// ── (d) overflow over the wire: blockers all arrive ──────────────────────

#[tokio::test]
async fn overflow_blockers_all_arrive_after_drain() {
    use brain_store::EventClass as StoreClass;
    let home = tempfile::tempdir().unwrap();
    let state = open_state(home.path(), 2);
    create(&state, A).await;
    let mut want = Vec::new();
    for i in 0..5u128 {
        want.push(
            publish(
                &state,
                A,
                300 + i,
                StoreClass::Blocker,
                &format!("blocked {i}"),
            )
            .await,
        );
    }
    let (mut client, _) = serve(state.clone()).await;
    let (mut st, _) = register_stream(&mut client, "sess-d", &[A], vec![]).await;
    // Let the pump fill its two-deep queue and backpressure before
    // the client drains anything.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let mut got = Vec::new();
    for _ in 0..5 {
        got.push(next_event(&mut st).await.event_id);
    }
    assert_eq!(got, want, "no blocker dropped; source order preserved");
}

// ── (e) ack refusals: gap / never-sent / other-session ───────────────────

#[tokio::test]
async fn refused_acks_leave_the_cursor_untouched_across_restart() {
    use brain_store::EventClass as StoreClass;
    let home = tempfile::tempdir().unwrap();
    let state = open_state(home.path(), 16);
    create(&state, A).await;
    create(&state, B).await;
    let a1 = publish(&state, A, 401, StoreClass::Chat, "a1").await;
    let a2 = publish(&state, A, 402, StoreClass::Chat, "a2").await;
    let _b1 = publish(&state, B, 403, StoreClass::Chat, "b1 other session").await;

    let (mut client, _) = serve(state.clone()).await;
    let (mut other, _) = register_stream(&mut client, "sess-other", &[B], vec![]).await;
    let other_event = next_event(&mut other).await.event_id;
    drop(other);

    let (mut st, _) = register_stream(&mut client, "sess-e", &[A], vec![]).await;
    assert_eq!(next_event(&mut st).await.event_id, a1);
    assert_eq!(next_event(&mut st).await.event_id, a2);

    async fn expect_ack_refused(st: &mut Stream) {
        match next_frame(st).await {
            server_frame::Frame::Error(e) => {
                assert_eq!(e.code, WireFrameErrorCode::AckRefused as i32, "{e:?}");
                assert!(!e.message.is_empty());
            }
            other => panic!("expected ack-refused Error frame, got {other:?}"),
        }
    }
    // Gap: a2 before a1. Never-sent id. Another session's event.
    send(&st, ack(&[&a2])).await;
    expect_ack_refused(&mut st).await;
    send(&st, ack(&[&eid(999_999)])).await;
    expect_ack_refused(&mut st).await;
    send(&st, ack(&[&other_event])).await;
    expect_ack_refused(&mut st).await;
    // The stream stays open and the durable cursor never moved.
    let durable = state.registry.restore("sess-e").unwrap().expect("row");
    assert_eq!(
        durable.state.expect("state row").cursor_blob,
        None,
        "refused acks persist no cursor"
    );
    drop(st);
    drop(client);

    // Daemon restart over the same home: the registry still holds
    // no checkpoint, so both events redeliver; only a lawful ack
    // advances from here.
    let state2 = open_state(home.path(), 16);
    let (mut client2, _) = serve(state2.clone()).await;
    let (mut st, _) = register_stream(&mut client2, "sess-e", &[A], vec![]).await;
    assert_eq!(next_event(&mut st).await.event_id, a1);
    assert_eq!(next_event(&mut st).await.event_id, a2);
    send(&st, ack(&[&a1, &a2])).await;
    for _ in 0..100 {
        if state2.session("sess-e").cursor_blob.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(state2.session("sess-e").cursor_blob.is_some());
    drop(st);
    let (mut st, _) = register_stream(&mut client2, "sess-e", &[A], vec![]).await;
    assert_quiet(&mut st, 400).await;
}

// ── (f) ended agent re-registers via Register ────────────────────────────

#[tokio::test]
async fn ended_agent_reregisters_with_scope_cleared_and_cursor_subs_merged() {
    use brain_store::EventClass as StoreClass;
    let home = tempfile::tempdir().unwrap();
    let state = open_state(home.path(), 16);
    create(&state, A).await;
    create(&state, B).await;
    let a1 = publish(&state, A, 501, StoreClass::Chat, "acked before end").await;

    let (mut client, _) = serve(state.clone()).await;
    let (mut st, registered) = register_stream(&mut client, "sess-f", &[A], vec![]).await;
    let agent_id = registered.agent_id.clone();
    assert_eq!(next_event(&mut st).await.event_id, a1);
    send(&st, ack(&[&a1])).await;
    for _ in 0..100 {
        if state.session("sess-f").cursor_blob.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let cursor = state.session("sess-f").cursor_blob.expect("acked cursor");
    // Give the session an attach scope, then END the agent.
    state
        .update_session("sess-f", |s| {
            s.attachments.push(Attachment {
                spec: NameSpec::parse(A).unwrap(),
                window: None,
            });
            s.write_target = Some(BrainName::parse(A).unwrap());
        })
        .unwrap();
    state.registry.end(&agent_id, chrono::Utc::now()).unwrap();
    drop(st);
    assert_eq!(
        state.restore_status("sess-f").unwrap(),
        braind::state::RestoreStatus::Expired,
        "ended agent reports expired until it re-registers"
    );

    // Register resumes the SAME agent id (ended cleared), reports
    // expired_rebuild, clears the attach scope, and merges subs
    // (stored [A] plus the frame's [B]) with the cursor intact.
    let (mut st, registered) = register_stream(&mut client, "sess-f", &[B], vec![]).await;
    assert_eq!(registered.agent_id, agent_id);
    assert_eq!(
        registered.restore_status,
        WireRestoreStatus::ExpiredRebuild as i32
    );
    assert_eq!(registered.cursor, cursor, "cursor survives the rebuild");
    let durable = state.registry.restore("sess-f").unwrap().expect("row");
    assert_eq!(
        durable.agent.expect("agent row").ended_at,
        None,
        "re-registration clears ended_at"
    );
    let session = state.session("sess-f");
    assert!(session.attachments.is_empty(), "attach scope cleared");
    assert_eq!(session.write_target, None, "write target cleared");
    assert_eq!(session.subscriptions, [A, B], "subscriptions merged");
    assert_eq!(session.cursor_blob.as_deref(), Some(cursor.as_slice()));
    // The acked event does not redeliver; merged subs keep A live.
    let a2 = publish(&state, A, 502, StoreClass::Chat, "after rebuild").await;
    assert_eq!(next_event(&mut st).await.event_id, a2);
}

// ── Subscribe/Unsubscribe + Read + Heartbeat ─────────────────────────────

#[tokio::test]
async fn subscribe_read_heartbeat_and_unsubscribe() {
    use brain_store::EventClass as StoreClass;
    let home = tempfile::tempdir().unwrap();
    let state = open_state(home.path(), 16);
    create(&state, A).await;
    create(&state, B).await;

    let (mut client, _) = serve(state.clone()).await;
    let (mut st, _) = register_stream(&mut client, "sess-g", &[A], vec![]).await;
    let b1 = publish(&state, B, 601, StoreClass::Blocker, "b blocker").await;
    assert_quiet(&mut st, 350).await; // not subscribed to B yet

    send(
        &st,
        ClientFrame {
            frame: Some(client_frame::Frame::Subscribe(SubscribeFrame {
                prefixes: vec![B.into()],
            })),
        },
    )
    .await;
    assert_eq!(
        next_event(&mut st).await.event_id,
        b1,
        "subscribe goes live"
    );
    assert_eq!(
        state.session("sess-g").subscriptions,
        [A, B],
        "subscriptions commit durably before delivery continues"
    );

    // Read marks state without advancing the replay cursor;
    // Heartbeat touches the registry; neither produces a frame.
    send(
        &st,
        ClientFrame {
            frame: Some(client_frame::Frame::Read(ReadFrame {
                event_ids: vec![b1.clone()],
            })),
        },
    )
    .await;
    send(
        &st,
        ClientFrame {
            frame: Some(client_frame::Frame::Heartbeat(HeartbeatFrame {})),
        },
    )
    .await;
    assert_quiet(&mut st, 350).await;
    drop(st);

    // Read did not ack: b1 redelivers on the next Register.
    let (mut st, _) = register_stream(&mut client, "sess-g", &[], vec![]).await;
    assert_eq!(next_event(&mut st).await.event_id, b1);
    send(
        &st,
        ClientFrame {
            frame: Some(client_frame::Frame::Unsubscribe(UnsubscribeFrame {
                prefixes: vec![B.into()],
            })),
        },
    )
    .await;
    // Poll the durable row until the unsubscribe lands, then a new
    // B event must not be delivered.
    for _ in 0..100 {
        if state.session("sess-g").subscriptions == [A] {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(state.session("sess-g").subscriptions, [A]);
    let _b2 = publish(&state, B, 602, StoreClass::Chat, "after unsub").await;
    assert_quiet(&mut st, 450).await;
}

// ── config + state seams ─────────────────────────────────────────────────

#[test]
fn session_buffer_events_config_staging() {
    let home = tempfile::tempdir().unwrap();
    // Old config without the key loads with a usable default.
    std::fs::write(home.path().join("config.toml"), "[grpc]\nport = 50051\n").unwrap();
    let c = Config::load(home.path()).unwrap();
    assert!(c.grpc.session_buffer_events >= 1);
    assert!(c.grpc.validate().is_ok());
    // Explicit key parses; zero refuses; an unknown key refuses.
    std::fs::write(
        home.path().join("config.toml"),
        "[grpc]\nsession_buffer_events = 2\n",
    )
    .unwrap();
    assert_eq!(
        Config::load(home.path())
            .unwrap()
            .grpc
            .session_buffer_events,
        2
    );
    std::fs::write(
        home.path().join("config.toml"),
        "[grpc]\nsession_buffer_events = 0\n",
    )
    .unwrap();
    let err = Config::load(home.path())
        .unwrap()
        .grpc
        .validate()
        .unwrap_err();
    assert!(err.contains("session_buffer_events"), "{err}");
    std::fs::write(
        home.path().join("config.toml"),
        "[grpc]\nsession_buffer_event = 2\n",
    )
    .unwrap();
    assert!(Config::load(home.path()).is_err(), "unknown keys refuse");
}

#[tokio::test]
async fn set_subscriptions_preserves_scope_and_cursor() {
    let home = tempfile::tempdir().unwrap();
    let state = open_state(home.path(), 16);
    state
        .update_session("sess-h", |s| {
            s.attachments.push(Attachment {
                spec: NameSpec::parse(A).unwrap(),
                window: Some(Some(7)),
            });
            s.write_target = Some(BrainName::parse(A).unwrap());
            // A decodable cursor blob (brain-store owns the format).
            s.cursor_blob = Some(brain_store::Cursor::new().encode());
            s.subscriptions = vec![A.into()];
        })
        .unwrap();
    let proposed = state
        .set_subscriptions("sess-h", vec![A.into(), B.into()])
        .unwrap();
    assert_eq!(proposed.subscriptions, [A, B]);
    assert_eq!(proposed.attachments.len(), 1, "attachments preserved");
    assert_eq!(
        proposed.write_target,
        Some(BrainName::parse(A).unwrap()),
        "write target preserved"
    );
    assert!(proposed.cursor_blob.is_some(), "cursor preserved");
    // And the durable row (not just the returned clone) carries it.
    let durable = state.registry.restore("sess-h").unwrap().expect("row");
    let durable = durable.state.expect("state row");
    assert_eq!(durable.subscriptions, [A, B]);
    assert_eq!(durable.attachments.len(), 1);
    assert_eq!(durable.write_target, Some(BrainName::parse(A).unwrap()));
    assert!(durable.cursor_blob.is_some());
}

// ── plan/braind-next item 65 (transport review 472f) ─────────────────────

/// F5: an attach commits a REPLACEMENT subscription set durably; the
/// open pump must follow that committed set — not union it with the
/// set it already holds — including the empty replacement.
#[tokio::test]
async fn pump_follows_the_committed_subscription_replacement_including_empty() {
    use brain_store::EventClass as StoreClass;
    let home = tempfile::tempdir().unwrap();
    let state = open_state(home.path(), 16);
    create(&state, A).await;
    create(&state, B).await;
    let (mut client, _) = serve(state.clone()).await;
    let (mut st, _) = register_stream(&mut client, "sess-f5", &[A], vec![]).await;
    let a1 = publish(&state, A, 7001, StoreClass::Blocker, "a1 under the old set").await;
    assert_eq!(next_event(&mut st).await.event_id, a1);

    // What `attach {agent:{subscriptions:[B]}}` commits.
    state.set_subscriptions("sess-f5", vec![B.into()]).unwrap();
    // Let the pump's live-tail observe the committed set.
    tokio::time::sleep(Duration::from_millis(400)).await;
    let _a2 = publish(&state, A, 7002, StoreClass::Blocker, "a2 after replacement").await;
    let b1 = publish(&state, B, 7003, StoreClass::Blocker, "b1 after replacement").await;
    assert_eq!(
        next_event(&mut st).await.event_id,
        b1,
        "the replacement set governs delivery: B live, A dropped"
    );
    assert_quiet(&mut st, 400).await;
    let durable = state.registry.restore("sess-f5").unwrap().expect("row");
    assert_eq!(
        durable.state.expect("state row").subscriptions,
        [B],
        "the pump never persists a union over the committed replacement"
    );

    // The empty replacement: nothing is delivered any more.
    state.set_subscriptions("sess-f5", vec![]).unwrap();
    tokio::time::sleep(Duration::from_millis(400)).await;
    let _b2 = publish(&state, B, 7004, StoreClass::Blocker, "b2 after clear").await;
    assert_quiet(&mut st, 500).await;
    let durable = state.registry.restore("sess-f5").unwrap().expect("row");
    assert!(durable.state.expect("state row").subscriptions.is_empty());
}

/// F9: the idle live-tail poll must not write a registry heartbeat
/// per poll — liveness refreshes on real requests or a paced
/// heartbeat — and the idle stream must still deliver new events.
#[tokio::test]
async fn idle_stream_does_not_write_registry_rows_at_the_poll_rate() {
    use brain_store::EventClass as StoreClass;
    let home = tempfile::tempdir().unwrap();
    let state = open_state(home.path(), 16);
    create(&state, A).await;
    let (mut client, _) = serve(state.clone()).await;
    let (mut st, registered) = register_stream(&mut client, "sess-f9", &[A], vec![]).await;
    let rows = |state: &AppState| {
        state
            .registry
            .presence_events(&registered.agent_id)
            .unwrap()
            .len()
    };
    let before = rows(&state);
    // ~30 poll intervals of idleness.
    assert_quiet(&mut st, 1500).await;
    let after = rows(&state);
    assert!(
        after - before <= 2,
        "an idle stream wrote {} registry rows in ~30 polls (before {before}, after {after})",
        after - before
    );
    // Still live: an event published during idleness is delivered.
    let late = publish(&state, A, 9001, StoreClass::Blocker, "late arrival").await;
    assert_eq!(next_event(&mut st).await.event_id, late);
}

// ── item 63 (de0a F2 / 472f F3): archive resync is recoverable ───────────

/// Archive every live event of `brain` except the newest `keep`;
/// returns the new window floor.
async fn archive_all_but(state: &AppState, brain: &str, keep: u64) -> i64 {
    let b = state
        .brain(&BrainName::parse(brain).unwrap())
        .await
        .unwrap();
    let mut caps = state.config.bus.caps();
    caps.live_max_events = keep;
    b.partition
        .bus()
        .archive_sweep(chrono::Utc::now(), &caps)
        .unwrap();
    b.partition.bus().window_floor_seq().unwrap()
}

/// The session's durable checkpoint position in `brain`, polled
/// until it reaches `want` (an ack lands asynchronously).
async fn settled_position(state: &AppState, session: &str, brain: &str, want: i64) -> i64 {
    let b = state
        .brain(&BrainName::parse(brain).unwrap())
        .await
        .unwrap();
    let canonical = b.partition.bus().canonical_source().unwrap();
    let mut pos = 0;
    for _ in 0..100 {
        if let Some(blob) = state.session(session).cursor_blob {
            pos = brain_store::Cursor::decode(&blob)
                .unwrap()
                .position(&canonical);
        }
        if pos >= want {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    pos
}

/// One Resync frame, then plain events: the notice names the
/// archived count and followable ids, and the recovery cursor is
/// one the stream then actually honors (no further Resync).
async fn expect_one_resync_then_events(
    st: &mut Stream,
    archived: usize,
    followable: &str,
    live: &[&str],
) {
    match next_frame(st).await {
        server_frame::Frame::Resync(r) => {
            assert!(
                r.reason.contains(&format!("{archived} archived event")),
                "notice reports the archived count: {}",
                r.reason
            );
            assert!(
                r.reason.contains(followable),
                "notice names followable ids: {}",
                r.reason
            );
            assert!(!r.cursor.is_empty(), "notice carries a recovery cursor");
        }
        other => panic!("expected the Resync, got {other:?}"),
    }
    for want in live {
        assert_eq!(
            &next_event(st).await.event_id,
            want,
            "live event after resync"
        );
    }
}

/// The stream only points at a gap: acking past it refuses until an
/// inbox pull has named the archived events, and then crosses them.
async fn ack_once_a_pull_has_named(
    state: &AppState,
    st: &mut Stream,
    session: &str,
    ids: &[&str],
    named: &str,
) {
    send(st, ack(ids)).await;
    match next_frame(st).await {
        server_frame::Frame::Error(e) => {
            assert_eq!(e.code, WireFrameErrorCode::AckRefused as i32, "{e:?}");
        }
        other => panic!("expected ack-refused Error frame, got {other:?}"),
    }
    let notice = state
        .inbox_page(session, 50)
        .await
        .expect_err("the pull carries the notice")
        .to_string();
    assert!(notice.contains(named), "names the archived ids: {notice}");
    send(st, ack(ids)).await;
}

#[tokio::test]
async fn fresh_subscriber_resyncs_once_over_archive_then_live_event_and_ack() {
    use brain_store::EventClass as StoreClass;
    let home = tempfile::tempdir().unwrap();
    let state = open_state(home.path(), 16);
    create(&state, A).await;
    let mut ids = Vec::new();
    for n in 0..6u128 {
        ids.push(publish(&state, A, 300 + n, StoreClass::Chat, "history").await);
    }
    assert_eq!(
        archive_all_but(&state, A, 2).await,
        4,
        "seqs 1..=4 archived"
    );

    let (mut client, _) = serve(state.clone()).await;
    let (mut st, _) = register_stream(&mut client, "sess-fresh", &[A], vec![]).await;
    expect_one_resync_then_events(&mut st, 4, &ids[0], &[&ids[4], &ids[5]]).await;
    // The next LIVE event arrives as a plain event.
    let live = publish(&state, A, 307, StoreClass::Chat, "live").await;
    assert_eq!(next_event(&mut st).await.event_id, live);
    // And the whole delivered run acks across the archived prefix.
    let run = [ids[4].as_str(), &ids[5], &live];
    ack_once_a_pull_has_named(&state, &mut st, "sess-fresh", &run, &ids[0]).await;
    assert_eq!(settled_position(&state, "sess-fresh", A, 7).await, 7);
    assert_quiet(&mut st, 300).await;
}

#[tokio::test]
async fn returning_subscriber_resyncs_once_over_archive_then_live_event_and_ack() {
    use brain_store::EventClass as StoreClass;
    let home = tempfile::tempdir().unwrap();
    let state = open_state(home.path(), 16);
    create(&state, A).await;
    let (mut client, _) = serve(state.clone()).await;
    let first: Vec<String> = {
        let mut v = Vec::new();
        for n in 0..3u128 {
            v.push(publish(&state, A, 400 + n, StoreClass::Chat, "early").await);
        }
        v
    };
    let (mut st, _) = register_stream(&mut client, "sess-back", &[A], vec![]).await;
    for want in &first {
        assert_eq!(&next_event(&mut st).await.event_id, want);
    }
    send(&st, ack(&[&first[0], &first[1]])).await;
    assert_eq!(settled_position(&state, "sess-back", A, 2).await, 2);
    drop(st);

    // The unacked third event and four more are archived out from
    // under the offline subscriber; only the newest two stay live.
    let mut later = Vec::new();
    for n in 0..4u128 {
        later.push(publish(&state, A, 410 + n, StoreClass::Chat, "later").await);
    }
    assert_eq!(archive_all_but(&state, A, 2).await, 5);

    let (mut st, _) = register_stream(&mut client, "sess-back", &[A], vec![]).await;
    // Archived and owed: seqs 3,4,5 (first[2], later[0], later[1]).
    expect_one_resync_then_events(&mut st, 3, &first[2], &[&later[2], &later[3]]).await;
    let live = publish(&state, A, 420, StoreClass::Chat, "live").await;
    assert_eq!(next_event(&mut st).await.event_id, live);
    let run = [later[2].as_str(), &later[3], &live];
    ack_once_a_pull_has_named(&state, &mut st, "sess-back", &run, &first[2]).await;
    assert_eq!(settled_position(&state, "sess-back", A, 8).await, 8);
    assert_quiet(&mut st, 300).await;
}

/// The recovery cursor positions ONLY the archived source at its
/// oldest live position; a source with nothing archived keeps the
/// session's own position (no ack is ever fabricated for it), and
/// its unacked events still deliver.
#[tokio::test]
async fn resync_cursor_never_advances_an_unaffected_source() {
    use brain_store::EventClass as StoreClass;
    let home = tempfile::tempdir().unwrap();
    let state = open_state(home.path(), 16);
    create(&state, A).await;
    create(&state, B).await;
    for n in 0..4u128 {
        publish(&state, A, 500 + n, StoreClass::Chat, "a history").await;
    }
    let b1 = publish(&state, B, 600, StoreClass::Chat, "b one").await;
    let b2 = publish(&state, B, 601, StoreClass::Chat, "b two").await;
    assert_eq!(archive_all_but(&state, A, 1).await, 3);

    let (mut client, _) = serve(state.clone()).await;
    let (mut st, _) = register_stream(&mut client, "sess-two", &[A, B], vec![]).await;
    let resync = match next_frame(&mut st).await {
        server_frame::Frame::Resync(r) => r,
        other => panic!("expected the Resync, got {other:?}"),
    };
    let recovery = brain_store::Cursor::decode(&resync.cursor).unwrap();
    let canon = |name: &str| {
        let b = BrainName::parse(name).unwrap();
        b.canonical(&brain_core::HostOrigin::new("tester", "testhost").unwrap())
            .unwrap()
    };
    assert_eq!(
        recovery.position(&canon(A)),
        3,
        "A at its oldest live position"
    );
    assert_eq!(
        recovery.position(&canon(B)),
        0,
        "B untouched: no fabricated ack"
    );
    // B's unacked events still deliver, and so does A's live one.
    let mut got = HashSet::new();
    for _ in 0..3 {
        got.insert(next_event(&mut st).await.event_id);
    }
    assert!(got.contains(&b1) && got.contains(&b2), "{got:?}");
    assert_quiet(&mut st, 300).await;
}

/// item 69 F1 over the gRPC stream: a late publish (old source
/// `created_at`, HIGH seq) is archived by the age sweep while LOWER
/// seqs stay live. The Resync's recovery cursor never passes those
/// live rows: the stream delivers them after the one notice, and a
/// later live event still acks across the archived slot.
#[tokio::test]
async fn resync_over_an_aged_archived_event_still_delivers_lower_live_rows() {
    use brain_store::EventClass as StoreClass;
    let home = tempfile::tempdir().unwrap();
    let state = open_state(home.path(), 16);
    create(&state, A).await;
    let low1 = publish(&state, A, 700, StoreClass::Chat, "live one").await;
    let low2 = publish(&state, A, 701, StoreClass::Chat, "live two").await;
    // Admitted 89 days ago (the historical append form admits at
    // the source time): inside the window at append, so it lands
    // live, and aged out by the sweep two days on.
    let aged = {
        let b = state.brain(&BrainName::parse(A).unwrap()).await.unwrap();
        let mut ev = brain_store::NewEvent::new(eid(702), StoreClass::Chat, "late publish");
        ev.created_at = Some((chrono::Utc::now() - chrono::Duration::days(89)).to_rfc3339());
        let id = b.partition.bus().append(&ev).unwrap().event_id;
        b.partition
            .bus()
            .archive_sweep(
                chrono::Utc::now() + chrono::Duration::days(2),
                &state.config.bus.caps(),
            )
            .unwrap();
        assert_eq!(b.partition.bus().window_floor_seq().unwrap(), 3);
        id
    };

    let (mut client, _) = serve(state.clone()).await;
    let (mut st, _) = register_stream(&mut client, "sess-hole", &[A], vec![]).await;
    expect_one_resync_then_events(&mut st, 1, &aged, &[&low1, &low2]).await;
    let live = publish(&state, A, 703, StoreClass::Chat, "live three").await;
    assert_eq!(next_event(&mut st).await.event_id, live);
    // The archived slot sits between low2 (seq 2) and live (seq 4):
    // once a pull has named it, the ack crosses it.
    let run = [low1.as_str(), &low2, &live];
    ack_once_a_pull_has_named(&state, &mut st, "sess-hole", &run, &aged).await;
    assert_eq!(settled_position(&state, "sess-hole", A, 4).await, 4);
    assert_quiet(&mut st, 300).await;
}

// ── the live tail reads only what is new ─────────────────────────────────

/// Publish `count` blockers into `brain`, receive each on `st`.
async fn deliver(
    state: &AppState,
    st: &mut Stream,
    brain: &str,
    first: u128,
    count: u128,
) -> Vec<String> {
    let mut ids = Vec::new();
    for n in first..first + count {
        let id = publish(state, brain, n, brain_store::EventClass::Blocker, "work").await;
        assert_eq!(next_event(st).await.event_id, id);
        ids.push(id);
    }
    ids
}

async fn ack_ids(st: &Stream, ids: &[String]) {
    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
    send(st, ack(&ids)).await;
}

#[tokio::test]
async fn polls_after_delivery_and_ack_read_no_rows() {
    let home = tempfile::tempdir().unwrap();
    let state = open_state(home.path(), 16);
    create(&state, A).await;
    let (mut client, _) = serve(state.clone()).await;
    let (mut st, _) = register_stream(&mut client, "sess-scan", &[A], vec![]).await;
    let ids = deliver(&state, &mut st, A, 11_000, 5).await;
    ack_ids(&st, &ids).await;
    assert_eq!(settled_position(&state, "sess-scan", A, 5).await, 5);
    assert_quiet(&mut st, 400).await;

    let before = state.bus_sessions().stats();
    assert_quiet(&mut st, 600).await;
    let after = state.bus_sessions().stats();
    assert!(after.replays > before.replays, "the stream kept polling");
    assert_eq!(
        after.rows_read - before.rows_read,
        0,
        "delivered and acked events are not read again"
    );
}

#[tokio::test]
async fn idle_back_off_engages_after_a_delivery() {
    let home = tempfile::tempdir().unwrap();
    let state = open_state(home.path(), 16);
    create(&state, A).await;
    let (mut client, _) = serve(state.clone()).await;
    let (mut st, _) = register_stream(&mut client, "sess-idle", &[A], vec![]).await;
    deliver(&state, &mut st, A, 12_000, 1).await;
    assert_quiet(&mut st, 500).await;

    let before = state.bus_sessions().stats().replays;
    assert_quiet(&mut st, 2000).await;
    let polls = state.bus_sessions().stats().replays - before;
    // The 200 ms idle stride allows about ten polls in two seconds; the
    // 50 ms active stride would make about forty.
    assert!((1..=16).contains(&polls), "{polls} polls in 2 s of quiet");
}

#[tokio::test]
async fn acked_events_are_not_reported_as_owed_after_archival() {
    let home = tempfile::tempdir().unwrap();
    let state = open_state(home.path(), 16);
    create(&state, A).await;
    create(&state, B).await;
    let (mut client, _) = serve(state.clone()).await;
    let (mut st, _) = register_stream(&mut client, "sess-owed", &[A], vec![]).await;
    let ids = deliver(&state, &mut st, A, 13_000, 3).await;
    ack_ids(&st, &ids).await;
    assert_eq!(settled_position(&state, "sess-owed", A, 3).await, 3);
    assert_eq!(archive_all_but(&state, A, 1).await, 2);
    assert_quiet(&mut st, 600).await;

    // A changed subscription set replays from the checkpoint, not from
    // the position the stream registered at.
    send(
        &st,
        ClientFrame {
            frame: Some(client_frame::Frame::Subscribe(SubscribeFrame {
                prefixes: vec![B.to_string()],
            })),
        },
    )
    .await;
    assert_quiet(&mut st, 600).await;
}

/// Events appended and archived between two polls are surfaced once, and
/// the resync cursor stays one the stream honors while another source
/// holds delivered, unacked events.
#[tokio::test]
async fn archival_between_polls_resyncs_once_and_the_tail_continues() {
    use brain_store::EventClass as StoreClass;
    let home = tempfile::tempdir().unwrap();
    let state = open_state(home.path(), 16);
    create(&state, A).await;
    create(&state, B).await;
    let (mut client, _) = serve(state.clone()).await;
    let (mut st, _) = register_stream(&mut client, "sess-gap", &[A, B], vec![]).await;
    let acked = deliver(&state, &mut st, A, 14_000, 2).await;
    ack_ids(&st, &acked).await;
    assert_eq!(settled_position(&state, "sess-gap", A, 2).await, 2);
    let held = deliver(&state, &mut st, B, 14_100, 1).await;
    assert_quiet(&mut st, 300).await;

    // No await that yields between the appends and the sweep: the pump
    // (same single-threaded runtime) cannot poll in the middle.
    let a = state.brain(&BrainName::parse(A).unwrap()).await.unwrap();
    let mut later = Vec::new();
    for n in 14_010..14_014u128 {
        let ev = brain_store::NewEvent::new(eid(n), StoreClass::Chat, "burst");
        a.partition
            .bus()
            .append_with_caps(&ev, &state.config.bus.caps(), chrono::Utc::now())
            .unwrap();
        later.push(eid(n));
    }
    let mut caps = state.config.bus.caps();
    caps.live_max_events = 2;
    a.partition
        .bus()
        .archive_sweep(chrono::Utc::now(), &caps)
        .unwrap();

    expect_one_resync_then_events(&mut st, 2, &later[0], &[&later[2], &later[3]]).await;
    let b_live = publish(&state, B, 14_101, StoreClass::Blocker, "b after").await;
    assert_eq!(next_event(&mut st).await.event_id, b_live);
    ack_ids(&st, &held).await;
    // The tail acks across the archived gap once a pull has named it.
    let tail = [later[2].as_str(), &later[3]];
    ack_once_a_pull_has_named(&state, &mut st, "sess-gap", &tail, &later[0]).await;
    assert_eq!(settled_position(&state, "sess-gap", A, 6).await, 6);
    assert_quiet(&mut st, 400).await;
}

/// Group work held by another member stays readable: once that
/// member leaves and its assignment lease lapses, the open stream that
/// already polled past the append is offered it.
#[tokio::test]
async fn group_work_reassigned_after_it_was_read_still_arrives() {
    use brain_store::EventClass as StoreClass;
    let home = tempfile::tempdir().unwrap();
    let state = open_state(home.path(), 16);
    create(&state, A).await;
    let group = "group:workers=space/a";
    let (mut client, _) = serve(state.clone()).await;
    let (mut st, _) = register_stream(&mut client, "sess-group", &[group], vec![]).await;
    assert_quiet(&mut st, 200).await;

    // Another member (it sorts first, so it is the pick) takes the work
    // on a short lease before the next poll sees it.
    let brain = state.brain(&BrainName::parse(A).unwrap()).await.unwrap();
    let mut ev = brain_store::NewEvent::new(eid(15_000), StoreClass::Delegation, "one task");
    ev.agent_id = Some("writer-agent".into());
    brain
        .partition
        .bus()
        .append_with_caps(&ev, &state.config.bus.caps(), chrono::Utc::now())
        .unwrap();
    let task = brain
        .partition
        .bus()
        .sourced(&eid(15_000))
        .unwrap()
        .unwrap();
    {
        let now = chrono::Utc::now().timestamp();
        let spec = braind::bus::parse_group_specs(&[group.to_string()]).unwrap();
        let mut guard = state.groups.lock().unwrap();
        let reg = guard.as_mut().unwrap();
        reg.join("!holder", &spec[0], now + 600, &brain_store::Cursor::new())
            .unwrap();
        reg.claim_assignment("workers", &task, "!holder", now, now + 2)
            .unwrap()
            .expect("the holder takes the assignment");
    }
    assert_quiet(&mut st, 600).await;

    state
        .groups
        .lock()
        .unwrap()
        .as_mut()
        .unwrap()
        .disconnect("workers", "!holder");
    assert_eq!(next_event(&mut st).await.event_id, eid(15_000));
}

/// One event can be queued as several deliveries (a group copy and a
/// broadcast copy). Dropping both is one missed event in the gap note.
#[test]
fn gap_digest_counts_a_twice_dropped_event_once() {
    let mut q = OutboundQueue::new(2);
    let copy = |target: &str| {
        let mut ev = bus_ev(&eid(1), BusClass::Chat);
        ev.settlement_target = Some(target.to_string());
        ev
    };
    assert_eq!(q.push_event(copy("group:g")), PushOutcome::Queued);
    assert_eq!(q.push_event(copy("broadcast:a")), PushOutcome::Queued);
    for n in [3, 4] {
        assert_eq!(
            q.push_event(bus_ev(&eid(n), BusClass::Chat)),
            PushOutcome::Queued
        );
    }
    let digest = std::iter::from_fn(|| q.pop_front())
        .find_map(|item| match item {
            QueuedFrame::Frame(ServerFrame {
                frame: Some(server_frame::Frame::Digest(d)),
            }) => Some(d),
            _ => None,
        })
        .expect("a gap digest is queued");
    assert_eq!(digest.oldest_unacked_event_ids, [eid(1)]);
    assert_eq!(digest.counts.len(), 1, "{digest:?}");
    assert_eq!(digest.counts[0].count, 1, "{digest:?}");
    assert!(!digest.truncated);
}

// ── per-frame cost and retained delivery evidence ────────────────────────

#[tokio::test]
async fn replaying_a_backlog_writes_no_registry_row_per_frame() {
    use brain_store::EventClass as StoreClass;
    let home = tempfile::tempdir().unwrap();
    let state = open_state(home.path(), 16);
    create(&state, A).await;
    let mut ids = Vec::new();
    for n in 0..60u128 {
        ids.push(publish(&state, A, 16_000 + n, StoreClass::Blocker, "backlog").await);
    }
    let (mut client, _) = serve(state.clone()).await;
    let (mut st, registered) = register_stream(&mut client, "sess-cost", &[A], vec![]).await;
    let rows = || {
        state
            .registry
            .presence_events(&registered.agent_id)
            .unwrap()
            .len()
    };
    let before = rows();
    for want in &ids {
        assert_eq!(&next_event(&mut st).await.event_id, want);
    }
    assert_quiet(&mut st, 300).await;
    assert!(rows() - before <= 2, "{} rows written", rows() - before);
    // Every written frame is sent evidence: the whole backlog acks.
    ack_ids(&st, &ids).await;
    assert_eq!(settled_position(&state, "sess-cost", A, 60).await, 60);
}

#[tokio::test]
async fn marking_one_event_sent_copies_one_entry_and_scans_no_brain() {
    use brain_store::EventClass as StoreClass;
    let home = tempfile::tempdir().unwrap();
    let state = open_state(home.path(), 16);
    create(&state, A).await;
    state
        .update_session("sess-mark", |s| s.subscriptions = vec![A.into()])
        .unwrap();
    let mut ids = Vec::new();
    for n in 0..20u128 {
        ids.push(publish(&state, A, 17_000 + n, StoreClass::Blocker, "work").await);
    }
    assert_eq!(state.inbox_page("sess-mark", 50).await.unwrap().len(), 20);

    let before = state.bus_sessions().stats();
    EventSource::mark_sent(&*state, "sess-mark", &ids[7..8])
        .await
        .unwrap();
    let after = state.bus_sessions().stats();
    assert_eq!(after.brain_scans - before.brain_scans, 0);
    assert_eq!(after.entries_copied - before.entries_copied, 1);
}

#[tokio::test]
async fn acked_deliveries_are_released_and_stay_retryable() {
    let home = tempfile::tempdir().unwrap();
    let state = open_state(home.path(), 16);
    create(&state, A).await;
    let (mut client, _) = serve(state.clone()).await;
    let (mut st, _) = register_stream(&mut client, "sess-prune", &[A], vec![]).await;
    let mut all = Vec::new();
    for round in 0..3u128 {
        let ids = deliver(&state, &mut st, A, 18_000 + round * 10, 4).await;
        assert_eq!(state.bus_sessions().delivered_len("sess-prune"), Some(4));
        ack_ids(&st, &ids).await;
        let want = 4 * (round as i64 + 1);
        assert_eq!(settled_position(&state, "sess-prune", A, want).await, want);
        for _ in 0..100 {
            if state.bus_sessions().delivered_len("sess-prune") == Some(0) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(state.bus_sessions().delivered_len("sess-prune"), Some(0));
        all.extend(ids);
    }
    // A released delivery still answers a repeated ack and a read.
    EventSource::ack(&*state, "sess-prune", &all[..2])
        .await
        .unwrap();
    EventSource::mark_sent(&*state, "sess-prune", &all[..2])
        .await
        .unwrap();
    state.read_ack("sess-prune", &all[..2]).await.unwrap();
}

#[tokio::test]
async fn a_broadcast_ack_keeps_the_delivery_its_group_still_needs() {
    use brain_store::EventClass as StoreClass;
    let home = tempfile::tempdir().unwrap();
    let state = open_state(home.path(), 16);
    create(&state, A).await;
    let (mut client, _) = serve(state.clone()).await;
    let subs = [A, "group:workers=space/a"];
    let (mut st, _) = register_stream(&mut client, "sess-both", &subs, vec![]).await;
    let id = publish(&state, A, 19_000, StoreClass::Delegation, "both ways").await;
    let copies = [next_event(&mut st).await, next_event(&mut st).await];
    let group = copies
        .iter()
        .find(|c| c.settlement_target == "group:workers")
        .expect("group copy");
    let broadcast = copies
        .iter()
        .find(|c| c.settlement_target.starts_with("broadcast:"))
        .expect("broadcast copy");
    let targeted = |copy: &EventFrame| ClientFrame {
        frame: Some(client_frame::Frame::Ack(AckFrame {
            event_ids: vec![copy.event_id.clone()],
            settlement_target: copy.settlement_target.clone(),
            assignment_generation: copy.assignment_generation,
        })),
    };
    send(&st, targeted(broadcast)).await;
    assert_eq!(settled_position(&state, "sess-both", A, 1).await, 1);
    assert_eq!(state.bus_sessions().delivered_len("sess-both"), Some(1));
    send(&st, targeted(group)).await;
    assert_quiet(&mut st, 400).await;
    assert_eq!(state.bus_sessions().delivered_len("sess-both"), Some(0));
    let canonical = state
        .brain(&BrainName::parse(A).unwrap())
        .await
        .unwrap()
        .partition
        .bus()
        .canonical_source()
        .unwrap();
    let checkpoint = state
        .groups
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .checkpoint("workers")
        .unwrap();
    assert_eq!(checkpoint.position(&canonical), 1, "group settled {id}");
}

#[tokio::test]
async fn ending_the_agent_drops_its_delivery_state() {
    let home = tempfile::tempdir().unwrap();
    let state = open_state(home.path(), 16);
    create(&state, A).await;
    let (mut client, _) = serve(state.clone()).await;
    let (mut st, registered) = register_stream(&mut client, "sess-gone", &[A], vec![]).await;
    deliver(&state, &mut st, A, 20_000, 2).await;
    assert_eq!(state.bus_sessions().delivered_len("sess-gone"), Some(2));
    // The stream's pump exits before the end, so no poll races it.
    drop(st);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(state.end_agent(&registered.agent_id).await.unwrap());
    assert_eq!(state.bus_sessions().delivered_len("sess-gone"), None);
}

#[tokio::test]
async fn expiry_releases_delivered_events() {
    let home = tempfile::tempdir().unwrap();
    let state = open_state(home.path(), 16);
    create(&state, A).await;
    for session in ["sess-owes", "sess-clean"] {
        state
            .update_session(session, |s| s.subscriptions = vec![A.into()])
            .unwrap();
    }
    let id = publish(&state, A, 21_000, brain_store::EventClass::Blocker, "work").await;
    for session in ["sess-owes", "sess-clean"] {
        assert_eq!(state.inbox_page(session, 10).await.unwrap().len(), 1);
    }
    EventSource::ack(&*state, "sess-clean", std::slice::from_ref(&id))
        .await
        .unwrap();

    state.session_at("nobody", chrono::Utc::now() + chrono::Duration::hours(25));
    // Fully settled: nothing left to hold. Owing: the event bodies go,
    // and the sent evidence stays so the ack can still land.
    assert_eq!(state.bus_sessions().delivered_len("sess-clean"), None);
    assert_eq!(state.bus_sessions().delivered_len("sess-owes"), Some(0));
    EventSource::ack(&*state, "sess-owes", std::slice::from_ref(&id))
        .await
        .unwrap();
}
