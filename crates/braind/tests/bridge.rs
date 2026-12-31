//! `braind connect` (the stdio bridge) against a real loopback daemon: a
//! client's messages ride one transport session of its own; notifications
//! get no reply; a bad line or a down daemon gets a JSON-RPC error, never
//! a hang.

use std::path::Path;
use std::sync::Arc;

use brain_core::{BrainName, NameSpec};
use brain_embed::hash_embed::HashEmbedder;
use brain_store::{AttachmentState, BraindHome, RegisterAgent, Registry, SessionState};
use braind::bridge::bridge;
use braind::client::McpClient;
use braind::config::Config;
use braind::state::AppState;
use serde_json::{json, Value};

const TOKEN: &str = "test-token";

/// A daemon on an ephemeral loopback port; the config a client of it reads.
async fn daemon(home: &Path) -> Config {
    let mut config = Config::default();
    config.origin.user = Some("tester".into());
    config.origin.host = Some("testhost".into());
    let e = Arc::new(HashEmbedder::new(64));
    let state = AppState::open(BraindHome::new(home), config.clone(), e.clone(), e).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    config.daemon.bind = "127.0.0.1".into();
    config.daemon.port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        axum::serve(listener, braind::mcp::router(state, TOKEN.into()))
            .await
            .unwrap()
    });
    std::fs::write(home.join("token"), format!("{TOKEN}\n")).unwrap();
    config
}

fn request(id: u64, method: &str, params: Value) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }).to_string()
}

fn call(id: u64, tool: &str, args: Value) -> String {
    request(id, "tools/call", json!({ "name": tool, "arguments": args }))
}

