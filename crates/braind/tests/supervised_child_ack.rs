//! Supervised child ack: BRAIND_SHIM_SESSION_ID propagation, joined
//! child targeted (generation) ack settles the group checkpoint,
//! and supervised exit clears wake_capable.
#![cfg(feature = "grpc")]

use std::io::Write as _;
use std::sync::Arc;
use std::time::Duration;

use brain_core::BrainName;
use brain_embed::hash_embed::HashEmbedder;
use brain_store::BraindHome;
use braind::config::{Config, WakeMode};
use braind::grpc::serve_with;
use braind::shim::{shim, ShimClient, ShimLabels};
use braind::state::AppState;
use braind::tools;
use serde_json::{json, Value};

fn test_config() -> Config {
    let mut config = Config::default();
    config.origin.user = Some("tester".into());
    config.origin.host = Some("testhost".into());
    config.bus.burst = 1_000_000;
    config.bus.rate_per_min = 1_000_000;
    config.bus.wake = WakeMode::On;
    config
}

const TOKEN: &str = "supervised-token";

/// One request carrying the daemon's bearer token.
fn authed<T>(message: T) -> braind::grpc::Request<T> {
    braind::grpc::attach_bearer(braind::grpc::Request::new(message), Some(TOKEN)).unwrap()
}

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

fn fake_script(dir: &std::path::Path, name: &str, body: &str) -> String {
    let path = dir.join(name);
    let mut f = std::fs::File::create(&path).unwrap();
    writeln!(f, "#!/bin/sh").unwrap();
    writeln!(f, "{body}").unwrap();
    drop(f);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    path.to_string_lossy().into_owned()
}

fn labels(harness: &str) -> ShimLabels {
    ShimLabels {
        harness: Some(harness.into()),
        model: Some("test".into()),
        harness_session: Some("hs-1".into()),
        cwd: Some("/repo".into()),
        persona: None,
        role: None,
        parent_agent_id: None,
        subscriptions: vec![],
    }
}

async fn call(client: &mut ShimClient, id: u64, tool: &str, args: Value) -> Value {
    let line =
        json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":tool,"arguments":args}})
            .to_string();
    let mut out = Vec::new();
    shim(client, (line + "\n").as_bytes(), &mut out)
        .await
        .unwrap();
    serde_json::from_str(String::from_utf8(out).unwrap().lines().next().unwrap()).unwrap()
}

async fn wait_for<F: FnMut() -> bool>(mut f: F, what: &str) {
    for _ in 0..200 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("timed out waiting for {what}");
}

