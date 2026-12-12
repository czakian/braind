//! Real-harness wake cells (DESIGN 15.5). Ignored by default: each
//! spawns ONLY a fresh drill session/process it creates in a scratch
//! dir, never an owner's live session. Run one at a time:
//!   cargo test -p braind --features grpc --test wake_real_drill -- --ignored --nocapture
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

async fn daemon(home: &std::path::Path) -> (Arc<AppState>, std::net::SocketAddr) {
    let e = Arc::new(HashEmbedder::new(64));
    let state = AppState::open(BraindHome::new(home), test_config(), e.clone(), e).unwrap();
    state
        .create_brain(&BrainName::parse(A).unwrap(), "real-drill")
        .await
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let serve_state = state.clone();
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

fn labels(harness: &str, harness_session: &str) -> ShimLabels {
    ShimLabels {
        harness: Some(harness.into()),
        model: Some("real-drill".into()),
        harness_session: Some(harness_session.into()),
        cwd: Some("/tmp".into()),
        persona: None,
        role: None,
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

async fn wait_secs<F: FnMut() -> bool>(mut f: F, secs: u64, what: &str) -> bool {
    for _ in 0..secs * 4 {
        if f() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    eprintln!("TIMEOUT waiting for {what}");
    false
}

async fn ack_all(client: &mut ShimClient, state: &AppState, sid: &str, eid: &str) -> bool {
    assert!(
        state.session(sid).cursor_blob.is_none(),
        "wake must never auto-ack (cursor already advanced before explicit ack)"
    );
    let ids: Vec<String> = client
        .buffered_events()
        .iter()
        .map(|e| e.event_id.clone())
        .collect();
    eprintln!("ack buffered ids={ids:?} target event={eid}");
    if !ids.contains(&eid.to_string()) {
        return false;
    }
    let ack = call(client, 50, "bus", json!({"op":"ack","event_ids":ids})).await;
    eprintln!("ack reply: {ack}");
    if ack["result"]["isError"] != false {
        return false;
    }
    let st = state;
    wait_secs(
        move || st.session(sid).cursor_blob.is_some(),
        20,
        "cursor advance",
    )
    .await
}

fn wrapper(dir: &std::path::Path, name: &str, real: &str, scratch: &std::path::Path) -> String {
    let path = dir.join(name);
    let mut f = std::fs::File::create(&path).unwrap();
    writeln!(f, "#!/bin/sh").unwrap();
    writeln!(f, "cd {} || exit 1", scratch.display()).unwrap();
    writeln!(f, "exec {} \"$@\" --dangerously-skip-permissions", real).unwrap();
    drop(f);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    path.to_string_lossy().into_owned()
}

async fn stream_json_cell(harness: &str, n: u128) {
    let real = which(harness);
    let home = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let wrap_dir = tempfile::tempdir().unwrap();
    let prog = wrapper(
        wrap_dir.path(),
        &format!("wrap-{harness}"),
        &real,
        scratch.path(),
    );
    let (state, addr) = daemon(home.path()).await;
    let sid = format!("real-{harness}");
    let mut client = ShimClient::with_session_id(
        format!("http://{addr}"),
        labels(harness, "hs-real"),
        sid.clone(),
    )
    .with_wake_mode(WakeMode::On)
    .with_supervised_program(prog)
    .with_wake_timeout(Duration::from_secs(30));
    client.start_eager_wake().await.unwrap();
    let before = client.supervised_stdout().len();
    eprintln!("[{harness}] supervised stdout lines before publish: {before}");
    let eid = publish(&state, n, &format!("real {harness} wake drill")).await;
    eprintln!("[{harness}] published event {eid}");
    let c = &client;
    let got_result = wait_secs(
        move || {
            c.supervised_stdout().iter().skip(before).any(|l| {
                // Turn-completion frame only (not tool_result / error frames).
                (l.contains("\"type\":\"result\"") || l.contains("\"event\":\"result\""))
                    && !l.contains("\"is_error\":true")
                    && !l.contains("\"status\":\"ERROR\"")
            })
        },
        180,
        "supervised real turn result",
    )
    .await;
    let lines = client.supervised_stdout();
    for l in lines.iter().skip(before).take(20) {
        eprintln!("[{harness}] stdout: {}", &l[..l.len().min(600)]);
    }
    let outcomes = client.wake_outcomes();
    eprintln!("[{harness}] wake outcomes: {outcomes:?}");
    assert!(
        got_result,
        "[{harness}] no observed real turn; outcomes={outcomes:?} lines={lines:?}"
    );
    assert!(
        outcomes
            .iter()
            .any(|o| o.event_id == eid && o.outcome == braind::wake::WakeOutcomeKind::Accepted),
        "[{harness}] wake not accepted: {outcomes:?}"
    );
    assert!(
        ack_all(&mut client, &state, &sid, &eid).await,
        "[{harness}] explicit ack did not advance cursor"
    );
}

fn which(name: &str) -> String {
    let out = std::process::Command::new("which")
        .arg(name)
        .output()
        .unwrap();
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

#[tokio::test]
#[ignore = "real harness: spawns a fresh supervised claude session"]
async fn real_claude_supervised_wake() {
    stream_json_cell("claude", 9201).await;
}

#[tokio::test]
#[ignore = "real harness: spawns a fresh supervised agy session"]
async fn real_agy_supervised_wake() {
    stream_json_cell("agy", 9202).await;
}

#[tokio::test]
#[ignore = "real harness: spawns a fresh codex thread"]
async fn real_codex_queue_wake() {
    let scratch = tempfile::tempdir().unwrap();
    // Create a fresh drill thread (spawned by this test only).
    let out = tokio::process::Command::new("codex")
        .args(["exec", "--json", "--skip-git-repo-check", "-C"])
        .arg(scratch.path())
        .arg("Reply with exactly DRILL-CODEX-READY and nothing else.")
        .output()
        .await
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    eprintln!("codex exec: {}", &text[..text.len().min(1200)]);
    let thread = text
        .lines()
        .find_map(|l| {
            let v: Value = serde_json::from_str(l).ok()?;
            (v["type"] == "thread.started")
                .then(|| v["thread_id"].as_str().map(|s| s.to_string()))?
        })
        .expect("codex thread_id");
    eprintln!("codex drill thread {thread}");
    let home = tempfile::tempdir().unwrap();
    let (state, addr) = daemon(home.path()).await;
    let sid = "real-codex";
    let mut client = ShimClient::with_session_id(
        format!("http://{addr}"),
        labels("codex", &thread),
        sid.into(),
    )
    .with_wake_mode(WakeMode::On)
    .with_wake_timeout(Duration::from_secs(120));
    client.start_eager_wake().await.unwrap();
    let eid = publish(&state, 9203, "real codex wake drill").await;
    eprintln!("codex published event {eid}");
    let st = state.clone();
    let eid2 = eid.clone();
    let accepted = wait_secs(
        move || {
            st.wake_outcomes_for(sid)
                .iter()
                .any(|o| o.event_id == eid2 && o.outcome == braind::wake::WakeOutcomeKind::Accepted)
        },
        180,
        "codex accepted outcome",
    )
    .await;
    eprintln!("codex outcomes: {:?}", state.wake_outcomes_for(sid));
    // Observed turn: the rollout for this drill thread contains the wake event id.
    let sessions = std::path::Path::new(&std::env::var("HOME").unwrap()).join(".codex/sessions");
    let eid3 = eid.clone();
    let thread2 = thread.clone();
    let observed = wait_secs(
        move || {
            let mut found = false;
            for e in walkdir(&sessions) {
                if e.to_string_lossy().contains(&thread2) {
                    if std::fs::read_to_string(&e)
                        .unwrap_or_default()
                        .contains(&eid3)
                    {
                        found = true;
                    }
                }
            }
            found
        },
        60,
        "codex rollout contains wake event",
    )
    .await;
    eprintln!("codex accepted={accepted} rollout_observed={observed}");
    assert!(
        accepted && observed,
        "codex real cell failed accepted={accepted} observed={observed}"
    );
    assert!(ack_all(&mut client, &state, sid, &eid).await);
}

fn walkdir(root: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut v = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        if let Ok(rd) = std::fs::read_dir(&d) {
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else {
                    v.push(p);
                }
            }
        }
    }
    v
}

#[tokio::test]
#[ignore = "real harness: spawns a fresh muse exec session, then probes its (gone) target"]
async fn real_muse_session_message_wake() {
    let scratch = tempfile::tempdir().unwrap();
    let out = tokio::process::Command::new("muse")
        .args(["exec", "--json", "--workspace"])
        .arg(scratch.path())
        .arg("Reply with exactly DRILL-MUSE-READY and nothing else.")
        .output()
        .await
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let target = text
        .lines()
        .find_map(|l| {
            let v: Value = serde_json::from_str(l).ok()?;
            (v["stream"]["kind"] == "session")
                .then(|| v["stream"]["id"].as_str().map(|s| s.to_string()))?
        })
        .expect("muse session id");
    eprintln!("muse drill exec session {target}");
    // Production routing keeps muse on seam (asserted in wake.rs unit
    // tests); this cell probes MuseAdapter directly so it really
    // exercises `muse session-message send` against the gone target.
    assert_eq!(
        braind::wake::select_adapter(WakeMode::On, Some("muse"), Some(&target), false),
        braind::wake::AdapterKind::Seam
    );
    let ev = braind::bus::BusEvent {
        event_id: "real-muse-1".into(),
        class: braind::bus::EventClass::Blocker,
        tag: A.into(),
        preview: braind::bus::EventPreview::new("real muse wake drill"),
        follow_ref: format!("{A}:events:real-muse-1"),
        at: "2026-12-12T00:00:00Z".into(),
        incarnation: Some("inc-real-muse".into()),
        delivery_id: Some("inc-real-muse:real-muse-1".into()),
        settlement_target: Some("broadcast:agent-1".into()),
        generation: None,
        wake_eligible: true,
    };
    let mut d = braind::wake::WakeDispatcher::new(Box::new(braind::wake::MuseAdapter {
        program: "muse".into(),
        target,
        timeout: Duration::from_secs(30),
    }));
    let rec = d.dispatch(&ev).expect("muse outcome");
    eprintln!("muse adapter outcome: {rec:?}");
    // Named-failure cell: a completed `muse exec` session is not a live
    // session-message target (target_gone/target_not_found).
    assert_eq!(
        rec.outcome,
        braind::wake::WakeOutcomeKind::Failed,
        "{rec:?}"
    );
    assert!(rec.adapter == "muse", "{rec:?}");
}
