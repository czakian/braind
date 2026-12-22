//! Real-shim G1 (plan/braind-next item 32, epic 7 gate): complete
//! MCP-edge transcripts through the REAL `braind shim` process vs the
//! REAL legacy edge (`braind connect` -> `/mcp`), one scripted
//! sequence, one daemon home path recreated fresh per edge. The
//! daemon is an
//! in-process `AppState` serving BOTH `mcp::router` and
//! `grpc::serve_with` at frame budget 512 (pattern
//! tests/grpc_g1.rs); each edge process is spawned from the built
//! binary with `BRAIND_HOME` pointing at a home whose `config.toml`
//! the test wrote with the listeners' ephemeral ports.
//!
//! The gate: per-line equality of the two reply transcripts after
//! DECLARED normalization only, plus `content[0].text` byte-equality
//! (after the same normalization) on every `tools/call`.
//!
//! DECLARED NORMALIZATION (the whole list — nothing else):
//!   * ULIDs: session ids, ULID entity/record ids (refs, version_id),
//!     and the daemon-assigned `agent_id` are all ULID-shaped; every
//!     26-char Crockford run becomes `<ULID>`.
//!   * Timestamps: every RFC 3339 datetime becomes `<TS>`.
//!   * Down-daemon test only: the configured address substring
//!     (`http://127.0.0.1:<port>` for the shim, `127.0.0.1:<port>`
//!     for connect) becomes `<ADDR>`; the whole JSON-RPC reply must
//!     then be identical (transport diagnostics go to stderr).
//!
//! Any other divergence is a T2a/T2b bug to file back — never a new
//! normalization entry. Resume/restart transcripts are out (T4c);
//! passing this gate is the precondition item 12 cites.
#![cfg(feature = "grpc")]

use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use brain_embed::hash_embed::HashEmbedder;
use brain_store::BraindHome;
use braind::config::Config;
use braind::grpc::serve_with;
use braind::state::AppState;
use braind::tools;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

const BUDGET: usize = 512;
const TOKEN: &str = "shim-g1-token";
const RECV_TIMEOUT: Duration = Duration::from_secs(60);

// ── declared normalization ──────────────────────────────────────────

fn is_ulid_char(c: char) -> bool {
    matches!(c, '0'..='9' | 'A'..='H' | 'J' | 'K' | 'M' | 'N' | 'P'..='T' | 'V'..='Z')
}

/// If an RFC 3339 datetime starts at `i`, its end offset.
fn timestamp_end(chars: &[char], i: usize) -> Option<usize> {
    let digit = |j: usize| chars.get(j).is_some_and(|c| c.is_ascii_digit());
    let at = |j: usize, c: char| chars.get(j) == Some(&c);
    if !(digit(i)
        && digit(i + 1)
        && digit(i + 2)
        && digit(i + 3)
        && at(i + 4, '-')
        && digit(i + 5)
        && digit(i + 6)
        && at(i + 7, '-')
        && digit(i + 8)
        && digit(i + 9)
        && at(i + 10, 'T')
        && digit(i + 11)
        && digit(i + 12)
        && at(i + 13, ':')
        && digit(i + 14)
        && digit(i + 15)
        && at(i + 16, ':')
        && digit(i + 17)
        && digit(i + 18))
    {
        return None;
    }
    let mut end = i + 19;
    if at(end, '.') {
        end += 1;
        while digit(end) {
            end += 1;
        }
    }
    if at(end, 'Z') {
        return Some(end + 1);
    }
    if (at(end, '+') || at(end, '-'))
        && digit(end + 1)
        && digit(end + 2)
        && at(end + 3, ':')
        && digit(end + 4)
        && digit(end + 5)
    {
        return Some(end + 6);
    }
    None
}