/// Run one bridge over `lines`; its replies, one JSON value per line.
async fn run(home: &Path, config: &Config, lines: &[String]) -> Vec<Value> {
    let mut client = McpClient::for_home(home, config).unwrap();
    let input = lines.join("\n") + "\n";
    let mut out = Vec::new();
    bridge(&mut client, input.as_bytes(), &mut out)
        .await
        .unwrap();
    String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

/// The config FILE a real `braind connect` child reads (item 20/R4):
/// the ephemeral daemon's address, so children find this test daemon.
fn write_config_file(home: &Path, config: &Config) {
    std::fs::write(
        home.join("config.toml"),
        format!(
            "[daemon]\nbind = \"127.0.0.1\"\nport = {}\n\n[origin]\nuser = \"tester\"\nhost = \"testhost\"\n",
            config.daemon.port
        ),
    )
    .unwrap();
}

/// One parent stub process: every `braind connect` it launches shares
/// THIS parent (pid + start time) — the frozen relaunch key's left
/// half — while the slot varies per launch. Launch lines ride the
/// stub's stdin: `slot fifo out err pidfile`.
struct ParentStub {
    child: std::process::Child,
    stdin: std::process::ChildStdin,
    dir: std::path::PathBuf,
    n: usize,
}

/// One live (or killed) bridge process under the stub.
struct BridgeProc {
    pid: u32,
    writer: Option<std::fs::File>,
    out: std::path::PathBuf,
    err: std::path::PathBuf,
    read: usize,
}

impl ParentStub {
    fn start(home: &Path) -> ParentStub {
        use std::process::{Command, Stdio};
        let dir = home.join("stub");
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("stub.sh");
        std::fs::write(
            &script,
            "#!/bin/sh\n\
             while IFS=' ' read -r slot fifo out err pidfile; do\n\
             if [ \"$slot\" = reap ]; then wait \"$fifo\" 2>/dev/null; continue; fi\n\
             [ -z \"$slot\" ] && continue\n\
             BRAIND_HOME=\"$2\" BRAIND_CONNECT_SLOT=\"$slot\" \"$1\" connect <\"$fifo\" >\"$out\" 2>\"$err\" &\n\
             echo $! > \"$pidfile\"\n\
             done\n",
        )
        .unwrap();
        let mut child = Command::new("/bin/sh")
            .arg(&script)
            .arg(env!("CARGO_BIN_EXE_braind"))
            .arg(home)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        ParentStub {
            child,
            stdin,
            dir,
            n: 0,
        }
    }

    fn launch(&mut self, slot: &str) -> BridgeProc {
        use std::io::Write as _;
        self.n += 1;
        let base = self.dir.join(format!("b{}", self.n));
        let fifo = base.with_extension("fifo");
        let out = base.with_extension("out");
        let err = base.with_extension("err");
        let pidfile = base.with_extension("pid");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap();
        assert!(status.success(), "mkfifo {fifo:?}");
        writeln!(
            self.stdin,
            "{slot} {} {} {} {}",
            fifo.display(),
            out.display(),
            err.display(),
            pidfile.display()
        )
        .unwrap();
        self.stdin.flush().unwrap();
        let pid = wait_for("pidfile", || {
            std::fs::read_to_string(&pidfile)
                .ok()?
                .trim()
                .parse::<u32>()
                .ok()
        });
        // Opening the fifo for writing unblocks the shell redirect and
        // keeps the bridge's stdin open (it stays a LIVE bridge).
        let writer = std::fs::OpenOptions::new().write(true).open(&fifo).unwrap();
        BridgeProc {
            pid,
            writer: Some(writer),
            out,
            err,
            read: 0,
        }
    }

    /// Have the stub (the bridge's actual parent) reap a dead child:
    /// after this, `/proc/<pid>` must be gone, not merely a zombie.
    fn reap(&mut self, pid: u32) {
        use std::io::Write as _;
        writeln!(self.stdin, "reap {pid} - - -").unwrap();
        self.stdin.flush().unwrap();
    }
}

/// Whether a `/proc/<pid>/stat` read error means the process is
/// gone: ENOENT (no such entry), or ESRCH — procfs answers ESRCH
/// when the entry vanishes between open and read, e.g. the parent
/// stub reaped the bridge mid-`read` (675e turn-2). Any other error
/// is NOT evidence of death.
fn stat_read_means_gone(e: &std::io::Error) -> bool {
    const ESRCH: i32 = 3; // Linux: no such process
    e.kind() == std::io::ErrorKind::NotFound || e.raw_os_error() == Some(ESRCH)
}

/// Wait until `pid` is dead: gone from `/proc`, or (with
/// `zombie_is_dead`) a zombie — state Z has released its fds, the
/// claim flock included. Any other observation error is surfaced,
/// never read as proof of death.
fn wait_for_death(pid: u32, zombie_is_dead: bool) {
    wait_for("bridge death", || {
        match std::fs::read(format!("/proc/{pid}/stat")) {
            Err(e) if stat_read_means_gone(&e) => Some(()),
            Err(e) => panic!("observing bridge {pid} death: {e}"),
            Ok(bytes) => {
                let close = bytes
                    .iter()
                    .rposition(|&b| b == b')')
                    .unwrap_or_else(|| panic!("unparseable /proc/{pid}/stat"));
                let state = bytes[close + 1..].iter().find(|b| !b.is_ascii_whitespace());
                if zombie_is_dead && state == Some(&b'Z') {
                    Some(())
                } else {
                    None
                }
            }
        }
    });
}

fn wait_for<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
}

impl BridgeProc {
    /// Send requests; collect exactly one reply per id-bearing line.
    fn exchange(&mut self, lines: &[String]) -> Vec<Value> {
        use std::io::Write as _;
        let want = lines
            .iter()
            .filter(|l| serde_json::from_str::<Value>(l).is_ok_and(|v| v.get("id").is_some()))
            .count();
        let w = self.writer.as_mut().expect("bridge is live");
        for l in lines {
            writeln!(w, "{l}").unwrap();
        }
        w.flush().unwrap();
        let mut replies = Vec::new();
        wait_for("bridge replies", || {
            let text = std::fs::read_to_string(&self.out).unwrap_or_default();
            let fresh: Vec<Value> = text
                .lines()
                .skip(self.read)
                .filter(|l| !l.trim().is_empty())
                .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("bad reply {l:?}: {e}")))
                .collect();
            if fresh.len() >= want {
                self.read += fresh.len();
                replies = fresh;
                Some(())
            } else {
                None
            }
        });
        replies
    }

    fn stderr(&self) -> String {
        std::fs::read_to_string(&self.err).unwrap_or_default()
    }

    /// SIGKILL the bridge and PROVE that is what killed it: signal
    /// delivery must succeed, stdin (the fifo writer) stays open
    /// until death is confirmed — so the graceful EOF exit path
    /// cannot be what released the claim — and the parent stub reaps
    /// the child before stdin closes.
    fn kill(&mut self, stub: &mut ParentStub) {
        assert!(
            self.writer.is_some(),
            "stdin must be held open until death is proven"
        );
        let status = std::process::Command::new("kill")
            .args(["-9", &self.pid.to_string()])
            .status()
            .unwrap();
        assert!(
            status.success(),
            "SIGKILL delivery to bridge {} must succeed: {status}",
            self.pid
        );
        wait_for_death(self.pid, true);
        stub.reap(self.pid);
        wait_for_death(self.pid, false);
        self.writer.take();
    }
}

