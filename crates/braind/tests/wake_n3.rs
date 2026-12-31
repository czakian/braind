//! N3 (item 77): eager wake, daemon routing, codex adapter via fake harness,
//! fenced role gets no wake, no auto-ack.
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
use serde_json::{json, Value};

const A: &str = "space/a";
const SID: &str = "wake-sess";

fn test_config() -> Config {
    let mut config = Config::default();
    config.origin.user = Some("tester".into());
    config.origin.host = Some("testhost".into());
    config.bus.burst = 1_000_000;
    config.bus.rate_per_min = 1_000_000;
    config.bus.wake = WakeMode::On;
    config
}

const TOKEN: &str = "wake-n3-token";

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

fn fake_codex(dir: &std::path::Path) -> (String, std::path::PathBuf) {
    let log = dir.join("codex.log");
    let path = dir.join("fake-codex");
    let mut f = std::fs::File::create(&path).unwrap();
    writeln!(f, "#!/bin/sh").unwrap();
    writeln!(f, "echo \"$@\" >> {}", log.display()).unwrap();
    drop(f);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    (path.to_string_lossy().into_owned(), log)
}

fn labels(role: Option<&str>) -> ShimLabels {
    ShimLabels {
        harness: Some("codex".into()),
        model: Some("test".into()),
        harness_session: Some("thread-123".into()),
        cwd: Some("/repo".into()),
        persona: None,
        role: role.map(|s| s.to_string()),
        parent_agent_id: None,
        subscriptions: vec![A.to_string()],
    }
}

async fn call(client: &mut ShimClient, id: u64, tool: &str, args: Value) -> Value {
    let line = json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":tool,"arguments":args}}).to_string();
    let mut out = Vec::new();
    shim(client, (line + "\n").as_bytes(), &mut out)
        .await
        .unwrap();
    serde_json::from_str(String::from_utf8(out).unwrap().lines().next().unwrap()).unwrap()
}

async fn publish(state: &AppState, n: u128, body: &str) -> String {
    let b = state.brain(&BrainName::parse(A).unwrap()).await.unwrap();
    let mut ev = brain_store::NewEvent::new(
        ulid::Ulid::from(n).to_string(),
        brain_store::EventClass::Blocker,
        body.to_string(),
    );
    ev.agent_id = Some("writer".into());
    // blocker requires item linkage at store only via tools; direct append with class blocker is used in shim_stream tests
    b.partition
        .bus()
        .append_with_caps(&ev, &state.config.bus.caps(), chrono::Utc::now())
        .unwrap()
        .event_id
}