/// The declared normalization, and nothing else (see module docs).
fn normalize(line: &str) -> String {
    let chars: Vec<char> = line.chars().collect();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;
    while i < chars.len() {
        if let Some(end) = timestamp_end(&chars, i) {
            out.push_str("<TS>");
            i = end;
            continue;
        }
        if is_ulid_char(chars[i]) {
            let mut j = i;
            while j < chars.len() && is_ulid_char(chars[j]) {
                j += 1;
            }
            if j - i == 26 {
                out.push_str("<ULID>");
            } else {
                out.extend(&chars[i..j]);
            }
            i = j;
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

#[test]
fn normalization_covers_only_the_declared_list() {
    let line = r#"{"ref":"plan/deep/x:01M8D1HCVKJ5M4KE8AH5HGRMX9","at":"2026-11-27T08:58:18.203034167+00:00","agent_id":"01M8D1HCVKJ5M4KE8AH5HGRMX8","plain":"2025-06-18 SHORT"}"#;
    assert_eq!(
        normalize(line),
        r#"{"ref":"plan/deep/x:<ULID>","at":"<TS>","agent_id":"<ULID>","plain":"2025-06-18 SHORT"}"#
    );
}

// ── edge process driver ─────────────────────────────────────────────

struct EdgeProc {
    child: Child,
    stdin: ChildStdin,
    lines: Lines<BufReader<ChildStdout>>,
    stderr: Arc<Mutex<Vec<u8>>>,
    kind: &'static str,
}

fn spawn_edge(kind: &'static str, home: &Path, slot: &str) -> EdgeProc {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_braind"));
    cmd.arg(kind)
        .env("BRAIND_HOME", home)
        .env("BRAIND_CONNECT_SLOT", slot)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    // Identical registration-label environment on both edges: none.
    for var in [
        "BRAIND_SHIM_HARNESS",
        "BRAIND_SHIM_MODEL",
        "BRAIND_SHIM_HARNESS_SESSION",
        "BRAIND_SHIM_PERSONA",
        "BRAIND_SHIM_CWD",
    ] {
        cmd.env_remove(var);
    }
    let mut child = cmd
        .spawn()
        .unwrap_or_else(|e| panic!("spawn braind {kind}: {e}"));
    let stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let mut err = child.stderr.take().unwrap();
    let stderr = Arc::new(Mutex::new(Vec::new()));
    let sink = stderr.clone();
    tokio::spawn(async move {
        let mut buf = Vec::new();
        let _ = err.read_to_end(&mut buf).await;
        *sink.lock().unwrap() = buf;
    });
    EdgeProc {
        child,
        stdin,
        lines: BufReader::new(stdout).lines(),
        stderr,
        kind,
    }
}

impl EdgeProc {
    fn stderr_text(&self) -> String {
        String::from_utf8_lossy(&self.stderr.lock().unwrap()).into_owned()
    }

    async fn send(&mut self, line: &str) {
        self.stdin
            .write_all(format!("{line}\n").as_bytes())
            .await
            .unwrap_or_else(|e| {
                panic!(
                    "{}: write stdin: {e}\nstderr: {}",
                    self.kind,
                    self.stderr_text()
                )
            });
        self.stdin.flush().await.unwrap();
    }

    async fn recv(&mut self) -> String {
        match tokio::time::timeout(RECV_TIMEOUT, self.lines.next_line()).await {
            Ok(Ok(Some(line))) => line,
            other => panic!(
                "{}: expected a reply line, got {other:?}\nstderr: {}",
                self.kind,
                self.stderr_text()
            ),
        }
    }

    /// Send one request line, record the raw reply line, return it parsed.
    async fn exchange(&mut self, replies: &mut Vec<String>, line: String) -> Value {
        self.send(&line).await;
        let reply = self.recv().await;
        let parsed: Value = serde_json::from_str(&reply)
            .unwrap_or_else(|e| panic!("{}: reply is not JSON ({e}): {reply}", self.kind));
        replies.push(reply);
        parsed
    }

    async fn finish(mut self) {
        let kind = self.kind;
        let stderr = self.stderr.clone();
        drop(self.stdin);
        let status = tokio::time::timeout(Duration::from_secs(30), self.child.wait())
            .await
            .unwrap_or_else(|_| panic!("{kind}: did not exit on stdin EOF"))
            .unwrap();
        assert!(
            status.success(),
            "{kind}: exit {status}\nstderr: {}",
            String::from_utf8_lossy(&stderr.lock().unwrap())
        );
    }
}

fn request(id: u64, method: &str, params: Value) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }).to_string()
}

fn call(id: u64, tool: &str, args: Value) -> String {
    request(id, "tools/call", json!({ "name": tool, "arguments": args }))
}

fn init(id: u64) -> String {
    request(
        id,
        "initialize",
        json!({ "protocolVersion": "2025-06-18", "capabilities": {},
                "clientInfo": { "name": "shim-g1", "version": "0" } }),
    )
}

fn tool_text<'a>(reply: &'a Value, ctx: &str) -> &'a str {
    reply["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("{ctx}: no content[0].text in {reply}"))
}

fn ok_body(reply: &Value, ctx: &str) -> Value {
    assert_eq!(reply["result"]["isError"], false, "{ctx}: {reply}");
    serde_json::from_str(tool_text(reply, ctx))
        .unwrap_or_else(|e| panic!("{ctx}: content text not JSON ({e}): {reply}"))
}

fn err_body(reply: &Value, ctx: &str) -> Value {
    assert_eq!(reply["result"]["isError"], true, "{ctx}: {reply}");
    serde_json::from_str(tool_text(reply, ctx))
        .unwrap_or_else(|e| panic!("{ctx}: content text not JSON ({e}): {reply}"))
}

// ── daemon home fixture ─────────────────────────────────────────────

fn host_config() -> Config {
    let mut config = Config::default();
    config.origin.user = Some("tester".into());
    config.origin.host = Some("testhost".into());
    config
}

fn open_state(home: &Path, config: Config) -> Arc<AppState> {
    let e = Arc::new(HashEmbedder::new(64));
    AppState::open(BraindHome::new(home), config, e.clone(), e).unwrap()
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let dst = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &dst);
        } else {
            std::fs::copy(entry.path(), &dst).unwrap();
        }
    }
}

