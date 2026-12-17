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

fn tmux(args: &[&str]) -> String {
    let out = std::process::Command::new("tmux")
        .args(args)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).to_string()
}

/// Kills the drill tmux session on drop (panic-safe cleanup).
struct TmuxGuard(&'static str);
impl Drop for TmuxGuard {
    fn drop(&mut self) {
        tmux(&["kill-session", "-t", self.0]);
    }
}

fn muse_sessions() -> Vec<Value> {
    let out = std::process::Command::new("muse")
        .args(["sessions", "--json"])
        .output()
        .unwrap();
    let v: Value = serde_json::from_slice(&out.stdout).unwrap_or(json!({"sessions":[]}));
    v["sessions"].as_array().cloned().unwrap_or_default()
}

/// Live-target cell: spawn a drill-owned interactive muse session in a
/// tmux pane (echo provider, scratch dir), address it by the UUID from
/// `muse sessions --json`, and wake it through the shim. After the
/// session is killed the same target is gone (sub-check at the end); a
/// completed `muse exec` id is likewise not a target (host-probed:
/// dead UUID -> target_gone/target_not_found, exit 1).
#[tokio::test]
#[ignore = "real harness: spawns a fresh live muse session in tmux"]
async fn real_muse_session_message_wake() {
    let scratch = tempfile::tempdir().unwrap();
    let pane = "braind-muse-drill";
    tmux(&["kill-session", "-t", pane]);
    let before: Vec<String> = muse_sessions()
        .iter()
        .filter_map(|s| s["sessionId"].as_str().map(|x| x.to_string()))
        .collect();
    tmux(&[
        "new-session",
        "-d",
        "-s",
        pane,
        "-c",
        &scratch.path().to_string_lossy(),
        "muse --provider echo --disable-sandbox --disable-approval --trust-workspace 'drill ready'",
    ]);
    let _guard = TmuxGuard(pane);
    let mut target = String::new();
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(500)).await;
        let label = scratch
            .path()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .to_string();
        if let Some(s) = muse_sessions().into_iter().find(|s| {
            s["sessionId"]
                .as_str()
                .is_some_and(|id| !before.contains(&id.to_string()))
                && s["openedBy"].as_str() == Some("tui")
                && s["workspaceLabel"].as_str() == Some(label.as_str())
        }) {
            target = s["sessionId"].as_str().unwrap().to_string();
            break;
        }
    }
    assert!(
        !target.is_empty(),
        "live muse session never registered; sessions={:?}",
        muse_sessions()
    );
    eprintln!("muse live drill session {target}");
    assert_eq!(
        braind::wake::select_adapter(WakeMode::On, Some("muse"), Some(&target), false),
        braind::wake::AdapterKind::Muse
    );
    let home = tempfile::tempdir().unwrap();
    let (state, addr) = daemon(home.path()).await;
    let sid = "real-muse";
    let mut client = ShimClient::with_session_id(
        format!("http://{addr}"),
        labels("muse", &target),
        sid.into(),
    )
    .with_wake_mode(WakeMode::On)
    .with_wake_timeout(Duration::from_secs(30));
    client.start_eager_wake().await.unwrap();
    let eid = publish(&state, 9204, "real muse live wake drill").await;
    eprintln!("muse published event {eid}");
    let st = state.clone();
    let eid2 = eid.clone();
    let accepted = wait_secs(
        move || {
            st.wake_outcomes_for(sid)
                .iter()
                .any(|o| o.event_id == eid2 && o.outcome == braind::wake::WakeOutcomeKind::Accepted)
        },
        120,
        "muse accepted outcome",
    )
    .await;
    eprintln!("muse outcomes: {:?}", state.wake_outcomes_for(sid));
    // Turn observed: pane shows the external-agent turn and the session
    // transcript (sessions/YYYY/MM/DD/<uuid>/session.jsonl) holds the full
    // wake text (pane rendering ellipsizes the long event_id).
    let eid3 = eid.clone();
    let pane_owned = pane.to_string();
    let target2 = target.clone();
    let observed = wait_secs(
        move || {
            if !tmux(&["capture-pane", "-t", &pane_owned, "-p", "-S", "-200"])
                .contains("Received message from external agent")
            {
                return false;
            }
            let root = std::path::Path::new(&std::env::var("HOME").unwrap())
                .join(".local/share/muse/sessions");
            walkdir(&root).iter().any(|p| {
                p.to_string_lossy().contains(&target2)
                    && std::fs::read_to_string(p)
                        .unwrap_or_default()
                        .contains(&eid3)
            })
        },
        60,
        "muse transcript contains wake event",
    )
    .await;
    eprintln!(
        "muse pane:\n{}",
        tmux(&["capture-pane", "-t", pane, "-p", "-S", "-200"])
    );
    eprintln!("muse accepted={accepted} pane_observed={observed}");
    assert!(
        accepted && observed,
        "muse live cell failed accepted={accepted} observed={observed}"
    );
    assert!(
        ack_all(&mut client, &state, sid, &eid).await,
        "explicit ack did not advance cursor"
    );
    tmux(&["kill-session", "-t", pane]);
    // Wait until the registry drops the target before probing it as gone.
    let target3 = target.clone();
    wait_secs(
        move || {
            !muse_sessions()
                .iter()
                .any(|s| s["sessionId"].as_str() == Some(target3.as_str()))
        },
        30,
        "muse registry drops killed session",
    )
    .await;
    // Named sub-check: after the session exits its target is gone.
    let ev = braind::bus::BusEvent {
        event_id: "real-muse-gone".into(),
        class: braind::bus::EventClass::Blocker,
        tag: A.into(),
        preview: braind::bus::EventPreview::new("gone check"),
        follow_ref: format!("{A}:events:real-muse-gone"),
        at: "2026-12-12T00:00:00Z".into(),
        incarnation: Some("inc-real-muse".into()),
        delivery_id: Some("inc-real-muse:real-muse-gone".into()),
        settlement_target: Some("broadcast:agent-1".into()),
        generation: None,
        wake_eligible: true,
    };
    let mut d = braind::wake::WakeDispatcher::new(Box::new(braind::wake::MuseAdapter {
        program: "muse".into(),
        target: target.clone(),
        timeout: Duration::from_secs(30),
    }));
    let rec = d.dispatch(&ev).expect("muse gone outcome");
    eprintln!("muse gone outcome: {rec:?}");
    assert_eq!(
        rec.outcome,
        braind::wake::WakeOutcomeKind::Failed,
        "{rec:?}"
    );
    assert!(rec.reason.contains("target_gone"), "{rec:?}");
    assert_eq!(
        d.pending_protected_ids(),
        vec!["real-muse-gone".to_string()]
    );
}