// 675e turn-2: a bridge that was successfully SIGKILLed and reaped
// can answer ESRCH (not ENOENT) to a stat read whose open raced the
// reap. That observation is death, not a test failure; other errors
// (e.g. EACCES) never are.
#[test]
fn reaped_child_stat_read_esrch_means_gone() {
    use std::io::Read as _;
    const ESRCH: i32 = 3; // Linux
    const ENOENT: i32 = 2;
    const EACCES: i32 = 13;
    assert!(stat_read_means_gone(&std::io::Error::from_raw_os_error(
        ESRCH
    )));
    assert!(stat_read_means_gone(&std::io::Error::from_raw_os_error(
        ENOENT
    )));
    assert!(!stat_read_means_gone(&std::io::Error::from_raw_os_error(
        EACCES
    )));

    // The real procfs race: open a live child's stat, kill + reap
    // the child, then read the still-open descriptor.
    let mut child = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .unwrap();
    let mut stat = std::fs::File::open(format!("/proc/{}/stat", child.id())).unwrap();
    child.kill().unwrap();
    child.wait().unwrap();
    let mut buf = Vec::new();
    let err = stat
        .read_to_end(&mut buf)
        .expect_err("reading a reaped child's open stat must fail");
    assert_eq!(err.raw_os_error(), Some(ESRCH), "{err}");
    assert!(stat_read_means_gone(&err), "{err}");
    wait_for_death(child.id(), false);
}

fn init_lines() -> Vec<String> {
    vec![
        request(
            1,
            "initialize",
            json!({ "protocolVersion": "2025-06-18", "capabilities": {},
                    "clientInfo": { "name": "test", "version": "0" } }),
        ),
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }).to_string(),
    ]
}

fn tool_body(reply: &Value) -> (Value, bool) {
    let text = reply["result"]["content"][0]["text"].as_str().unwrap();
    (
        serde_json::from_str(text).unwrap(),
        reply["result"]["isError"].as_bool().unwrap(),
    )
}

#[tokio::test]
async fn a_bridged_batch_draws_an_error_reply() {
    let home = tempfile::tempdir().unwrap();
    let config = daemon(home.path()).await;
    let batch = json!([{ "jsonrpc": "2.0", "id": 1, "method": "ping" }]).to_string();
    let replies = run(home.path(), &config, &[batch]).await;
    assert_eq!(replies.len(), 1, "{replies:?}");
    assert_eq!(replies[0]["error"]["code"], -32600, "{}", replies[0]);
}