/// The imported foreign-origin fixture: a partition created under
/// origin `other/elsewhere` on a sender home, copied into this home
/// at its origin-qualified path `other/elsewhere/imported` — the
/// script then resolves it through the catalog by that canonical
/// (catalog-origin) name.
#[cfg(feature = "grpc")]
async fn seed_foreign_partition(target_home: &Path) {
    let sender = tempfile::tempdir().unwrap();
    let mut config = Config::default();
    config.origin.user = Some("other".into());
    config.origin.host = Some("elsewhere".into());
    let state = open_state(sender.path(), config);
    let s = "foreign-sender";
    tools::dispatch(
        &state,
        s,
        "attach",
        json!({ "brains": ["imported"], "create": true, "write": "imported",
                "description": "imported foreign fixture" }),
    )
    .await
    .expect("sender attach");
    tools::dispatch(
        &state,
        s,
        "learn",
        json!({ "title": "foreign fact", "kind": "fact",
                "body": "learned on other@elsewhere before the copy" }),
    )
    .await
    .expect("sender learn");
    drop(state);
    copy_dir(
        &sender.path().join("brains/imported"),
        &target_home.join("brains/other/elsewhere/imported"),
    );
}

/// Write `config.toml` + `token` naming the two ephemeral ports.
fn write_home_files(home: &Path, daemon_port: u16, grpc_port: u16) {
    std::fs::create_dir_all(home).unwrap();
    std::fs::write(
        home.join("config.toml"),
        format!(
            "[daemon]\nbind = \"127.0.0.1\"\nport = {daemon_port}\n\n\
             [origin]\nuser = \"tester\"\nhost = \"testhost\"\n\n\
             [grpc]\nbind = \"127.0.0.1\"\nport = {grpc_port}\n"
        ),
    )
    .unwrap();
    std::fs::write(home.join("token"), format!("{TOKEN}\n")).unwrap();
}

/// One in-process daemon: BOTH front-ends over one AppState on
/// listeners the caller already bound (their ports are in the
/// written config the edge processes read). Returns the state and
/// the two server tasks (abort them to release the home).
async fn serve_both(home: &Path) -> (Arc<AppState>, Vec<tokio::task::JoinHandle<()>>) {
    let http_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let http_addr = http_listener.local_addr().unwrap();
    let grpc_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let grpc_addr = grpc_listener.local_addr().unwrap();
    write_home_files(home, http_addr.port(), grpc_addr.port());
    let state = open_state(home, host_config());
    let router = braind::mcp::router(state.clone(), TOKEN.to_string());
    let http_task = tokio::spawn(async move {
        let _ = axum::serve(http_listener, router).await;
    });
    let grpc_state = state.clone();
    let grpc_task = tokio::spawn(async move {
        let _ = serve_with(grpc_state, grpc_listener, BUDGET).await;
    });
    (state, vec![http_task, grpc_task])
}

// ── the scripted sequence (identical lines to both edges) ───────────