#[tokio::test]
async fn eager_codex_wake_no_auto_ack_and_outcome_recorded() {
    let home = tempfile::tempdir().unwrap();
    let fake_dir = tempfile::tempdir().unwrap();
    let (prog, log) = fake_codex(fake_dir.path());
    let (state, addr) = daemon(home.path()).await;
    state
        .create_brain(&BrainName::parse(A).unwrap(), "wake test")
        .await
        .unwrap();
    let mut client =
        ShimClient::with_session_id(format!("http://{addr}"), labels(None), SID.into())
            .with_token(Some(TOKEN.into()))
            .unwrap()
            .with_wake_mode(WakeMode::On)
            .with_codex_program(prog);
    // Eager: no tool call yet
    client.start_eager_wake().await.unwrap();
    let reply = call(&mut client, 1, "attach", json!({"brains":[A]})).await;
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    let eid = publish(&state, 9001, "wake blocker body").await;
    // fake harness receives rendered wake
    let mut logged = String::new();
    for _ in 0..200 {
        logged = std::fs::read_to_string(&log).unwrap_or_default();
        if logged.contains(&eid) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(logged.contains(&eid), "fake codex log: {logged}");
    assert!(
        logged.contains("--thread thread-123") && logged.contains("--resume"),
        "{logged}"
    );
    assert!(logged.contains("settlement_target=broadcast:"), "{logged}");
    // outcome flows over bidi stream, separate from ack
    let mut outcomes = Vec::new();
    for _ in 0..200 {
        outcomes = state.wake_outcomes_for(SID);
        if outcomes.iter().any(|o| o.event_id == eid) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        outcomes
            .iter()
            .any(|o| o.event_id == eid && o.outcome == braind::wake::WakeOutcomeKind::Accepted),
        "{outcomes:?}"
    );
    assert!(
        state.session(SID).cursor_blob.is_none(),
        "adapter must never auto-ack"
    );
}

#[tokio::test]
async fn failed_blocker_wake_is_retried_on_a_connected_stream() {
    let home = tempfile::tempdir().unwrap();
    let fake_dir = tempfile::tempdir().unwrap();
    let (prog, log) = fake_codex(fake_dir.path());
    // The first two calls fail; the script counts them in the log.
    let mut script = std::fs::OpenOptions::new()
        .append(true)
        .open(&prog)
        .unwrap();
    writeln!(script, "[ $(grep -c '^queue' {}) -gt 2 ]", log.display()).unwrap();
    drop(script);
    let (state, addr) = daemon(home.path()).await;
    state
        .create_brain(&BrainName::parse(A).unwrap(), "wake retry test")
        .await
        .unwrap();
    let mut client =
        ShimClient::with_session_id(format!("http://{addr}"), labels(None), SID.into())
            .with_token(Some(TOKEN.into()))
            .unwrap()
            .with_wake_mode(WakeMode::On)
            .with_codex_program(prog);
    client.start_eager_wake().await.unwrap();
    let reply = call(&mut client, 1, "attach", json!({"brains":[A]})).await;
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    let eid = publish(&state, 9002, "retried blocker body").await;
    let accepted = |state: &AppState| {
        state
            .wake_outcomes_for(SID)
            .iter()
            .any(|o| o.event_id == eid && o.outcome == braind::wake::WakeOutcomeKind::Accepted)
    };
    for _ in 0..400 {
        if accepted(&state) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(accepted(&state), "{:?}", state.wake_outcomes_for(SID));
    let failed = state
        .wake_outcomes_for(SID)
        .iter()
        .filter(|o| o.outcome == braind::wake::WakeOutcomeKind::Failed)
        .count();
    assert_eq!(failed, 2);
}

#[tokio::test]
async fn fenced_role_holder_gets_no_wake_but_gets_digest() {
    let home = tempfile::tempdir().unwrap();
    let fake_dir = tempfile::tempdir().unwrap();
    let (prog, log) = fake_codex(fake_dir.path());
    let (state, addr) = daemon(home.path()).await;
    state
        .create_brain(&BrainName::parse(A).unwrap(), "wake test")
        .await
        .unwrap();
    let mut client = ShimClient::with_session_id(
        format!("http://{addr}"),
        labels(Some("dev/reviewer")),
        SID.into(),
    )
    .with_token(Some(TOKEN.into()))
    .unwrap()
    .with_wake_mode(WakeMode::On)
    .with_codex_program(prog);
    client.start_eager_wake().await.unwrap();
    let reply = call(&mut client, 1, "attach", json!({"brains":[A]})).await;
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    // Force-reassign role to another agent: old holder is fenced (gen stale)
    let agent = state.session(SID).agent_id.clone().unwrap();
    assert!(!agent.is_empty());
    state
        .registry
        .claim_role(
            "dev/reviewer",
            "other-agent",
            "other-session",
            Some("codex"),
            chrono::Utc::now(),
            std::time::Duration::from_secs(3600),
            true,
        )
        .unwrap();
    assert!(state.role_fenced(SID), "old holder should be fenced");
    let eid = publish(&state, 9002, "fenced blocker").await;
    // event is buffered for digest/seam
    let mut seen = false;
    for _ in 0..200 {
        if client.buffered_events().iter().any(|e| e.event_id == eid) {
            seen = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(seen, "digest delivery still arrives");
    tokio::time::sleep(Duration::from_millis(300)).await;
    let logged = std::fs::read_to_string(&log).unwrap_or_default();
    assert!(
        !logged.contains(&eid),
        "fenced holder must get no wake: {logged}"
    );
}

#[tokio::test]
async fn self_published_event_is_delivered_but_never_wakes_self() {
    // F3 self-wake nit: the publisher's own event streams as a
    // digest, but the daemon must not mark it wake-eligible for the
    // publishing session (no fake-codex invocation, no outcome).
    let home = tempfile::tempdir().unwrap();
    let fake_dir = tempfile::tempdir().unwrap();
    let (prog, log) = fake_codex(fake_dir.path());
    let (state, addr) = daemon(home.path()).await;
    state
        .create_brain(&BrainName::parse(A).unwrap(), "self wake")
        .await
        .unwrap();
    let mut client =
        ShimClient::with_session_id(format!("http://{addr}"), labels(None), SID.into())
            .with_token(Some(TOKEN.into()))
            .unwrap()
            .with_wake_mode(WakeMode::On)
            .with_codex_program(prog);
    client.start_eager_wake().await.unwrap();
    let reply = call(&mut client, 1, "attach", json!({"brains":[A]})).await;
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    let out = call(
        &mut client,
        2,
        "bus",
        json!({"op":"publish","brain":A,"class":"chat","body":"my own note"}),
    )
    .await;
    assert_eq!(out["result"]["isError"], false, "{out}");
    let text = out["result"]["content"][0]["text"].as_str().unwrap_or("");
    let eid = text
        .split("events:")
        .nth(1)
        .and_then(|s| s.split(|c: char| !c.is_alphanumeric() && c != '-').next())
        .unwrap_or("")
        .to_string();
    assert!(!eid.is_empty(), "publish reply carries event id: {out}");
    // Delivered to self (buffered for digest)...
    let mut seen = false;
    for _ in 0..200 {
        if client.buffered_events().iter().any(|e| e.event_id == eid) {
            seen = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        seen,
        "self event still delivered: {:?}",
        client.buffered_events()
    );
    assert!(
        !client
            .buffered_events()
            .iter()
            .find(|e| e.event_id == eid)
            .unwrap()
            .wake_eligible,
        "self event must not be wake-eligible"
    );
    // ...but never wakes self.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let logged = std::fs::read_to_string(&log).unwrap_or_default();
    assert!(!logged.contains(&eid), "self must not wake self: {logged}");
    assert!(
        !state
            .wake_outcomes_for(SID)
            .iter()
            .any(|o| o.event_id == eid),
        "no wake outcome for self event"
    );
}
