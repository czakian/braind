//! N5 (item 79): acceptance drill with FAKE harnesses only.
//! Cells: stream-json supervised wake, seam fallback, competing-group
//! exactly-one settlement (store level, where groups live today),
//! kill+resume mid-backlog under the same role. No live owner session
//! is touched. Cursor advances only on explicit ack throughout.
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

fn test_config() -> Config {
    let mut config = Config::default();
    config.origin.user = Some("tester".into());
    config.origin.host = Some("testhost".into());
    config.bus.burst = 1_000_000;
    config.bus.rate_per_min = 1_000_000;
    config.bus.wake = WakeMode::On;
    config
}

const TOKEN: &str = "wake-n5-token";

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

async fn publish(state: &AppState, n: u128, body: &str) -> String {
    let b = state.brain(&BrainName::parse(A).unwrap()).await.unwrap();
    let mut ev = brain_store::NewEvent::new(
        ulid::Ulid::from(n).to_string(),
        brain_store::EventClass::Blocker,
        body.to_string(),
    );
    ev.agent_id = Some("writer".into());
    b.partition
        .bus()
        .append_with_caps(&ev, &state.config.bus.caps(), chrono::Utc::now())
        .unwrap()
        .event_id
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

fn labels(harness: &str, role: Option<&str>) -> ShimLabels {
    ShimLabels {
        harness: Some(harness.into()),
        model: Some("test".into()),
        harness_session: Some("hs-1".into()),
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

async fn wait_for<F: FnMut() -> bool>(mut f: F, what: &str) {
    for _ in 0..200 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("timed out waiting for {what}");
}

// Cell 1: publisher -> supervised stream-json fake harness is woken.
#[tokio::test]
async fn n5_stream_json_supervised_woken_no_auto_ack() {
    let home = tempfile::tempdir().unwrap();
    let fake_dir = tempfile::tempdir().unwrap();
    let log = fake_dir.path().join("stdin.log");
    let prog = fake_script(
        fake_dir.path(),
        "fake-agy",
        &format!(
            "while IFS= read -r line; do echo \"$line\" >> {}; echo '{{\"type\":\"result\"}}'; done",
            log.display()
        ),
    );
    let (state, addr) = daemon(home.path()).await;
    state
        .create_brain(&BrainName::parse(A).unwrap(), "n5")
        .await
        .unwrap();
    let sid = "n5-stream";
    let mut client =
        ShimClient::with_session_id(format!("http://{addr}"), labels("agy", None), sid.into())
            .with_token(Some(TOKEN.into()))
            .unwrap()
            .with_wake_mode(WakeMode::On)
            .with_supervised_program(prog);
    // A5: eager registration only — NO tool call before publish.
    client.start_eager_wake().await.unwrap();
    let eid = publish(&state, 9101, "stream wake").await;
    let log2 = log.clone();
    let eid2 = eid.clone();
    wait_for(
        move || {
            std::fs::read_to_string(&log2)
                .unwrap_or_default()
                .contains(&eid2)
        },
        "fake stream-json harness stdin",
    )
    .await;
    let logged = std::fs::read_to_string(&log).unwrap();
    // This fake is labelled agy, so it must get agy framing exactly.
    assert!(
        logged.contains("\"event\":\"user\"")
            && !logged.contains("\"type\":\"user\"")
            && logged.contains("settlement_target="),
        "{logged}"
    );
    let st = state.clone();
    let eid3 = eid.clone();
    wait_for(
        move || {
            st.wake_outcomes_for(sid)
                .iter()
                .any(|o| o.event_id == eid3 && o.outcome == braind::wake::WakeOutcomeKind::Accepted)
        },
        "accepted wake outcome",
    )
    .await;
    assert!(
        state.session(sid).cursor_blob.is_none(),
        "wake must never auto-ack"
    );
    // Explicit ack (all buffered ids in arrival order, so the ack is
    // contiguous incl. any registration presence_delta) settles it.
    let ids: Vec<String> = client
        .buffered_events()
        .iter()
        .map(|e| e.event_id.clone())
        .collect();
    assert!(ids.contains(&eid), "woken event is buffered: {ids:?}");
    let ack = call(&mut client, 50, "bus", json!({"op":"ack","event_ids":ids})).await;
    assert_eq!(ack["result"]["isError"], false, "explicit ack: {ack}");
    let st = state.clone();
    wait_for(
        || st.session(sid).cursor_blob.is_some(),
        "explicit ack advances cursor",
    )
    .await;
}

// Cell 2: seam fallback — unsupervised agy queues as digest, DeferredToSeam.
#[tokio::test]
async fn n5_seam_fallback_queued_not_woken() {
    let home = tempfile::tempdir().unwrap();
    let (state, addr) = daemon(home.path()).await;
    state
        .create_brain(&BrainName::parse(A).unwrap(), "n5")
        .await
        .unwrap();
    let sid = "n5-seam";
    let mut client =
        ShimClient::with_session_id(format!("http://{addr}"), labels("agy", None), sid.into())
            .with_token(Some(TOKEN.into()))
            .unwrap()
            .with_wake_mode(WakeMode::On);
    client.start_eager_wake().await.unwrap();
    let reply = call(&mut client, 1, "attach", json!({"brains":[A]})).await;
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    let eid = publish(&state, 9102, "seam wake").await;
    let c_eid = eid.clone();
    // buffered for seam presentation
    wait_for(
        || client.buffered_events().iter().any(|e| e.event_id == c_eid),
        "seam buffered event",
    )
    .await;
    let st = state.clone();
    let eid3 = eid.clone();
    wait_for(
        move || {
            st.wake_outcomes_for(sid).iter().any(|o| {
                o.event_id == eid3 && o.outcome == braind::wake::WakeOutcomeKind::DeferredToSeam
            })
        },
        "deferred-to-seam outcome",
    )
    .await;
    assert!(state.session(sid).cursor_blob.is_none());
    // Seam presentation: the next verb reply carries the digest as content[1].
    let reply = call(&mut client, 7, "plan", json!({"brain":A,"op":"list"})).await;
    let digest = reply["result"]["content"][1]["text"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert!(
        digest.contains(&eid),
        "seam digest rides next verb reply content[1]: {reply}"
    );
}

// Cell 3: competing group — exactly one assignee, exactly one settlement.
#[test]
fn n5_competing_group_exactly_one_settles() {
    use brain_store::{
        Cursor, DeliveryMode, Durability, Event, EventClass, GroupRegistry, SourcedEvent,
        StoreError, SubscriptionSpec,
    };
    let source = BrainName::parse("alice/host1/space").unwrap();
    let ev = |seq: i64, id: &str| SourcedEvent {
        source: source.clone(),
        event: Event {
            seq,
            event_id: id.into(),
            source_event_id: None,
            class: EventClass::Delegation,
            agent_id: None,
            recipient_agent_id: None,
            item_id: None,
            reply_to: None,
            body: "work".into(),
            tags: vec![],
            created_at: "2026-12-12T00:00:00Z".into(),
            archived_at: None,
        },
        incarnation: Some("inc1".into()),
    };
    let spec = SubscriptionSpec::new(
        vec!["space".to_string()],
        DeliveryMode::Group("g".into()),
        Durability::Durable,
    )
    .unwrap();
    let mut r = GroupRegistry::new();
    r.join("alice", &spec, 1000, &Cursor::new()).unwrap();
    r.join("bob", &spec, 1000, &Cursor::new()).unwrap();
    let (e1, e2) = (
        ev(1, "01M9N5GROUP000000000000001"),
        ev(2, "01M9N5GROUP000000000000002"),
    );
    let a = r.claim_assignment("g", &e1, "alice", 0, 100).unwrap();
    let b = r.claim_assignment("g", &e1, "bob", 0, 100).unwrap();
    assert!(
        a.is_some() && b.is_none(),
        "exactly one assignee: {a:?} {b:?}"
    );
    let a = a.unwrap();
    // Next event cannot assign while first is outstanding (A10).
    assert!(r
        .claim_assignment("g", &e2, "alice", 0, 100)
        .unwrap()
        .is_none());
    // Stale generation refuses, settles nothing.
    let mut stale = a.identity.clone();
    stale.generation = Some(999);
    assert!(matches!(
        r.settle_ack("g", &e1, &stale, "alice", 0).unwrap_err(),
        StoreError::StaleGeneration { .. }
    ));
    assert_eq!(r.checkpoint("g").unwrap().position(&source), 0);
    // Current generation settles once; replay is idempotent, checkpoint stays 1.
    let s = r.settle_ack("g", &e1, &a.identity, "alice", 0).unwrap();
    assert!(!s.idempotent_replay);
    let s2 = r.settle_ack("g", &e1, &a.identity, "bob", 0).unwrap();
    assert!(s2.idempotent_replay);
    assert_eq!(r.checkpoint("g").unwrap().position(&source), 1);
    assert!(r
        .claim_assignment("g", &e2, "alice", 0, 100)
        .unwrap()
        .is_some());
}

// Cell 4: kill + resume mid-backlog under same role recovers unacked.
#[tokio::test]
async fn n5_kill_resume_same_role_recovers_unacked() {
    let home = tempfile::tempdir().unwrap();
    let (state, addr) = daemon(home.path()).await;
    state
        .create_brain(&BrainName::parse(A).unwrap(), "n5")
        .await
        .unwrap();
    let sid = "n5-resume";
    let role = Some("dev/reviewer");
    // Fake codex ONLY (Gemini high): never the host `codex` on PATH.
    let fake_dir = tempfile::tempdir().unwrap();
    let codex_log = fake_dir.path().join("codex.log");
    let codex_prog = fake_script(
        fake_dir.path(),
        "fake-codex",
        &format!("echo \"$@\" >> {}", codex_log.display()),
    );
    // Publish first so the blockers are seq 1-2: later registration
    // presence_deltas must not make the lawful ack of e1 non-contiguous.
    let e1 = publish(&state, 9103, "backlog one").await;
    let e2 = publish(&state, 9104, "backlog two").await;
    let (e1, e2, agent1, gen1) = {
        let mut client = ShimClient::with_session_id(
            format!("http://{addr}"),
            labels("codex", role),
            sid.into(),
        )
        .with_token(Some(TOKEN.into()))
        .unwrap()
        .with_wake_mode(WakeMode::On)
        .with_codex_program(codex_prog.clone());
        client.start_eager_wake().await.unwrap();
        let reply = call(&mut client, 1, "attach", json!({"brains":[A]})).await;
        assert_eq!(reply["result"]["isError"], false, "{reply}");
        let eid = e1.clone();
        wait_for(
            || client.buffered_events().iter().any(|e| e.event_id == eid),
            "first client backlog",
        )
        .await;
        let agent = state.session(sid).agent_id.clone().unwrap();
        let gen = state
            .registry
            .role_binding("dev/reviewer")
            .unwrap()
            .unwrap()
            .claim_generation;
        (e1, e2, agent, gen)
        // client dropped here = kill, no ack sent
    };
    assert!(
        state.session(sid).cursor_blob.is_none(),
        "kill without ack settles nothing"
    );
    // Resume: same session id + same role, new ShimClient process object.
    let mut client =
        ShimClient::with_session_id(format!("http://{addr}"), labels("codex", role), sid.into())
            .with_token(Some(TOKEN.into()))
            .unwrap()
            .with_wake_mode(WakeMode::On)
            .with_codex_program(codex_prog.clone());
    client.start_eager_wake().await.unwrap();
    let reply = call(&mut client, 1, "attach", json!({"brains":[A]})).await;
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    for eid in [&e1, &e2] {
        let needle = eid.clone();
        wait_for(
            || {
                client
                    .buffered_events()
                    .iter()
                    .any(|e| e.event_id == needle)
            },
            "resumed backlog redelivery",
        )
        .await;
    }
    // Resumed session is actually woken via the FAKE codex, not the
    // host binary: e1 must be woken at least twice (pre-kill + resume).
    let log_path = codex_log.clone();
    let e1w = e1.clone();
    wait_for(
        move || {
            let logged = std::fs::read_to_string(&log_path).unwrap_or_default();
            logged.matches(&e1w).count() >= 2 && logged.contains("--resume")
        },
        "fake codex re-wake after resume",
    )
    .await;
    let st = state.clone();
    let e1o = e1.clone();
    wait_for(
        move || {
            st.wake_outcomes_for(sid)
                .iter()
                .filter(|o| {
                    o.event_id == e1o && o.outcome == braind::wake::WakeOutcomeKind::Accepted
                })
                .count()
                >= 2
        },
        "resumed wake outcome accepted",
    )
    .await;
    assert_eq!(
        state.session(sid).agent_id.as_deref(),
        Some(agent1.as_str()),
        "same agent resumed"
    );
    assert_eq!(
        state
            .registry
            .role_binding("dev/reviewer")
            .unwrap()
            .unwrap()
            .claim_generation,
        gen1,
        "same-holder resume does not bump role generation"
    );
    // Explicit ack of e1 only; relaunch again: e1 gone, e2 remains.
    // Probe once so the daemon's sent-set for this session is settled
    // before the ack (mirrors shim_stream's probe_until_digest flow).
    let _ = call(&mut client, 49, "plan", json!({"brain":A,"op":"list"})).await;
    let ack_reply = call(&mut client, 50, "bus", json!({"op":"ack","event_ids":[e1]})).await;
    assert_eq!(
        ack_reply["result"]["isError"], false,
        "explicit ack must succeed: {ack_reply}"
    );
    let st = state.clone();
    wait_for(
        || st.session(sid).cursor_blob.is_some(),
        "explicit ack cursor",
    )
    .await;
    drop(client);
    let mut client =
        ShimClient::with_session_id(format!("http://{addr}"), labels("codex", role), sid.into())
            .with_token(Some(TOKEN.into()))
            .unwrap()
            .with_wake_mode(WakeMode::On)
            .with_codex_program(codex_prog.clone());
    client.start_eager_wake().await.unwrap();
    let _ = call(&mut client, 1, "attach", json!({"brains":[A]})).await;
    let needle = e2.clone();
    wait_for(
        || {
            client
                .buffered_events()
                .iter()
                .any(|e| e.event_id == needle)
        },
        "unacked remainder after resume",
    )
    .await;
    assert!(
        !client.buffered_events().iter().any(|e| e.event_id == e1),
        "acked event must not be redelivered after resume"
    );
}

// Cell 4b: cross-parent role_state recovery through the daemon.
// New session id, empty launch subscriptions: inherits the role's
// subscriptions + cursor, receives only the unacked remainder.
#[tokio::test]
async fn n5_cross_parent_role_state_recovers_remainder() {
    let home = tempfile::tempdir().unwrap();
    let fake_dir = tempfile::tempdir().unwrap();
    let codex_log = fake_dir.path().join("codex.log");
    let codex_prog = fake_script(
        fake_dir.path(),
        "fake-codex",
        &format!("echo \"$@\" >> {}", codex_log.display()),
    );
    let (state, addr) = daemon(home.path()).await;
    state
        .create_brain(&BrainName::parse(A).unwrap(), "n5")
        .await
        .unwrap();
    let role = Some("dev/reviewer");
    let e1 = publish(&state, 9203, "cross one").await;
    let e2 = publish(&state, 9204, "cross two").await;
    let (agent1, gen1) = {
        let mut client = ShimClient::with_session_id(
            format!("http://{addr}"),
            labels("codex", role),
            "n5-cross-a".into(),
        )
        .with_token(Some(TOKEN.into()))
        .unwrap()
        .with_wake_mode(WakeMode::On)
        .with_codex_program(codex_prog.clone());
        client.start_eager_wake().await.unwrap();
        let reply = call(&mut client, 1, "attach", json!({"brains":[A]})).await;
        assert_eq!(reply["result"]["isError"], false, "{reply}");
        let needle = e1.clone();
        wait_for(
            || {
                client
                    .buffered_events()
                    .iter()
                    .any(|e| e.event_id == needle)
            },
            "cross-a backlog",
        )
        .await;
        let ack = call(&mut client, 50, "bus", json!({"op":"ack","event_ids":[e1]})).await;
        assert_eq!(ack["result"]["isError"], false, "ack e1: {ack}");
        let agent = state.session("n5-cross-a").agent_id.clone().unwrap();
        let gen = state
            .registry
            .role_binding("dev/reviewer")
            .unwrap()
            .unwrap()
            .claim_generation;
        (agent, gen)
        // dropped: first parent dies after acking e1 only
    };
    // Release the role so a new parent can claim it (generation bumps).
    state
        .registry
        .release_role("dev/reviewer", &agent1, gen1, chrono::Utc::now())
        .unwrap();
    // New parent: different session id, NO launch subscriptions.
    let mut empty = labels("codex", role);
    empty.subscriptions = vec![];
    let mut client =
        ShimClient::with_session_id(format!("http://{addr}"), empty, "n5-cross-b".into())
            .with_token(Some(TOKEN.into()))
            .unwrap()
            .with_wake_mode(WakeMode::On)
            .with_codex_program(codex_prog.clone());
    client.start_eager_wake().await.unwrap();
    // Inherited subscription must replay only the unacked remainder.
    let needle = e2.clone();
    wait_for(
        || {
            client
                .buffered_events()
                .iter()
                .any(|e| e.event_id == needle)
        },
        "cross-parent remainder e2",
    )
    .await;
    assert!(
        !client.buffered_events().iter().any(|e| e.event_id == e1),
        "acked e1 must not replay cross-parent: {:?}",
        client
            .buffered_events()
            .iter()
            .map(|e| &e.event_id)
            .collect::<Vec<_>>()
    );
    assert_eq!(
        state.session("n5-cross-b").subscriptions,
        vec![A.to_string()],
        "subscriptions inherited from role_state"
    );
    let _ = call(&mut client, 49, "plan", json!({"brain":A,"op":"list"})).await;
    let ack = call(&mut client, 50, "bus", json!({"op":"ack","event_ids":[e2]})).await;
    assert_eq!(
        ack["result"]["isError"], false,
        "cross-parent ack e2: {ack}"
    );
}

#[tokio::test]
async fn n5_cross_parent_nonempty_shim_defaults_do_not_overwrite_role_subs() {
    // F2 backlog (shim level): a fresh cross-parent ShimClient whose
    // launch defaults are NON-EMPTY and DIFFERENT from the inherited
    // role set must keep the role's subscriptions (the defaults
    // attach is suppressed when Call 1 already inherited a set).
    let home = tempfile::tempdir().unwrap();
    let fake_dir = tempfile::tempdir().unwrap();
    let codex_prog = fake_script(
        fake_dir.path(),
        "fake-codex",
        &format!(
            "echo \"$@\" >> {}",
            fake_dir.path().join("codex.log").display()
        ),
    );
    let (state, addr) = daemon(home.path()).await;
    state
        .create_brain(&BrainName::parse(A).unwrap(), "n5 defaults")
        .await
        .unwrap();
    let role = Some("dev/reviewer");
    let (agent1, gen1) = {
        let mut client = ShimClient::with_session_id(
            format!("http://{addr}"),
            labels("codex", role),
            "n5-def-a".into(),
        )
        .with_token(Some(TOKEN.into()))
        .unwrap()
        .with_wake_mode(WakeMode::On)
        .with_codex_program(codex_prog.clone());
        client.start_eager_wake().await.unwrap();
        let reply = call(&mut client, 1, "attach", json!({"brains":[A]})).await;
        assert_eq!(reply["result"]["isError"], false, "{reply}");
        let agent = state.session("n5-def-a").agent_id.clone().unwrap();
        let gen = state
            .registry
            .role_binding("dev/reviewer")
            .unwrap()
            .unwrap()
            .claim_generation;
        (agent, gen)
    };
    state
        .registry
        .release_role("dev/reviewer", &agent1, gen1, chrono::Utc::now())
        .unwrap();
    let e2 = publish(&state, 9205, "defaults remainder").await;
    let mut defaults = labels("codex", role);
    defaults.subscriptions = vec!["nonexistent/".to_string()];
    let mut client =
        ShimClient::with_session_id(format!("http://{addr}"), defaults, "n5-def-b".into())
            .with_token(Some(TOKEN.into()))
            .unwrap()
            .with_wake_mode(WakeMode::On)
            .with_codex_program(codex_prog.clone());
    client.start_eager_wake().await.unwrap();
    assert_eq!(
        state.session("n5-def-b").subscriptions,
        vec![A.to_string()],
        "non-empty shim defaults must not overwrite inherited role subscriptions"
    );
    let needle = e2.clone();
    wait_for(
        || {
            client
                .buffered_events()
                .iter()
                .any(|e| e.event_id == needle)
        },
        "inherited remainder under suppressed defaults",
    )
    .await;
}