async fn run_main_script(p: &mut EdgeProc, replies: &mut Vec<String>) {
    let kind = p.kind;
    let mut id = 0u64;
    let mut next = || {
        id += 1;
        id
    };

    let r = p.exchange(replies, init(next())).await;
    assert_eq!(
        r["result"]["protocolVersion"], "2025-06-18",
        "{kind} initialize"
    );
    // A notification: no reply on either edge.
    p.send(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }).to_string())
        .await;
    let r = p
        .exchange(replies, request(next(), "tools/list", json!({})))
        .await;
    assert_eq!(
        r["result"]["tools"].as_array().unwrap().len(),
        14,
        "{kind} tools/list"
    );

    // attach create+write: a >=3-segment nested name AND the
    // imported foreign-origin partition by its canonical name.
    let r = p
        .exchange(
            replies,
            call(
                next(),
                "attach",
                json!({ "brains": ["plan/deep/x", "other/elsewhere/imported"],
                        "create": true, "write": "plan/deep/x",
                        "description": "g1 deep notes" }),
            ),
        )
        .await;
    let ack = ok_body(&r, "attach");
    assert_eq!(
        ack["attached"],
        json!(["plan/deep/x", "other/elsewhere/imported"]),
        "{kind} attach ack: {ack}"
    );
    assert_eq!(ack["write"], "plan/deep/x", "{kind} attach ack: {ack}");

    // Oversized learn: quote + U+0001 5000-char (kind source,
    // cap-exempt like grpc_g1's fixture), landing via the write target.
    let body_text = format!("he said \"hi\" {} — café", "\u{0001}".repeat(5000));
    let r = p
        .exchange(
            replies,
            call(
                next(),
                "learn",
                json!({ "title": "quote fixture", "kind": "source", "body": body_text }),
            ),
        )
        .await;
    let learned = ok_body(&r, "learn");
    let learned_ref = learned["ref"]
        .as_str()
        .unwrap_or_else(|| panic!("{kind} learn ref: {learned}"))
        .to_string();
    assert!(
        learned_ref.starts_with("plan/deep/x:"),
        "{kind}: {learned_ref}"
    );

    // think record — the oversized reply the text byte-compare covers.
    let r = p
        .exchange(
            replies,
            call(
                next(),
                "think",
                json!({ "ref": learned_ref.clone(), "view": "record" }),
            ),
        )
        .await;
    let rec = ok_body(&r, "think record");
    assert!(
        tool_text(&r, "think record").len() > BUDGET,
        "{kind}: think reply must be oversized against the frame budget"
    );
    assert_eq!(rec["body"], body_text.as_str(), "{kind} think record body");

    // relearn.
    let r = p
        .exchange(
            replies,
            call(
                next(),
                "relearn",
                json!({ "ref": learned_ref.clone(),
                        "changes": { "body": "second \"version\" \u{0001}" },
                        "reason": "g1 update" }),
            ),
        )
        .await;
    assert_eq!(ok_body(&r, "relearn")["rev"], 2, "{kind} relearn");

    // plan add x60, then the huge list.
    for i in 0..60 {
        let r = p
            .exchange(
                replies,
                call(
                    next(),
                    "plan",
                    json!({ "brain": "plan/deep/x", "op": "add", "item_type": "task",
                            "title": format!("fixture item {i:03} \"quoted\""),
                            "description": format!("payload {i} \u{0001} {}", "x".repeat(120)) }),
                ),
            )
            .await;
        assert_eq!(ok_body(&r, "plan add")["id"], i + 1, "{kind} plan add {i}");
    }
    let r = p
        .exchange(
            replies,
            call(
                next(),
                "plan",
                json!({ "brain": "plan/deep/x", "op": "list" }),
            ),
        )
        .await;
    let listed = ok_body(&r, "plan list");
    assert!(
        tool_text(&r, "plan list").len() > 8192,
        "{kind}: plan list must be oversized"
    );
    assert_eq!(
        listed["items"].as_array().map(|a| a.len()),
        Some(60),
        "{kind} plan list: {} items absent/other",
        listed["items"].as_array().map(|a| a.len()).unwrap_or(0)
    );

    // state declare / put / get.
    let r = p
        .exchange(
            replies,
            call(
                next(),
                "state",
                json!({ "brain": "plan/deep/x", "op": "declare", "collection": "decisions",
                        "schema": { "fields": [
                            { "name": "title", "kind": "string", "required": true, "project": true },
                            { "name": "status", "kind": "string", "indexed": true }] },
                        "description": "g1 decisions" }),
            ),
        )
        .await;
    ok_body(&r, "state declare");
    let r = p
        .exchange(
            replies,
            call(
                next(),
                "state",
                json!({ "brain": "plan/deep/x", "op": "put", "collection": "decisions",
                        "key": "adr-1",
                        "body": { "title": "stream everything", "status": "open" } }),
            ),
        )
        .await;
    ok_body(&r, "state put");
    let r = p
        .exchange(
            replies,
            call(
                next(),
                "state",
                json!({ "brain": "plan/deep/x", "op": "get", "collection": "decisions",
                        "key": "adr-1" }),
            ),
        )
        .await;
    assert_eq!(
        ok_body(&r, "state get")["body"]["title"],
        "stream everything",
        "{kind} state get"
    );

    // query + discover.
    let r = p
        .exchange(
            replies,
            call(
                next(),
                "query",
                json!({ "brain": "plan/deep/x", "sql": "SELECT COUNT(*) AS n FROM items" }),
            ),
        )
        .await;
    assert_eq!(ok_body(&r, "query")["rows"][0][0], 60, "{kind} query");
    let r = p
        .exchange(replies, call(next(), "discover", json!({})))
        .await;
    let discover = ok_body(&r, "discover");
    let foreign = discover["brains"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["name"] == "other/elsewhere/imported")
        .unwrap_or_else(|| panic!("{kind}: foreign fixture missing from discover: {discover}"));
    assert_eq!(
        foreign["canonical"], "other/elsewhere/imported",
        "{kind}: {foreign}"
    );
    assert_eq!(
        foreign["origin"],
        json!({ "user": "other", "host": "elsewhere" }),
        "{kind}"
    );
    assert_eq!(
        foreign["records"], 1,
        "{kind}: seeded foreign record: {foreign}"
    );

    // ── refusals (same session) ──
    // Unknown tool.
    let r = p.exchange(replies, call(next(), "wat", json!({}))).await;
    assert_eq!(
        err_body(&r, "unknown tool")["error"],
        "unknown tool \"wat\"",
        "{kind}"
    );
    // Unknown verb method (JSON-RPC error channel, not a tool result).
    let r = p
        .exchange(replies, request(next(), "bogus/method", json!({})))
        .await;
    assert_eq!(r["error"]["code"], -32601, "{kind}: {r}");
    // Bad JSON line.
    p.send("not json").await;
    let raw = p.recv().await;
    let r: Value = serde_json::from_str(&raw).unwrap();
    replies.push(raw);
    assert_eq!(r["id"], Value::Null, "{kind}: {r}");
    assert_eq!(r["error"]["code"], -32700, "{kind}: {r}");
    // delete wrong-confirm, then correct (scratch brain created first).
    let r = p
        .exchange(
            replies,
            call(
                next(),
                "attach",
                json!({ "brains": ["scratch"], "create": true }),
            ),
        )
        .await;
    ok_body(&r, "attach scratch");
    let r = p
        .exchange(
            replies,
            call(
                next(),
                "delete",
                json!({ "brain": "scratch", "confirm": "nope" }),
            ),
        )
        .await;
    err_body(&r, "delete wrong confirm");
    let r = p
        .exchange(
            replies,
            call(
                next(),
                "delete",
                json!({ "brain": "scratch", "confirm": "scratch" }),
            ),
        )
        .await;
    assert_eq!(ok_body(&r, "delete")["deleted"], "scratch", "{kind}");
    // forget an unknown ref.
    let unknown_ref = format!("plan/deep/x:01{}", "A".repeat(24));
    let r = p
        .exchange(
            replies,
            call(
                next(),
                "forget",
                json!({ "ref": unknown_ref, "reason": "g1 unknown ref" }),
            ),
        )
        .await;
    err_body(&r, "forget unknown ref");
    // attach an unknown brain without create.
    let r = p
        .exchange(
            replies,
            call(next(), "attach", json!({ "brains": ["nope/missing"] })),
        )
        .await;
    err_body(&r, "attach unknown brain");
}