#[tokio::test]
async fn a_bridged_client_gets_a_session_of_its_own() {
    let home = tempfile::tempdir().unwrap();
    let config = daemon(home.path()).await;
    let init = request(
        1,
        "initialize",
        json!({ "protocolVersion": "2025-06-18", "capabilities": {},
                "clientInfo": { "name": "test", "version": "0" } }),
    );
    let initialized =
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }).to_string();
    let replies = run(
        home.path(),
        &config,
        &[
            init.clone(),
            initialized.clone(),
            request(2, "tools/list", json!({})),
            call(
                3,
                "attach",
                json!({ "brains": ["notes"], "create": true, "write": "notes",
                        "description": "bridge test notes" }),
            ),
            // No `brain`: lands only if the session's write target carried.
            call(
                4,
                "learn",
                json!({ "title": "bridge carries the session", "kind": "fact",
                        "body": "the stdio bridge keeps the daemon-assigned session" }),
            ),
            "not json".into(),
        ],
    )
    .await;
    let ids: Vec<&Value> = replies.iter().map(|r| &r["id"]).collect();
    assert_eq!(
        ids,
        [&json!(1), &json!(2), &json!(3), &json!(4), &Value::Null]
    );
    assert_eq!(replies[0]["result"]["serverInfo"]["name"], "braind");
    assert!(replies[1]["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["name"] == "think"));
    assert!(!tool_body(&replies[2]).1, "attach: {}", replies[2]);
    assert!(!tool_body(&replies[3]).1, "learn: {}", replies[3]);
    assert_eq!(replies[4]["error"]["code"], -32700);

    // A second bridge is a second session: no write target, so the same
    // learn is refused.
    let replies = run(
        home.path(),
        &config,
        &[
            init,
            initialized,
            call(
                2,
                "learn",
                json!({ "title": "other", "kind": "fact", "body": "x" }),
            ),
        ],
    )
    .await;
    let (body, is_error) = tool_body(&replies[1]);
    assert!(is_error, "a fresh session has no write target: {body}");
}

#[tokio::test]
async fn a_down_daemon_is_an_error_reply_not_a_hang() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join("token"), TOKEN).unwrap();
    let mut config = Config::default();
    // A port nothing listens on: bind one, then let it go.
    config.daemon.port = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    config.daemon.bind = "127.0.0.1".into();
    let replies = run(
        home.path(),
        &config,
        &[
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }).to_string(),
            request(7, "tools/list", json!({})),
        ],
    )
    .await;
    assert_eq!(replies.len(), 1, "the notification gets no reply");
    assert_eq!(replies[0]["id"], 7);
    let msg = replies[0]["error"]["message"].as_str().unwrap();
    assert!(msg.contains("cannot reach the daemon"), "{msg}");
}

/// Inject a retained-but-expired registered session (backdated
/// heartbeat + state write, past the 24h TTL) BEFORE the daemon
/// opens: its old scope names `notes` as attachment + write target.
fn seed_expired(home: &Path, session_id: &str) {
    let old = chrono::Utc::now() - chrono::Duration::hours(25);
    let reg = Registry::open(&home.join("registry.sqlite")).unwrap();
    reg.register(
        &RegisterAgent {
            session_id: session_id.into(),
            harness: Some("muse-test".into()),
            ..Default::default()
        },
        old,
    )
    .unwrap();
    reg.upsert_state(&SessionState {
        session_id: session_id.into(),
        attachments: vec![AttachmentState {
            spec: NameSpec::parse("notes").unwrap(),
            window: None,
        }],
        write_target: Some(BrainName::parse("notes").unwrap()),
        subscriptions: vec!["bus/".into()],
        cursor_blob: Some(vec![9, 8, 7]),
        updated_at: old,
    })
    .unwrap();
}

// T4b (item 31) connect parity: a bridge resuming an expired
// session gets the same loud stderr signal as the shim when its
// registration (agent attach) ack reports `restored: expired` —
// via the McpClient registration call — and its first bare learn
// is refused `no write target` instead of landing in the old brain.
#[tokio::test]
async fn expired_resumed_connect_is_loud_and_bare_learn_refused() {
    let home = tempfile::tempdir().unwrap();
    seed_expired(home.path(), "sess-expired-connect");
    let config = daemon(home.path()).await;
    let mut client = McpClient::for_home(home.path(), &config).unwrap();
    client.resume_session("sess-expired-connect".into());
    let mut lines = init_lines();
    // The registration call: an agent-only attach.
    lines.push(call(
        2,
        "attach",
        json!({ "agent": { "harness": "muse-test" } }),
    ));
    lines.push(call(
        3,
        "learn",
        json!({ "title": "must not land", "kind": "fact", "body": "x" }),
    ));
    let input = lines.join("\n") + "\n";
    let mut out = Vec::new();
    bridge(&mut client, input.as_bytes(), &mut out)
        .await
        .unwrap();
    let replies: Vec<Value> = String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let (ack, ack_err) = tool_body(&replies[1]);
    assert!(!ack_err, "registration ack: {ack}");
    assert_eq!(ack["agent"]["restored"], "expired", "{ack}");
    assert_eq!(ack["write"], Value::Null, "no fabricated target: {ack}");
    assert!(ack["agent"]["notice"].as_str().is_some(), "{ack}");
    let notices = client.expired_notices();
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(
        notices[0].contains("sess-expired-connect"),
        "{}",
        notices[0]
    );
    assert!(notices[0].contains("expired"), "{}", notices[0]);
    assert!(notices[0].contains("re-attach required"), "{}", notices[0]);
    let (body, is_error) = tool_body(&replies[2]);
    assert!(is_error, "bare learn must be refused: {body}");
    assert!(
        body["error"].as_str().unwrap().contains("no write target"),
        "{body}"
    );
}