#[tokio::test]
async fn supervised_child_targeted_ack_settles_group_checkpoint() {
    let home = tempfile::tempdir().unwrap();
    let fake_dir = tempfile::tempdir().unwrap();
    let env_log = fake_dir.path().join("env.log");
    let stdin_log = fake_dir.path().join("stdin.log");
    let prog = fake_script(
        fake_dir.path(),
        "fake-agy",
        &format!(
            "echo \"$BRAIND_SHIM_SESSION_ID\" > {}; while IFS= read -r line; do echo \"$line\" >> {}; echo '{{\"type\":\"result\"}}'; done",
            env_log.display(),
            stdin_log.display()
        ),
    );
    let (state, addr) = daemon(home.path()).await;
    state
        .create_brain(&BrainName::parse("room").unwrap(), "sup")
        .await
        .unwrap();
    let sid = "sup-child-1";
    let mut supervisor =
        ShimClient::with_session_id(format!("http://{addr}"), labels("agy"), sid.into())
            .with_token(Some(TOKEN.into()))
            .unwrap()
            .with_wake_mode(WakeMode::On)
            .with_supervised_program(prog);
    supervisor.start_eager_wake().await.unwrap();
    let reply = call(&mut supervisor, 1, "attach", json!({"brains":["room"]})).await;
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    let reply = call(
        &mut supervisor,
        2,
        "bus",
        json!({"op":"subscribe","subscriptions":["group:workers=room"]}),
    )
    .await;
    assert_eq!(reply["result"]["isError"], false, "{reply}");

    // BRAIND_SHIM_SESSION_ID propagated to the supervised child.
    let env_log2 = env_log.clone();
    wait_for(
        move || {
            !std::fs::read_to_string(&env_log2)
                .unwrap_or_default()
                .trim()
                .is_empty()
        },
        "supervised child env",
    )
    .await;
    let child_sid = std::fs::read_to_string(&env_log)
        .unwrap()
        .trim()
        .to_string();
    assert_eq!(child_sid, sid, "session id propagated to supervised child");

    // Publish group work; exactly the supervisor session is assigned.
    let out = tools::dispatch(
        &state,
        "sess-pub",
        "bus",
        json!({"op":"publish","brain":"room","class":"chat","body":"group work"}),
    )
    .await
    .unwrap();
    let eid = out["ref"]
        .as_str()
        .unwrap()
        .strip_prefix("room:events:")
        .unwrap()
        .to_string();
    // Wake reached the supervised child's stdin.
    let stdin_log2 = stdin_log.clone();
    let eid_w = eid.clone();
    wait_for(
        move || {
            std::fs::read_to_string(&stdin_log2)
                .unwrap_or_default()
                .contains(&eid_w)
        },
        "supervised child wake stdin",
    )
    .await;
    let page = tools::dispatch(&state, sid, "bus", json!({"op":"inbox"}))
        .await
        .unwrap();
    let item = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["event_id"] == eid)
        .expect("assignee inbox holds group event")
        .clone();
    assert_eq!(item["settlement_target"], "group:workers");
    let generation = item["generation"].as_u64().expect("generation");

    // The child's own MCP shim joins via the propagated env var.
    std::env::set_var("BRAIND_SHIM_SESSION_ID", &child_sid);
    let mut child =
        ShimClient::for_shim(home.path(), format!("http://{addr}"), labels("agy")).unwrap();
    std::env::remove_var("BRAIND_SHIM_SESSION_ID");
    assert_eq!(child.session_id(), sid);
    assert!(child.joined_supervised());

    // Wrong generation from the child settles nothing.
    let blob_before = state
        .registry
        .group_state("workers")
        .unwrap()
        .and_then(|r| r.checkpoint_blob);
    let bad = call(
        &mut child,
        10,
        "bus",
        json!({"op":"ack","event_ids":[eid],"target":"group:workers","generation":99}),
    )
    .await;
    assert_eq!(
        bad["result"]["isError"], true,
        "stale child ack refused: {bad}"
    );
    assert_eq!(
        state
            .registry
            .group_state("workers")
            .unwrap()
            .and_then(|r| r.checkpoint_blob),
        blob_before,
        "stale ack must not settle checkpoint"
    );

    // Correct targeted ack from the child settles the group checkpoint.
    let ack = call(
        &mut child,
        11,
        "bus",
        json!({"op":"ack","event_ids":[eid],"target":"group:workers","generation":generation}),
    )
    .await;
    assert_eq!(ack["result"]["isError"], false, "child targeted ack: {ack}");
    let st = state.clone();
    let blob_want = blob_before.clone();
    wait_for(
        move || {
            st.registry
                .group_state("workers")
                .unwrap()
                .map(|r| r.checkpoint_blob != blob_want)
                .unwrap_or(false)
        },
        "group checkpoint settled by supervised child ack",
    )
    .await;
    // Second child tool call: no wake worker, no stream error from
    // the mirrored AckFrame replay.
    let inbox = call(&mut child, 12, "bus", json!({"op":"inbox"})).await;
    assert_eq!(inbox["result"]["isError"], false, "{inbox}");
    assert!(
        !format!("{inbox}").contains("frame refused"),
        "mirrored AckFrame must not refuse: {inbox}"
    );
    // Joined child registration preserved supervisor wake capability.
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(
        state.session(sid).wake_capable,
        "joined child must not overwrite supervisor wake_capable"
    );
    // Joined child stream exit must not strip the supervisor's.
    drop(child);
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert!(
        state.session(sid).wake_capable,
        "joined child exit must not clear supervisor wake_capable"
    );
}