/// A fresh second session (second edge process): a bare learn has
/// no write target and is refused. `connect` gets its freshness
/// from a distinct relaunch slot (a different conversation); the
/// shim always mints a fresh session — resume is out of this gate.
async fn run_second_session(kind: &'static str, home: &Path, replies: &mut Vec<String>) {
    let mut p = spawn_edge(kind, home, "g1-second");
    let r = p.exchange(replies, init(1)).await;
    assert_eq!(
        r["result"]["protocolVersion"], "2025-06-18",
        "{kind} second initialize"
    );
    let r = p
        .exchange(
            replies,
            call(
                2,
                "learn",
                json!({ "title": "no target", "kind": "fact", "body": "x" }),
            ),
        )
        .await;
    err_body(&r, "second-session learn without target");
    p.finish().await;
}

/// Run the whole script on one edge; the reply transcript (raw
/// lines, in order). Both edges run in the SAME home path with
/// FRESH contents ("one scripted daemon home", fresh per edge):
/// refusal text names absolute partition paths under the home, so
/// a different tempdir name per edge would diverge for a harness
/// reason, and home paths are NOT on the declared normalization
/// list. The edge's daemon tasks are aborted and its state dropped
/// before returning, so the next edge recreates the home cleanly.
async fn run_edge(kind: &'static str, home: &Path) -> Vec<String> {
    if home.exists() {
        std::fs::remove_dir_all(home).unwrap();
    }
    std::fs::create_dir_all(home).unwrap();
    seed_foreign_partition(home).await;
    let (state, tasks) = serve_both(home).await;
    let mut replies = Vec::new();
    let mut p = spawn_edge(kind, home, "g1-main");
    run_main_script(&mut p, &mut replies).await;
    p.finish().await;
    run_second_session(kind, home, &mut replies).await;
    for task in tasks {
        task.abort();
        let _ = task.await;
    }
    drop(state);
    replies
}

fn truncate(s: &str, n: usize) -> String {
    let mut out: String = s.chars().take(n).collect();
    if s.chars().count() > n {
        out.push('…');
    }
    out
}

/// The gate assertion: same number of reply lines; each pair equal
/// after declared normalization; and on every `tools/call` reply
/// the normalized `content[0].text` bytes equal too.
fn assert_transcripts_equal(shim: &[String], legacy: &[String]) {
    assert_eq!(
        shim.len(),
        legacy.len(),
        "transcript lengths differ (shim {} vs connect {})",
        shim.len(),
        legacy.len()
    );
    let mut tool_calls = 0usize;
    for (i, (s, l)) in shim.iter().zip(legacy).enumerate() {
        let (ns, nl) = (normalize(s), normalize(l));
        assert_eq!(
            ns,
            nl,
            "reply line {i} diverges after declared normalization\n shim:    {}\n connect: {}",
            truncate(&ns, 1500),
            truncate(&nl, 1500)
        );
        let sv: Value = serde_json::from_str(s).unwrap();
        let lv: Value = serde_json::from_str(l).unwrap();
        if let (Some(st), Some(lt)) = (
            sv.pointer("/result/content/0/text")
                .and_then(|v| v.as_str()),
            lv.pointer("/result/content/0/text")
                .and_then(|v| v.as_str()),
        ) {
            tool_calls += 1;
            assert_eq!(
                normalize(st).as_bytes(),
                normalize(lt).as_bytes(),
                "reply line {i}: content[0].text bytes diverge"
            );
            assert_eq!(
                sv["result"]["isError"], lv["result"]["isError"],
                "reply line {i}: isError diverges"
            );
        } else {
            assert_eq!(
                sv.pointer("/result/content/0/text").is_some(),
                lv.pointer("/result/content/0/text").is_some(),
                "reply line {i}: one edge returned a tool result, the other did not"
            );
        }
    }
    assert!(
        tool_calls > 70,
        "script sanity: {tool_calls} tools/call replies"
    );
}