// Item 20/R4: two REAL `braind connect` processes under ONE parent
// stub with DISTINCT slots restore their OWN write targets across
// kill+relaunch — relaunch key = (parent pid, parent start, slot),
// no daemon session ids injected anywhere by the test.
#[tokio::test(flavor = "multi_thread")]
async fn distinct_slots_under_one_parent_restore_their_own_targets() {
    let home = tempfile::tempdir().unwrap();
    let config = daemon(home.path()).await;
    write_config_file(home.path(), &config);
    let mut stub = ParentStub::start(home.path());

    let attach_and_learn = |b: &mut BridgeProc, brain: &str, title: &str| {
        let mut lines = init_lines();
        lines.push(call(
            2,
            "attach",
            json!({ "brains": [brain], "create": true, "write": brain,
                    "description": format!("{brain} test brain") }),
        ));
        lines.push(call(
            3,
            "learn",
            json!({ "title": title, "kind": "fact", "body": "pre-kill write" }),
        ));
        let replies = b.exchange(&lines);
        assert_eq!(replies[0]["result"]["serverInfo"]["name"], "braind");
        assert!(!tool_body(&replies[1]).1, "attach: {}", replies[1]);
        let (body, err) = tool_body(&replies[2]);
        assert!(!err, "learn: {body}");
        assert!(
            body.to_string().contains(brain),
            "ack names {brain}: {body}"
        );
    };

    let mut a = stub.launch("alpha");
    attach_and_learn(&mut a, "notes-a", "alpha before kill");
    let mut b = stub.launch("beta");
    attach_and_learn(&mut b, "notes-b", "beta before kill");
    a.kill(&mut stub);
    b.kill(&mut stub);

    // Relaunch under the SAME parent stub, same slots: a bare learn
    // (no `brain`) lands only if that slot's own session resumed.
    let bare_learn = |b: &mut BridgeProc, title: &str| -> (Value, bool) {
        let mut lines = init_lines();
        lines.push(call(
            2,
            "learn",
            json!({ "title": title, "kind": "fact", "body": "post-relaunch write" }),
        ));
        let replies = b.exchange(&lines);
        tool_body(&replies[1])
    };
    let mut a2 = stub.launch("alpha");
    let (body, err) = bare_learn(&mut a2, "alpha after relaunch");
    assert!(!err, "alpha relaunch must restore its target: {body}");
    assert!(
        body.to_string().contains("notes-a"),
        "alpha resumed into notes-a, not cross-restored: {body}"
    );
    let mut b2 = stub.launch("beta");
    let (body, err) = bare_learn(&mut b2, "beta after relaunch");
    assert!(!err, "beta relaunch must restore its target: {body}");
    assert!(
        body.to_string().contains("notes-b"),
        "beta resumed into notes-b, not cross-restored: {body}"
    );
    a2.kill(&mut stub);
    b2.kill(&mut stub);
    let _ = stub.child.kill();
}