#[tokio::test]
async fn ack_frame_targeted_generation_settles_group_checkpoint() {
    use braind::grpc::pb::client_frame;
    use braind::grpc::{AckFrame, ClientFrame, RegisterFrame};
    use futures::StreamExt as _;
    let home = tempfile::tempdir().unwrap();
    let (state, addr) = daemon(home.path()).await;
    state
        .create_brain(&BrainName::parse("room").unwrap(), "sup")
        .await
        .unwrap();
    let sid = "raw-ack-1";
    tools::dispatch(
        &state,
        sid,
        "attach",
        json!({"brains":["room"],"agent":{"harness":"agy","subscriptions":[]}}),
    )
    .await
    .unwrap();
    tools::dispatch(
        &state,
        sid,
        "bus",
        json!({"op":"subscribe","subscriptions":["group:workers=room"]}),
    )
    .await
    .unwrap();
    let out = tools::dispatch(
        &state,
        "sess-pub",
        "bus",
        json!({"op":"publish","brain":"room","class":"chat","body":"raw ack work"}),
    )
    .await
    .unwrap();
    let eid = out["ref"]
        .as_str()
        .unwrap()
        .strip_prefix("room:events:")
        .unwrap()
        .to_string();
    let page = tools::dispatch(&state, sid, "bus", json!({"op":"inbox"}))
        .await
        .unwrap();
    let generation = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["event_id"] == eid)
        .expect("assigned")["generation"]
        .as_u64()
        .unwrap();
    let blob_before = state
        .registry
        .group_state("workers")
        .unwrap()
        .and_then(|r| r.checkpoint_blob);
    // Raw stream AckFrame only — no bus verb RPC on this path.
    let mut client = braind::grpc::connect(&format!("http://{addr}"))
        .await
        .unwrap();
    let (tx, rx) = tokio::sync::mpsc::channel::<ClientFrame>(32);
    tx.send(ClientFrame {
        frame: Some(client_frame::Frame::Register(RegisterFrame {
            session_id: sid.into(),
            harness: "agy".into(),
            model: "test".into(),
            harness_session: "hs-1".into(),
            cwd: "/repo".into(),
            persona: String::new(),
            parent_agent_id: String::new(),
            subscriptions: vec![],
            cursor: vec![],
            role: String::new(),
            force_role: false,
            wake_capable: false,
            wake_adapter: "seam".into(),
            joined_supervised: true,
        })),
    })
    .await
    .unwrap();
    let mut inbound = client
        .session(authed(tokio_stream::wrappers::ReceiverStream::new(rx)))
        .await
        .unwrap()
        .into_inner();
    let _registered = inbound.next().await;
    tx.send(ClientFrame {
        frame: Some(client_frame::Frame::Ack(AckFrame {
            event_ids: vec![eid.clone()],
            settlement_target: "group:workers".into(),
            assignment_generation: generation,
        })),
    })
    .await
    .unwrap();
    let st = state.clone();
    wait_for(
        move || {
            st.registry
                .group_state("workers")
                .unwrap()
                .map(|r| r.checkpoint_blob != blob_before)
                .unwrap_or(false)
        },
        "AckFrame targeted ack settles group checkpoint",
    )
    .await;
}

#[tokio::test]
async fn supervised_exit_clears_wake_capable() {
    let home = tempfile::tempdir().unwrap();
    let fake_dir = tempfile::tempdir().unwrap();
    let prog = fake_script(fake_dir.path(), "fake-exit", "exit 3");
    let (state, addr) = daemon(home.path()).await;
    state
        .create_brain(&BrainName::parse("room").unwrap(), "sup")
        .await
        .unwrap();
    let sid = "sup-exit-1";
    let mut supervisor =
        ShimClient::with_session_id(format!("http://{addr}"), labels("agy"), sid.into())
            .with_token(Some(TOKEN.into()))
            .unwrap()
            .with_wake_mode(WakeMode::On)
            .with_supervised_program(prog);
    supervisor.start_eager_wake().await.unwrap();
    let sup = &supervisor;
    wait_for(
        move || sup.supervised_exited().is_some(),
        "supervised exit observed",
    )
    .await;
    assert_eq!(supervisor.supervised_exited(), Some(3));
    let st = state.clone();
    wait_for(
        move || !st.session(sid).wake_capable,
        "wake_capable cleared after supervised exit",
    )
    .await;
}

#[tokio::test]
async fn joined_stream_refused_when_supervisor_session_not_live() {
    // F3 joined ownership edge: a joined Register for a session the
    // supervisor has not made live must refuse, not re-register over
    // (or strip) a supervisor row that does not exist yet.
    use braind::grpc::pb::client_frame;
    use braind::grpc::{ClientFrame, RegisterFrame};
    let home = tempfile::tempdir().unwrap();
    let (state, addr) = daemon(home.path()).await;
    let _ = &state;
    let mut client = braind::grpc::connect(&format!("http://{addr}"))
        .await
        .unwrap();
    let (tx, rx) = tokio::sync::mpsc::channel::<ClientFrame>(8);
    tx.send(ClientFrame {
        frame: Some(client_frame::Frame::Register(RegisterFrame {
            session_id: "joined-orphan".into(),
            harness: "agy".into(),
            model: "test".into(),
            harness_session: "hs-1".into(),
            cwd: "/repo".into(),
            persona: String::new(),
            parent_agent_id: String::new(),
            subscriptions: vec![],
            cursor: vec![],
            role: String::new(),
            force_role: false,
            wake_capable: true,
            wake_adapter: "stream-json".into(),
            joined_supervised: true,
        })),
    })
    .await
    .unwrap();
    let err = client
        .session(authed(tokio_stream::wrappers::ReceiverStream::new(rx)))
        .await
        .expect_err("joined stream without a live supervisor session must refuse");
    assert_eq!(err.code(), tonic::Code::FailedPrecondition, "{err}");
}