/// THE GATE: full real-shim vs legacy-connect transcript equivalence
/// across success, oversized, and refusal fixtures. This passing is
/// the precondition plan/braind-next item 12 cites.
#[tokio::test]
async fn real_shim_vs_connect_full_transcripts_match() {
    let base = tempfile::tempdir().unwrap();
    let home = base.path().join("home");
    let shim = run_edge("shim", &home).await;
    let legacy = run_edge("connect", &home).await;
    assert_transcripts_equal(&shim, &legacy);
}

// ── down-daemon error shape ─────────────────────────────────────────

/// One `tools/call` request against a home whose configured ports
/// have nothing listening; returns the raw reply line and the
/// address substring that edge's message names.
async fn down_daemon_reply(kind: &'static str) -> (String, String) {
    let home = tempfile::tempdir().unwrap();
    let daemon_port = {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        l.local_addr().unwrap().port()
    };
    let grpc_port = {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        l.local_addr().unwrap().port()
    };
    write_home_files(home.path(), daemon_port, grpc_port);
    let addr = match kind {
        "shim" => format!("http://127.0.0.1:{grpc_port}"),
        _ => format!("127.0.0.1:{daemon_port}"),
    };
    let mut p = spawn_edge(kind, home.path(), "g1-down");
    p.send(&call(7, "think", json!({ "query": "x" }))).await;
    let reply = p.recv().await;
    p.finish().await;
    (reply, addr)
}

#[tokio::test]
async fn down_daemon_error_shape_matches() {
    let (shim_line, shim_addr) = down_daemon_reply("shim").await;
    let (legacy_line, legacy_addr) = down_daemon_reply("connect").await;
    let shim: Value = serde_json::from_str(&shim_line).unwrap();
    let legacy: Value = serde_json::from_str(&legacy_line).unwrap();
    // Shape: same JSON-RPC error envelope — channel, id, code.
    for (name, v) in [("shim", &shim), ("connect", &legacy)] {
        assert_eq!(v["jsonrpc"], "2.0", "{name}: {v}");
        assert_eq!(v["id"], 7, "{name}: {v}");
        assert_eq!(v["error"]["code"], -32000, "{name}: {v}");
        assert!(v.get("result").is_none(), "{name}: no result on error: {v}");
    }
    // The WHOLE caller-visible reply is equal after the ONE declared
    // normalization (each edge's own address becomes `<ADDR>`):
    // diagnostics that name the transport belong on stderr, never in
    // the JSON-RPC reply (plan/braind-next item 65, F10).
    let norm = |line: &str, addr: &str| normalize(&line.replace(addr, "<ADDR>"));
    let (sm, lm) = (
        norm(&shim_line, &shim_addr),
        norm(&legacy_line, &legacy_addr),
    );
    assert_eq!(
        sm, lm,
        "down-daemon replies must be identical after address normalization\n shim:    {sm}\n connect: {lm}"
    );
    assert!(
        lm.contains("cannot reach the daemon at <ADDR>") && lm.contains("is braind running?"),
        "{lm}"
    );
}

// ── drop-reply receipt replay (shim only) ───────────────────────────

mod flaky {
    use std::pin::Pin;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    use braind::grpc::pb::braind_server::Braind;
    use braind::grpc::{
        chunk_result, collect, connect, ClientFrame, ReplyChunk, ServerFrame, VerbRequest,
    };
    use tokio_stream::Stream;
    use tonic::{Request, Response, Status, Streaming};

    pub type ReplyStream = Pin<Box<dyn Stream<Item = Result<ReplyChunk, Status>> + Send>>;
    pub type FrameStream = Pin<Box<dyn Stream<Item = Result<ServerFrame, Status>> + Send>>;

    /// A forwarding gRPC front-end over the real daemon (the
    /// receipts.rs G4 fixture): the FIRST learn is drained to
    /// completion against the daemon — effect and receipt
    /// committed — and its stream is then dropped with a transport
    /// error, the lost-reply case the real shim must retry under
    /// the same request_id.
    pub struct Flaky {
        target: String,
        pub dropped: Arc<AtomicBool>,
    }

    impl Flaky {
        pub fn new(target: String) -> Self {
            Flaky {
                target,
                dropped: Arc::new(AtomicBool::new(false)),
            }
        }