// Item 20/R4: ONE live bridge per key. A second LIVE claim on the
// same (parent, slot) starts FRESH LOUDLY — never a cross-restore —
// and never overwrites the first bridge's stored session.
#[tokio::test(flavor = "multi_thread")]
async fn same_slot_second_live_bridge_starts_fresh_loudly() {
    let home = tempfile::tempdir().unwrap();
    let config = daemon(home.path()).await;
    write_config_file(home.path(), &config);
    let mut stub = ParentStub::start(home.path());

    let mut a = stub.launch("dup");
    let mut lines = init_lines();
    lines.push(call(
        2,
        "attach",
        json!({ "brains": ["notes-dup"], "create": true, "write": "notes-dup",
                "description": "dup test brain" }),
    ));
    let replies = a.exchange(&lines);
    assert!(!tool_body(&replies[1]).1, "attach: {}", replies[1]);

    // Second live bridge, same slot: fresh loudly, no write target.
    let mut b = stub.launch("dup");
    let mut lines = init_lines();
    lines.push(call(
        2,
        "learn",
        json!({ "title": "collision write", "kind": "fact", "body": "x" }),
    ));
    let replies = b.exchange(&lines);
    let (body, err) = tool_body(&replies[1]);
    assert!(err, "collision bridge must NOT inherit the target: {body}");
    let stderr = b.stderr();
    assert!(
        stderr.contains("fresh") && stderr.contains("dup"),
        "collision must be LOUD on stderr naming the slot: {stderr:?}"
    );

    // The first bridge is untouched and still owns its target.
    let replies = a.exchange(&[call(
        9,
        "learn",
        json!({ "title": "owner still writes", "kind": "fact", "body": "x" }),
    )]);
    let (body, err) = tool_body(&replies[0]);
    assert!(!err, "original bridge keeps its session: {body}");
    b.kill(&mut stub);
    a.kill(&mut stub);

    // After both die, relaunch resumes the ORIGINAL session (the
    // collision bridge never overwrote the stored claim).
    let mut c = stub.launch("dup");
    let mut lines = init_lines();
    lines.push(call(
        2,
        "learn",
        json!({ "title": "resumed owner writes", "kind": "fact", "body": "x" }),
    ));
    let replies = c.exchange(&lines);
    let (body, err) = tool_body(&replies[1]);
    assert!(!err, "relaunch resumes the original session: {body}");
    assert!(body.to_string().contains("notes-dup"), "{body}");
    c.kill(&mut stub);
    let _ = stub.child.kill();
}

// Item 20/R4: a malformed claim store refuses a relaunch LOUDLY and
// is preserved — claiming fresh would let initialize overwrite the
// only local reference to the previous (recoverable) session.
#[tokio::test(flavor = "multi_thread")]
async fn malformed_claim_store_refuses_relaunch_loudly_and_is_preserved() {
    let home = tempfile::tempdir().unwrap();
    let config = daemon(home.path()).await;
    write_config_file(home.path(), &config);
    let mut stub = ParentStub::start(home.path());

    let mut a = stub.launch("fragile");
    let replies = a.exchange(&init_lines());
    assert_eq!(replies[0]["result"]["serverInfo"]["name"], "braind");
    a.kill(&mut stub);

    let connect = home.path().join("connect");
    let stores: Vec<_> = std::fs::read_dir(&connect)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "session"))
        .collect();
    assert_eq!(stores.len(), 1, "one stored session in {connect:?}");

    // Every malformed store — including valid UTF-8 the session-id
    // wire format cannot carry (675e turn-2: a non-ASCII letter, an
    // embedded control byte) — refuses the relaunch at claim time
    // naming the store; it never fresh-claims over the mapping.
    for bad in ["two tokens\n", "sess-é\n", "sess-\u{1}x\n"] {
        std::fs::write(&stores[0], bad).unwrap();
        let mut b = stub.launch("fragile");
        wait_for("loud store refusal", || {
            b.stderr().contains("session store").then_some(())
        });
        wait_for_death(b.pid, true);
        stub.reap(b.pid);
        wait_for_death(b.pid, false);
        b.writer.take();
        assert_eq!(
            std::fs::read_to_string(&stores[0]).unwrap(),
            bad,
            "the malformed store is preserved untouched"
        );
    }
    let _ = stub.child.kill();
}