        async fn forward(
            &self,
            verb: &str,
            request: Request<VerbRequest>,
        ) -> Result<Response<ReplyStream>, Status> {
            let inner = request.into_inner();
            let mut client = connect(&self.target)
                .await
                .map_err(|e| Status::unavailable(e.to_string()))?;
            let req = || Request::new(inner.clone());
            let resp = match verb {
                "attach" => client.attach(req()).await,
                "bus" => client.bus(req()).await,
                "detach" => client.detach(req()).await,
                "discover" => client.discover(req()).await,
                "delete" => client.delete(req()).await,
                "think" => client.think(req()).await,
                "learn" => client.learn(req()).await,
                "relearn" => client.relearn(req()).await,
                "forget" => client.forget(req()).await,
                "plan" => client.plan(req()).await,
                "state" => client.state(req()).await,
                "query" => client.query(req()).await,
                "decide" => client.decide(req()).await,
                "verify" => client.verify(req()).await,
                other => panic!("test bug: no {other}"),
            }?;
            let (bytes, terminal) = collect(resp.into_inner()).await?;
            if verb == "learn" && !self.dropped.swap(true, Ordering::SeqCst) {
                let dropped: Vec<Result<ReplyChunk, Status>> =
                    vec![Err(Status::unavailable("flaky fixture: stream dropped"))];
                return Ok(Response::new(
                    Box::pin(tokio_stream::iter(dropped)) as ReplyStream
                ));
            }
            let chunks = chunk_result(&bytes, 512, terminal.is_error, &terminal.request_id);
            Ok(Response::new(
                Box::pin(tokio_stream::iter(chunks.into_iter().map(Ok))) as ReplyStream,
            ))
        }
    }

    #[tonic::async_trait]
    impl Braind for Flaky {
        type AttachStream = ReplyStream;
        async fn attach(
            &self,
            request: Request<VerbRequest>,
        ) -> Result<Response<Self::AttachStream>, Status> {
            self.forward("attach", request).await
        }

        type BusStream = ReplyStream;
        async fn bus(
            &self,
            request: Request<VerbRequest>,
        ) -> Result<Response<Self::BusStream>, Status> {
            self.forward("bus", request).await
        }

        type DecideStream = ReplyStream;
        async fn decide(
            &self,
            request: Request<VerbRequest>,
        ) -> Result<Response<Self::DecideStream>, Status> {
            self.forward("decide", request).await
        }

        type VerifyStream = ReplyStream;
        async fn verify(
            &self,
            request: Request<VerbRequest>,
        ) -> Result<Response<Self::VerifyStream>, Status> {
            self.forward("verify", request).await
        }

        type DetachStream = ReplyStream;
        async fn detach(
            &self,
            request: Request<VerbRequest>,
        ) -> Result<Response<Self::DetachStream>, Status> {
            self.forward("detach", request).await
        }

        type DiscoverStream = ReplyStream;
        async fn discover(
            &self,
            request: Request<VerbRequest>,
        ) -> Result<Response<Self::DiscoverStream>, Status> {
            self.forward("discover", request).await
        }

        type DeleteStream = ReplyStream;
        async fn delete(
            &self,
            request: Request<VerbRequest>,
        ) -> Result<Response<Self::DeleteStream>, Status> {
            self.forward("delete", request).await
        }

        type ThinkStream = ReplyStream;
        async fn think(
            &self,
            request: Request<VerbRequest>,
        ) -> Result<Response<Self::ThinkStream>, Status> {
            self.forward("think", request).await
        }

        type LearnStream = ReplyStream;
        async fn learn(
            &self,
            request: Request<VerbRequest>,
        ) -> Result<Response<Self::LearnStream>, Status> {
            self.forward("learn", request).await
        }

        type RelearnStream = ReplyStream;
        async fn relearn(
            &self,
            request: Request<VerbRequest>,
        ) -> Result<Response<Self::RelearnStream>, Status> {
            self.forward("relearn", request).await
        }

        type ForgetStream = ReplyStream;
        async fn forget(
            &self,
            request: Request<VerbRequest>,
        ) -> Result<Response<Self::ForgetStream>, Status> {
            self.forward("forget", request).await
        }

        type PlanStream = ReplyStream;
        async fn plan(
            &self,
            request: Request<VerbRequest>,
        ) -> Result<Response<Self::PlanStream>, Status> {
            self.forward("plan", request).await
        }

        type StateStream = ReplyStream;
        async fn state(
            &self,
            request: Request<VerbRequest>,
        ) -> Result<Response<Self::StateStream>, Status> {
            self.forward("state", request).await
        }

        type QueryStream = ReplyStream;
        async fn query(
            &self,
            request: Request<VerbRequest>,
        ) -> Result<Response<Self::QueryStream>, Status> {
            self.forward("query", request).await
        }

        type SessionStream = FrameStream;
        async fn session(
            &self,
            _request: Request<Streaming<ClientFrame>>,
        ) -> Result<Response<Self::SessionStream>, Status> {
            Err(Status::unimplemented("flaky fixture has no session stream"))
        }
    }
}

/// Effect-count evidence: an independent same-title learn on the
/// same home refuses as a duplicate and names the very ref the
/// edge surfaced — exactly one record was created.
async fn assert_one_effect(state: &AppState, surfaced_ref: &str) {
    let s = "effect-check";
    tools::dispatch(
        state,
        s,
        "attach",
        json!({ "brains": ["notes"], "write": "notes" }),
    )
    .await
    .expect("effect-check attach");
    let dup = tools::dispatch(
        state,
        s,
        "learn",
        json!({ "title": "receipt replay fact", "kind": "fact", "body": "again" }),
    )
    .await;
    let err = dup.expect_err("an independent duplicate learn must refuse");
    assert!(
        err.to_string().contains(surfaced_ref),
        "duplicate refusal must name the surfaced ref {surfaced_ref}: {err}"
    );
}

/// Shim side: the real `braind shim` binary behind the flaky
/// front-end. Its first learn is committed by the daemon, the
/// reply stream is dropped mid-flight, and the shim's receipt
/// retry (same request_id) surfaces exactly one success.
async fn shim_drop_reply_one_effect() {
    use braind::grpc::pb::braind_server::BraindServer;

    let home = tempfile::tempdir().unwrap();
    let state = open_state(home.path(), host_config());
    // Real gRPC front-end.
    let grpc_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let grpc_addr = grpc_listener.local_addr().unwrap();
    let grpc_state = state.clone();
    tokio::spawn(async move {
        serve_with(grpc_state, grpc_listener, BUDGET).await.unwrap();
    });
    // Flaky front-end in front of it; the shim's config names THIS port.
    let flaky = flaky::Flaky::new(format!("http://{grpc_addr}"));
    let dropped = flaky.dropped.clone();
    let flaky_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let flaky_addr = flaky_listener.local_addr().unwrap();
    tokio::spawn(async move {
        tonic::transport::Server::builder()
            .add_service(BraindServer::new(flaky))
            .serve_with_incoming(tokio_stream::wrappers::TcpListenerStream::new(
                flaky_listener,
            ))
            .await
            .unwrap();
    });
    let dead_daemon_port = {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        l.local_addr().unwrap().port()
    };
    write_home_files(home.path(), dead_daemon_port, flaky_addr.port());

    let mut p = spawn_edge("shim", home.path(), "g1-receipt");
    let mut replies = Vec::new();
    let r = p
        .exchange(
            &mut replies,
            call(
                1,
                "attach",
                json!({ "brains": ["notes"], "create": true, "write": "notes" }),
            ),
        )
        .await;
    ok_body(&r, "flaky attach");
    let r = p
        .exchange(
            &mut replies,
            call(
                2,
                "learn",
                json!({ "title": "receipt replay fact", "kind": "fact",
                        "body": "one effect despite the dropped reply" }),
            ),
        )
        .await;
    p.finish().await;
    assert_eq!(
        replies.len(),
        2,
        "exactly one learn reply reached the harness"
    );
    assert!(
        dropped.load(std::sync::atomic::Ordering::SeqCst),
        "fixture must actually have dropped the first learn stream"
    );
    let learned = ok_body(&r, "flaky learn (retried)");
    let surfaced_ref = learned["ref"].as_str().unwrap().to_string();
    assert_one_effect(&state, &surfaced_ref).await;
}

/// Legacy side: the same attach + learn once over the real
/// `braind connect` -> `/mcp` edge — one learn, one effect.
async fn connect_single_learn_one_effect() {
    let home = tempfile::tempdir().unwrap();
    let (state, _tasks) = serve_both(home.path()).await;
    let mut p = spawn_edge("connect", home.path(), "g1-receipt");
    let mut replies = Vec::new();
    p.exchange(&mut replies, init(1)).await;
    let r = p
        .exchange(
            &mut replies,
            call(
                2,
                "attach",
                json!({ "brains": ["notes"], "create": true, "write": "notes" }),
            ),
        )
        .await;
    ok_body(&r, "legacy attach");
    let r = p
        .exchange(
            &mut replies,
            call(
                3,
                "learn",
                json!({ "title": "receipt replay fact", "kind": "fact",
                        "body": "one effect despite the dropped reply" }),
            ),
        )
        .await;
    p.finish().await;
    let learned = ok_body(&r, "legacy learn");
    let surfaced_ref = learned["ref"].as_str().unwrap().to_string();
    assert_one_effect(&state, &surfaced_ref).await;
}

/// Drop-reply receipt replay: the shim's learn killed mid-reply is
/// retried under its receipt and lands the SAME effect count (one)
/// as the legacy single learn.
#[tokio::test]
async fn drop_reply_receipt_replay_matches_legacy_effect_count() {
    shim_drop_reply_one_effect().await;
    connect_single_learn_one_effect().await;
}
