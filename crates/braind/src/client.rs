//! A minimal MCP client of the local daemon (DESIGN-v1 §12: the non-serve
//! subcommands run as ordinary MCP clients). Loopback HTTP/1.1, one
//! request per connection, bearer token from the home — enough for the
//! daemon's plain-JSON streamable-HTTP endpoint without a client stack.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::config::Config;

pub struct McpClient {
    addr: String,
    token: String,
    session: Option<String>,
    next_id: u64,
    /// A resumed session (R4) must not be replaced by the fresh id the
    /// daemon mints at `initialize` — continuity IS presenting the
    /// stored id on every later request.
    resumed: bool,
    /// The held relaunch claim (R4): its flock is the one-live-bridge
    /// exclusion and its store file is where a freshly assigned
    /// session id is persisted for the next relaunch. `None` for a
    /// plain client (corpus, in-process) and for a collision-fresh
    /// bridge, which must never overwrite the owner's stored session.
    claim: Option<SessionClaim>,
    /// A freshly assigned session whose relaunch mapping has not yet
    /// persisted: no work is acknowledged or accepted until the store
    /// write succeeds, and every later message retries it first.
    pending_persist: Option<String>,
    /// Loud expired-rebuild lines already printed to stderr (T4b),
    /// kept so callers and tests can observe the signal.
    expired_notices: Vec<String>,
    /// A resumed session's restore status has been sampled (item 65
    /// F7): taken once, before the first scope-dependent call.
    restore_sampled: bool,
}

/// The loud expired-rebuild line for an attach ack (T4b, item 31):
/// `Some` only when the ack's `agent.restored` is `expired` — the
/// daemon cleared the session's attach scope past the TTL, so the
/// client must re-attach (brains + write target) instead of
/// silently losing its write target. Shared by `braind connect`
/// (this client) and `braind shim` so both transports print the
/// same signal. Never fabricates a re-attach: it only names it.
pub fn expired_rebuild_notice(session_id: &str, ack: &Value) -> Option<String> {
    if ack.pointer("/agent/restored").and_then(|v| v.as_str()) != Some("expired") {
        return None;
    }
    Some(format!(
        "session {session_id} expired: its attach scope was cleared on the daemon — \
         re-attach required (brains + write target) before learning; nothing was \
         auto-reattached"
    ))
}

/// An `attach` tools/call that registers an agent: its ack carries
/// `agent.restored`, so it needs no separate restore probe.
fn is_agent_attach(msg: &Value) -> bool {
    msg.get("method").and_then(|m| m.as_str()) == Some("tools/call")
        && msg.pointer("/params/name").and_then(|n| n.as_str()) == Some("attach")
        && msg.pointer("/params/arguments/agent").is_some()
}

/// The frozen relaunch key (bus epic 1 / R4): (parent pid, parent
/// start time, slot). The slot is `BRAIND_CONNECT_SLOT`, set per
/// conversation by the registration wrapper, default `main`. One
/// LIVE bridge per key: a second live claim starts fresh loudly
/// rather than resuming. Trusted-local addressing only — this key is
/// continuity, never a credential (item 4 trusted-local supersede).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelaunchKey {
    pub parent_pid: u32,
    pub parent_start: String,
    /// The EXACT bytes of `BRAIND_CONNECT_SLOT` (or `main` when the
    /// variable is absent): never trimmed or lossily decoded, so two
    /// distinct explicit values can never select the same store.
    pub slot: Vec<u8>,
}

/// `(ppid, starttime)` from one `/proc/<pid>/stat` body: fields after
/// the parenthesized comm are state(3), ppid(4), …, starttime(22).
/// Parsed from BYTES after the final `)`: a comm can make the whole
/// record invalid UTF-8 while the numeric fields stay readable.
fn parse_proc_stat(bytes: &[u8]) -> Option<(u32, String)> {
    let close = bytes.iter().rposition(|&b| b == b')')?;
    let fields: Vec<&[u8]> = bytes[close + 1..]
        .split(|b: &u8| b.is_ascii_whitespace())
        .filter(|f| !f.is_empty())
        .collect();
    let ppid: u32 = std::str::from_utf8(fields.get(1)?).ok()?.parse().ok()?;
    let start = std::str::from_utf8(fields.get(19)?).ok()?;
    if start.is_empty() || !start.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((ppid, start.to_string()))
}

/// The slot identity: the exact environment bytes when the variable
/// is set (even empty or non-Unicode), `main` only when it is absent.
fn slot_from_env(value: Option<std::ffi::OsString>) -> Vec<u8> {
    use std::os::unix::ffi::OsStringExt as _;
    match value {
        None => b"main".to_vec(),
        Some(v) => v.into_vec(),
    }
}

impl RelaunchKey {
    pub fn new(parent_pid: u32, parent_start: impl Into<String>, slot: impl AsRef<[u8]>) -> Self {
        RelaunchKey {
            parent_pid,
            parent_start: parent_start.into(),
            slot: slot.as_ref().to_vec(),
        }
    }

    /// This process's key: its parent from `/proc/self/stat`, the
    /// parent's start time from `/proc/<ppid>/stat` (a recycled pid
    /// with a different start is a different conversation), and the
    /// slot env. `None` when either identity component is
    /// unavailable: the caller starts fresh WITHOUT the claim store,
    /// because a synthetic (0, "0") key would let unrelated parents
    /// resume each other's stored session.
    pub fn current() -> Option<Self> {
        Self::current_from(Path::new("/proc"), std::env::var_os("BRAIND_CONNECT_SLOT"))
    }

    fn current_from(proc_root: &Path, slot_env: Option<std::ffi::OsString>) -> Option<Self> {
        Self::current_with(|p| std::fs::read(proc_root.join(p)).ok(), slot_env)
    }

    fn current_with(
        mut read: impl FnMut(&str) -> Option<Vec<u8>>,
        slot_env: Option<std::ffi::OsString>,
    ) -> Option<Self> {
        let self_stat = read("self/stat")?;
        let (ppid, _) = parse_proc_stat(&self_stat)?;
        if ppid == 0 {
            return None;
        }
        let parent_stat = read(&format!("{ppid}/stat"))?;
        let (_, start) = parse_proc_stat(&parent_stat)?;
        // The ppid and the start just read must name the SAME
        // process (675e turn-2): if the parent died between the two
        // reads its pid can already be reused, and `start` would be
        // the replacement's — a key that resumes THAT parent's
        // session. A dead parent reparents this process at exit, so
        // re-sample self: any change (or an unreadable re-sample)
        // means the pair may be mixed, and there is no key.
        let self_stat = read("self/stat")?;
        let (ppid_now, _) = parse_proc_stat(&self_stat)?;
        if ppid_now != ppid {
            return None;
        }
        Some(RelaunchKey {
            parent_pid: ppid,
            parent_start: start,
            slot: slot_from_env(slot_env),
        })
    }

    fn file_stem(&self) -> String {
        let mut h = Sha256::new();
        h.update(self.parent_pid.to_string().as_bytes());
        h.update(b"\0");
        h.update(self.parent_start.as_bytes());
        h.update(b"\0");
        h.update(&self.slot);
        format!("{:x}", h.finalize())
    }
}

/// A held relaunch claim: the flock file stays open for the bridge's
/// lifetime (death releases it, so kill+relaunch can re-claim), and
/// `store` names the file holding the daemon-assigned session id.
pub struct SessionClaim {
    _lock: std::fs::File,
    store: PathBuf,
}

/// Whether `id` can ride the session-id wire format at all: MCP
/// session ids are visible ASCII (`0x21..=0x7E` — no space, no
/// controls, no DEL, nothing non-ASCII). Anything else is dropped
/// to an empty id by `HeaderValue::to_str` daemon-side, so a stored
/// id outside this set would pass a naive check yet be unusable on
/// every relaunch (675e turn-2).
fn is_wire_session_id(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|b| (0x21..=0x7e).contains(&b))
}

impl SessionClaim {
    /// Store `session` as this key's relaunch target (atomic rename).
    /// `pub(crate)`: the shim (T2c) persists its self-minted id through
    /// the same claim, so both transports share one store. A session
    /// id the wire cannot carry is refused here rather than written
    /// into a store every later relaunch would choke on.
    pub(crate) fn persist(&self, session: &str) -> std::io::Result<()> {
        if !is_wire_session_id(session) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("session id {session:?} is not visible ASCII"),
            ));
        }
        let tmp = self.store.with_extension("tmp");
        std::fs::write(&tmp, format!("{session}\n"))?;
        std::fs::rename(&tmp, &self.store)
    }
}

pub enum ClaimOutcome {
    /// First bridge for this key: no stored session yet.
    Fresh(SessionClaim),
    /// A previous bridge under this key stored a session: resume it.
    Resumed {
        session: String,
        claim: SessionClaim,
    },
    /// Another LIVE bridge holds this key: start fresh, and never
    /// touch the owner's stored session.
    Collision,
}

/// Claim `key` under `<home>/connect/`: try the key's flock; on
/// success return the stored session if a dead predecessor left one.
pub fn claim_session(home: &Path, key: &RelaunchKey) -> Result<ClaimOutcome, String> {
    let dir = home.join("connect");
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("connect claim dir {}: {e}", dir.display()))?;
    let stem = key.file_stem();
    let lock_path = dir.join(format!("{stem}.lock"));
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)
        .map_err(|e| format!("connect claim lock {}: {e}", lock_path.display()))?;
    match lock.try_lock() {
        Ok(()) => {}
        // Only contention is a live owner; a backend lock failure is
        // an error, never a false collision diagnosis.
        Err(std::fs::TryLockError::WouldBlock) => return Ok(ClaimOutcome::Collision),
        Err(std::fs::TryLockError::Error(e)) => {
            return Err(format!("connect claim lock {}: {e}", lock_path.display()))
        }
    }
    let store = dir.join(format!("{stem}.session"));
    // Only NotFound is an absent store. Any other read failure — or
    // content that is not exactly one session id — refuses loudly
    // and leaves the existing mapping untouched: claiming fresh here
    // would let the next initialize overwrite the only local
    // reference to a recoverable session.
    let stored = match std::fs::read_to_string(&store) {
        Ok(text) => {
            let id = text.trim();
            if !is_wire_session_id(id) {
                return Err(format!(
                    "connect session store {} is malformed (expected one visible-ASCII \
                     session id); preserved untouched — fix or remove it to start fresh",
                    store.display()
                ));
            }
            Some(id.to_string())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("connect session store {}: {e}", store.display())),
    };
    let claim = SessionClaim { _lock: lock, store };
    Ok(match stored {
        Some(session) => ClaimOutcome::Resumed { session, claim },
        None => ClaimOutcome::Fresh(claim),
    })
}

/// One HTTP response: status, the session header if any, the body.
struct Response {
    status: u16,
    session: Option<String>,
    body: Vec<u8>,
}

fn decode_chunked(mut raw: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    loop {
        let line_end = raw
            .windows(2)
            .position(|w| w == b"\r\n")
            .ok_or("truncated chunked body")?;
        let size_text = std::str::from_utf8(&raw[..line_end]).map_err(|e| e.to_string())?;
        let size = usize::from_str_radix(size_text.split(';').next().unwrap_or("").trim(), 16)
            .map_err(|e| format!("bad chunk size {size_text:?}: {e}"))?;
        raw = &raw[line_end + 2..];
        if size == 0 {
            return Ok(out);
        }
        if raw.len() < size + 2 {
            return Err("truncated chunk".into());
        }
        out.extend_from_slice(&raw[..size]);
        raw = &raw[size + 2..];
    }
}

impl McpClient {
    /// The daemon this home serves: its configured address and its token.
    pub fn for_home(home: &Path, config: &Config) -> Result<Self, String> {
        let token = std::fs::read_to_string(home.join("token"))
            .map_err(|e| {
                format!(
                    "no daemon token under {} ({e}): is braind installed here?",
                    home.display()
                )
            })?
            .trim()
            .to_string();
        Ok(McpClient {
            addr: format!("{}:{}", config.daemon.bind, config.daemon.port),
            token,
            session: None,
            next_id: 1,
            resumed: false,
            claim: None,
            pending_persist: None,
            expired_notices: Vec::new(),
            restore_sampled: false,
        })
    }

    /// The `braind connect` client (R4): claim this process's relaunch
    /// key and resume the stored session a previous bridge under the
    /// same (parent, slot) left behind, so a killed bridge's relaunch
    /// restores its own attach state from the daemon's durable
    /// registry. A second LIVE claim on the key starts fresh loudly.
    /// Stdout is the MCP protocol channel, so every notice goes to
    /// stderr.
    pub fn for_connect(home: &Path, config: &Config) -> Result<Self, String> {
        let mut client = Self::for_home(home, config)?;
        // No parent identity, no claim: a synthetic key would be
        // shared by unrelated parents and cross-restore a stranger's
        // session, so start fresh and say so.
        let Some(key) = RelaunchKey::current() else {
            eprintln!(
                "braind connect: parent identity unavailable (no readable parent pid/start \
                 time in /proc) — starting a fresh session without relaunch continuity; \
                 attach state will NOT be restored on relaunch"
            );
            return Ok(client);
        };
        let slot = String::from_utf8_lossy(&key.slot).into_owned();
        match claim_session(home, &key)? {
            ClaimOutcome::Fresh(claim) => client.claim = Some(claim),
            ClaimOutcome::Resumed { session, claim } => {
                eprintln!(
                    "braind connect: resuming session {session} for slot {slot:?} (parent {})",
                    key.parent_pid
                );
                client.session = Some(session);
                client.resumed = true;
                client.claim = Some(claim);
            }
            ClaimOutcome::Collision => {
                eprintln!(
                    "braind connect: slot {slot:?} under parent {} is already claimed by a live \
                     bridge — starting a fresh session; the live bridge's attach state will \
                     NOT be restored here (one live bridge per slot)",
                    key.parent_pid
                );
            }
        }
        Ok(client)
    }

    /// Present `session` as this client's resumed session id on
    /// every request (the programmatic twin of the relaunch-claim
    /// resume in [`McpClient::for_connect`]): the daemon-minted id
    /// at `initialize` is ignored, exactly as for a claimed resume.
    pub fn resume_session(&mut self, session: String) {
        self.session = Some(session);
        self.resumed = true;
    }

    /// The loud expired-rebuild lines printed so far (T4b): one per
    /// attach ack that reported `agent.restored == "expired"`.
    pub fn expired_notices(&self) -> &[String] {
        &self.expired_notices
    }

    /// T4b connect parity: an attach ack reporting
    /// `restored: expired` is loud on stderr BEFORE the reply is
    /// handed back (and so before any later `tools/call` is
    /// served). The scope is NOT auto-rebuilt and no write target
    /// is fabricated — the daemon deliberately cleared both.
    fn note_attach_reply(&mut self, msg: &Value, reply: &Value) {
        let is_attach = msg.get("method").and_then(|m| m.as_str()) == Some("tools/call")
            && msg.pointer("/params/name").and_then(|n| n.as_str()) == Some("attach");
        if !is_attach || reply["result"]["isError"].as_bool().unwrap_or(false) {
            return;
        }
        let Some(text) = reply["result"]["content"][0]["text"].as_str() else {
            return;
        };
        let Ok(ack) = serde_json::from_str::<Value>(text) else {
            return;
        };
        let session = self.session.clone().unwrap_or_default();
        if let Some(notice) = expired_rebuild_notice(&session, &ack) {
            eprintln!("braind connect: {notice}");
            self.expired_notices.push(notice);
        }
        // Only an ack that CARRIES the restore status settles it
        // (item 72): a refused first attach reports nothing, so the
        // resumed session stays unsampled until something does.
        if ack.pointer("/agent/restored").is_some() {
            self.restore_sampled = true;
        }
    }

    /// Item 65 F7: a RESUMED session's restore status, sampled before
    /// the first scope-dependent call is forwarded. Without it a
    /// bare `think` silently reads an empty scope, and a no-agent
    /// attach silently rebuilds fresh scope over the expired one — the
    /// only other place `expired` surfaces is an agent attach's ack.
    /// The sample is the read-only `discover {agents:true}` (it
    /// registers nothing and writes no scope, so an expired session
    /// is still expired when the real call lands). A first call that
    /// is itself an agent attach reports the status in its own ack
    /// and needs no sample. An unreadable sample is unknown state and
    /// refuses the call rather than guessing "live".
    async fn sample_restore_status(&mut self, msg: &Value) -> Result<(), String> {
        let call = msg.get("method").and_then(|m| m.as_str()) == Some("tools/call");
        if !self.resumed || self.restore_sampled || !call || is_agent_attach(msg) {
            // An agent attach settles the status itself, from its own
            // ack (`note_attach_reply`); if that attach is refused the
            // status stays unsampled and `forward` probes (item 72).
            return Ok(());
        }
        self.probe_restore_status().await?;
        self.restore_sampled = true;
        Ok(())
    }

    /// The read-only restore-status probe (`discover {agents:true}`),
    /// loud on stderr when the session is `expired`.
    async fn probe_restore_status(&mut self) -> Result<(), String> {
        let probe = json!({
            "jsonrpc": "2.0", "id": 0, "method": "tools/call",
            "params": { "name": "discover", "arguments": { "agents": true } }
        });
        let resp = self.post(&probe).await?;
        if resp.status != 200 {
            return Err(format!(
                "restore status unavailable (HTTP {}): {}",
                resp.status,
                String::from_utf8_lossy(&resp.body)
            ));
        }
        let reply: Value = serde_json::from_slice(&resp.body).map_err(|e| e.to_string())?;
        let body: Value = reply["result"]["content"][0]["text"]
            .as_str()
            .and_then(|t| serde_json::from_str(t).ok())
            .unwrap_or(Value::Null);
        let Some(restored) = body.pointer("/session/restored").and_then(|v| v.as_str()) else {
            return Err(format!("restore status unavailable: {reply}"));
        };
        let ack = json!({ "agent": { "restored": restored } });
        let session = self.session.clone().unwrap_or_default();
        if let Some(notice) = expired_rebuild_notice(&session, &ack) {
            eprintln!("braind connect: {notice}");
            self.expired_notices.push(notice);
        }
        Ok(())
    }

    /// Retry the pending relaunch-mapping write, if any. Called
    /// before every forwarded message: while a fresh claimed session
    /// is unpersisted, no session work is accepted.
    fn ensure_persisted(&mut self) -> Result<(), String> {
        let Some(session) = self.pending_persist.clone() else {
            return Ok(());
        };
        let claim = self
            .claim
            .as_ref()
            .expect("a pending persist only exists under a claim");
        claim.persist(&session).map_err(|e| {
            format!(
                "cannot store session for relaunch at {}: {e}",
                claim.store.display()
            )
        })?;
        self.pending_persist = None;
        Ok(())
    }

    /// Adopt the session id the daemon assigned at `initialize`. A
    /// resumed client ignores it (continuity is the stored id). A
    /// fresh CLAIMED client must persist it before the initialize
    /// reply is acknowledged: on failure the id is kept pending and
    /// every later message retries the write before any work.
    fn note_assigned_session(&mut self, session: String) -> Result<(), String> {
        if self.resumed || self.session.as_deref() == Some(session.as_str()) {
            return Ok(());
        }
        self.session = Some(session.clone());
        if self.claim.is_some() {
            self.pending_persist = Some(session);
            self.ensure_persisted()?;
        }
        Ok(())
    }

    async fn post(&self, body: &Value) -> Result<Response, String> {
        let payload = body.to_string();
        let mut req = format!(
            "POST /mcp HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {}\r\n\
             Content-Type: application/json\r\nAccept: application/json, text/event-stream\r\n\
             Content-Length: {}\r\nConnection: close\r\n",
            self.addr,
            self.token,
            payload.len()
        );
        if let Some(s) = &self.session {
            req.push_str(&format!("Mcp-Session-Id: {s}\r\n"));
        }
        req.push_str("\r\n");
        req.push_str(&payload);
        let mut stream = tokio::net::TcpStream::connect(&self.addr)
            .await
            .map_err(|e| {
                format!(
                    "cannot reach the daemon at {} ({e}): is braind running?",
                    self.addr
                )
            })?;
        stream
            .write_all(req.as_bytes())
            .await
            .map_err(|e| e.to_string())?;
        let mut raw = Vec::new();
        stream
            .read_to_end(&mut raw)
            .await
            .map_err(|e| e.to_string())?;
        let split = raw
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .ok_or("malformed HTTP response")?;
        let head = String::from_utf8_lossy(&raw[..split]).to_string();
        let mut lines = head.lines();
        let status: u16 = lines
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|s| s.parse().ok())
            .ok_or("malformed status line")?;
        let mut session = None;
        let mut chunked = false;
        for l in lines {
            if let Some((k, v)) = l.split_once(':') {
                match k.trim().to_ascii_lowercase().as_str() {
                    "mcp-session-id" => session = Some(v.trim().to_string()),
                    "transfer-encoding" => chunked = v.to_ascii_lowercase().contains("chunked"),
                    _ => {}
                }
            }
        }
        let body = &raw[split + 4..];
        let body = if chunked {
            decode_chunked(body)?
        } else {
            body.to_vec()
        };
        Ok(Response {
            status,
            session,
            body,
        })
    }

    /// Send one JSON-RPC message as is: the daemon's reply, or `None` for
    /// an accepted notification (202). The session the daemon assigns at
    /// `initialize` rides every later message.
    pub async fn forward(&mut self, msg: &Value) -> Result<Option<Value>, String> {
        // An unpersisted fresh mapping blocks all work until the
        // store write lands (retried here, before anything is sent).
        self.ensure_persisted()?;
        self.sample_restore_status(msg).await?;
        let resp = self.post(msg).await?;
        match resp.status {
            200 => {}
            202 => return Ok(None),
            401 => return Err("the daemon refused the token (401)".into()),
            s => return Err(format!("HTTP {s}: {}", String::from_utf8_lossy(&resp.body))),
        }
        // A resumed client ignores the id minted at `initialize`: it
        // keeps presenting the stored session, whose durable state the
        // daemon rehydrated (R2). A fresh claimed client persists the
        // assigned id BEFORE this reply is acknowledged, so its own
        // relaunch can resume it; a collision-fresh client (no claim)
        // never writes the store.
        if let Some(session) = resp.session {
            self.note_assigned_session(session)?;
        }
        let reply: Value = serde_json::from_slice(&resp.body).map_err(|e| e.to_string())?;
        self.note_attach_reply(msg, &reply);
        // A resumed session's first agent attach that did not settle
        // the restore status (refused: e.g. it names a brain deleted
        // while offline) must still surface an expiry, loudly, beside
        // the refusal — and stays unsampled so a later bare call
        // re-checks. The refusal itself is the reply; an unreadable
        // probe is only noted here, the next call refuses on it.
        if self.resumed && !self.restore_sampled && is_agent_attach(msg) {
            if let Err(e) = self.probe_restore_status().await {
                eprintln!("braind connect: {e}");
            }
        }
        Ok(Some(reply))
    }

    async fn rpc(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        let v = self
            .forward(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
            .await?
            .ok_or_else(|| format!("{method}: no reply"))?;
        if let Some(err) = v.get("error") {
            return Err(format!("{method}: {err}"));
        }
        Ok(v["result"].clone())
    }

    /// Open a transport session (`Mcp-Session-Id`).
    pub async fn initialize(&mut self) -> Result<(), String> {
        self.rpc(
            "initialize",
            json!({ "protocolVersion": "2025-03-26", "capabilities": {},
                    "clientInfo": { "name": "braind-cli", "version": env!("CARGO_PKG_VERSION") } }),
        )
        .await
        .map(|_| ())
    }

    /// Call one wire tool; a tool refusal is an `Err` with its reason.
    pub async fn call(&mut self, tool: &str, args: Value) -> Result<Value, String> {
        let result = self
            .rpc("tools/call", json!({ "name": tool, "arguments": args }))
            .await?;
        let text = result["content"][0]["text"].as_str().unwrap_or("{}");
        if result["isError"].as_bool().unwrap_or(false) {
            let body: Value = serde_json::from_str(text).unwrap_or(Value::Null);
            return Err(body["error"].as_str().unwrap_or(text).to_string());
        }
        serde_json::from_str(text).map_err(|e| format!("malformed JSON in {tool} reply: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // T4b (item 31): only an `expired` agent ack yields the loud
    // line, and it names the session, the expiry and the required
    // re-attach; fresh/live/legacy acks stay silent.
    #[test]
    fn expired_rebuild_notice_only_for_expired_acks() {
        let expired = json!({ "attached": [], "write": null,
                              "agent": { "restored": "expired" } });
        let line = expired_rebuild_notice("sess-9", &expired).expect("expired is loud");
        assert!(line.contains("sess-9"), "{line}");
        assert!(line.contains("expired"), "{line}");
        assert!(line.contains("re-attach required"), "{line}");
        for ack in [
            json!({ "agent": { "restored": "fresh" } }),
            json!({ "agent": { "restored": "live" } }),
            json!({ "attached": ["alpha"], "write": "alpha" }),
            json!({ "error": "nope" }),
        ] {
            assert_eq!(expired_rebuild_notice("sess-9", &ack), None, "{ack}");
        }
    }

    #[test]
    fn proc_stat_fields_parse_past_a_spaced_comm() {
        // comm may contain spaces/parens; fields count from the last ')'.
        let stat = b"123 (weird ) name) S 42 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 999 20";
        assert_eq!(parse_proc_stat(stat), Some((42, "999".to_string())));
        assert_eq!(parse_proc_stat(b"garbage"), None);
    }

    #[test]
    fn proc_stat_parses_numeric_fields_from_non_utf8_bytes() {
        // A comm may make the whole record invalid UTF-8 while the
        // numeric fields after the final ')' stay readable.
        let mut stat = b"123 (weird ".to_vec();
        stat.push(0xff);
        stat.extend_from_slice(b") S 42 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 999 20");
        assert!(std::str::from_utf8(&stat).is_err());
        assert_eq!(parse_proc_stat(&stat), Some((42, "999".to_string())));
    }

    fn fake_stat(pid: u32, ppid: u32, start: u64) -> Vec<u8> {
        // After ')': state(0) ppid(1), 17 filler fields, starttime(19).
        let mut s = format!("{pid} (bridge) S {ppid}");
        for _ in 0..17 {
            s.push_str(" 1");
        }
        s.push_str(&format!(" {start} 0"));
        s.into_bytes()
    }

    #[test]
    fn current_key_needs_a_real_parent_identity() {
        let root = tempfile::tempdir().unwrap();
        // Nothing readable: no key — never a synthetic (0, "0") that
        // unrelated parents would share.
        assert!(RelaunchKey::current_from(root.path(), None).is_none());
        std::fs::create_dir_all(root.path().join("self")).unwrap();
        std::fs::write(root.path().join("self/stat"), fake_stat(100, 50, 1)).unwrap();
        // Self known but the parent's start is not: still no key.
        assert!(RelaunchKey::current_from(root.path(), None).is_none());
        std::fs::create_dir_all(root.path().join("50")).unwrap();
        let mut parent = b"50 (par".to_vec();
        parent.push(0xff);
        parent.extend_from_slice(b"ent) S 1");
        for _ in 0..17 {
            parent.extend_from_slice(b" 1");
        }
        parent.extend_from_slice(b" 777 0");
        std::fs::write(root.path().join("50/stat"), &parent).unwrap();
        let key = RelaunchKey::current_from(root.path(), None).unwrap();
        assert_eq!(key.parent_pid, 50);
        assert_eq!(key.parent_start, "777");
        assert_eq!(key.slot, b"main".to_vec(), "absent env defaults");
        // A ppid of 0 is not a parent identity.
        std::fs::write(root.path().join("self/stat"), fake_stat(100, 0, 1)).unwrap();
        assert!(RelaunchKey::current_from(root.path(), None).is_none());
    }

    // 675e turn-2: the ppid and the parent start must name the SAME
    // process. If the parent dies (and its pid is reused) between the
    // two reads, the bridge is reparented — a second self sample then
    // disagrees, and the key must be refused (fresh without claim),
    // never assembled from the replacement process's start time.
    #[test]
    fn current_key_rejects_a_parent_that_changes_between_samples() {
        // Stable parent: both self samples agree, key is sampled.
        let mut self_reads = 0;
        let key = RelaunchKey::current_with(
            |p| {
                if p == "self/stat" {
                    self_reads += 1;
                    Some(fake_stat(100, 50, 1))
                } else if p == "50/stat" {
                    Some(fake_stat(50, 1, 777))
                } else {
                    None
                }
            },
            None,
        );
        let key = key.expect("a stable parent still yields a key");
        assert_eq!((key.parent_pid, key.parent_start.as_str()), (50, "777"));
        assert!(self_reads >= 2, "parent identity is re-sampled");

        // Parent changed between samples (died + pid reused; the
        // bridge was reparented to pid 1): no key.
        let mut self_reads = 0;
        let key = RelaunchKey::current_with(
            |p| {
                if p == "self/stat" {
                    self_reads += 1;
                    Some(fake_stat(100, if self_reads == 1 { 50 } else { 1 }, 1))
                } else if p == "50/stat" {
                    // The reused pid's start: must never be adopted.
                    Some(fake_stat(50, 1, 999))
                } else {
                    None
                }
            },
            None,
        );
        assert!(key.is_none(), "a changed parent yields no key: {key:?}");

        // Second self sample unreadable: no key either.
        let mut self_reads = 0;
        let key = RelaunchKey::current_with(
            |p| {
                if p == "self/stat" {
                    self_reads += 1;
                    (self_reads == 1).then(|| fake_stat(100, 50, 1))
                } else if p == "50/stat" {
                    Some(fake_stat(50, 1, 777))
                } else {
                    None
                }
            },
            None,
        );
        assert!(key.is_none(), "an unreadable re-sample yields no key");
    }

    #[test]
    fn slot_identity_is_the_exact_env_bytes() {
        use std::os::unix::ffi::OsStringExt as _;
        let os = |b: &[u8]| std::ffi::OsString::from_vec(b.to_vec());
        assert_eq!(slot_from_env(None), b"main".to_vec());
        assert_eq!(slot_from_env(Some(os(b"alpha"))), b"alpha".to_vec());
        assert_eq!(slot_from_env(Some(os(b"alpha "))), b"alpha ".to_vec());
        assert_eq!(slot_from_env(Some(os(b""))), Vec::<u8>::new());
        assert_eq!(slot_from_env(Some(os(&[0xff]))), vec![0xff]);

        // Sequential claims: values that used to alias (trimmed /
        // non-Unicode-to-default) are distinct stores now.
        let home = tempfile::tempdir().unwrap();
        let alpha = RelaunchKey::new(7, "100", b"alpha");
        let ClaimOutcome::Fresh(claim) = claim_session(home.path(), &alpha).unwrap() else {
            panic!("alpha claim is fresh");
        };
        claim.persist("sess-alpha").unwrap();
        drop(claim);
        for other in [b"alpha ".to_vec(), vec![0xff], b"main".to_vec()] {
            let key = RelaunchKey::new(7, "100", other.clone());
            assert!(
                matches!(
                    claim_session(home.path(), &key).unwrap(),
                    ClaimOutcome::Fresh(_)
                ),
                "slot {other:?} must not resume alpha's session"
            );
        }
        let ClaimOutcome::Resumed { session, .. } = claim_session(home.path(), &alpha).unwrap()
        else {
            panic!("the exact slot still resumes its own session");
        };
        assert_eq!(session, "sess-alpha");
    }

    #[test]
    fn fresh_session_must_persist_before_it_is_acknowledged() {
        let home = tempfile::tempdir().unwrap();
        let key = RelaunchKey::new(7, "100", "alpha");
        let ClaimOutcome::Fresh(claim) = claim_session(home.path(), &key).unwrap() else {
            panic!("first claim is fresh");
        };
        let store = claim.store.clone();
        let mut client = McpClient {
            addr: "127.0.0.1:1".into(),
            token: "t".into(),
            session: None,
            next_id: 1,
            resumed: false,
            claim: Some(claim),
            pending_persist: None,
            expired_notices: Vec::new(),
            restore_sampled: false,
        };
        // Sabotage the atomic-write tmp path: initialize must fail
        // loudly, and no later work is accepted while unpersisted.
        std::fs::create_dir(store.with_extension("tmp")).unwrap();
        let err = client
            .note_assigned_session("sess-new".to_string())
            .unwrap_err();
        assert!(err.contains("cannot store session"), "{err}");
        assert!(!store.exists(), "nothing was stored");
        assert!(client.ensure_persisted().is_err());
        // Storage recovers: the pending mapping persists on retry.
        std::fs::remove_dir(store.with_extension("tmp")).unwrap();
        client.ensure_persisted().unwrap();
        assert_eq!(std::fs::read_to_string(&store).unwrap().trim(), "sess-new");
        assert_eq!(client.session.as_deref(), Some("sess-new"));
    }

    #[test]
    fn relaunch_claims_are_slot_distinct_and_single_live() {
        let home = tempfile::tempdir().unwrap();
        let alpha = RelaunchKey::new(7, "100", "alpha");
        let beta = RelaunchKey::new(7, "100", "beta");
        let ClaimOutcome::Fresh(claim_a) = claim_session(home.path(), &alpha).unwrap() else {
            panic!("first alpha claim is fresh");
        };
        // Same key while live: collision, no claim handed out.
        assert!(matches!(
            claim_session(home.path(), &alpha).unwrap(),
            ClaimOutcome::Collision
        ));
        // Distinct slot under the same parent: its own claim.
        let ClaimOutcome::Fresh(_claim_b) = claim_session(home.path(), &beta).unwrap() else {
            panic!("beta claim is its own");
        };
        // Same pid, different parent start: a different conversation.
        let recycled = RelaunchKey::new(7, "200", "alpha");
        assert!(matches!(
            claim_session(home.path(), &recycled).unwrap(),
            ClaimOutcome::Fresh(_)
        ));
        claim_a.persist("sess-alpha").unwrap();
        drop(claim_a);
        // After the owner dies its stored session resumes.
        let ClaimOutcome::Resumed { session, .. } = claim_session(home.path(), &alpha).unwrap()
        else {
            panic!("relaunch resumes");
        };
        assert_eq!(session, "sess-alpha");
    }

    #[test]
    fn malformed_existing_store_is_a_loud_error_and_preserved() {
        let home = tempfile::tempdir().unwrap();
        let key = RelaunchKey::new(7, "100", "alpha");
        let ClaimOutcome::Fresh(claim) = claim_session(home.path(), &key).unwrap() else {
            panic!("first claim is fresh");
        };
        let store = claim.store.clone();
        drop(claim);
        // 675e turn-2: valid UTF-8 the wire cannot carry (a non-ASCII
        // letter, an embedded control byte, DEL) is as malformed as a
        // blank store — `HeaderValue::to_str` would drop it to ""
        // daemon-side on every relaunch.
        for bad in [
            "two tokens\n",
            "",
            "  \n",
            "sess-é\n",
            "sess-\u{1}x\n",
            "sess-\u{7f}\n",
        ] {
            std::fs::write(&store, bad).unwrap();
            let err = match claim_session(home.path(), &key) {
                Ok(_) => panic!("malformed store {bad:?} must refuse, not claim fresh"),
                Err(e) => e,
            };
            assert!(err.contains("session store"), "{err}");
            assert_eq!(
                std::fs::read_to_string(&store).unwrap(),
                bad,
                "malformed store is preserved untouched"
            );
        }
        std::fs::write(&store, [0xff, 0xfe]).unwrap();
        assert!(
            claim_session(home.path(), &key).is_err(),
            "non-UTF8 store must refuse, not claim fresh"
        );
        assert_eq!(std::fs::read(&store).unwrap(), [0xff, 0xfe]);
    }

    #[test]
    fn persist_refuses_a_wire_invalid_session_id() {
        let home = tempfile::tempdir().unwrap();
        let key = RelaunchKey::new(7, "100", "alpha");
        let ClaimOutcome::Fresh(claim) = claim_session(home.path(), &key).unwrap() else {
            panic!("first claim is fresh");
        };
        for bad in ["sess-é", "sess-\u{1}x", "", "two tokens"] {
            let err = claim.persist(bad).unwrap_err();
            assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput, "{bad:?}");
            assert!(!claim.store.exists(), "nothing stored for {bad:?}");
        }
        claim.persist("sess-ok_1.~").unwrap();
        assert_eq!(
            std::fs::read_to_string(&claim.store).unwrap().trim(),
            "sess-ok_1.~"
        );
    }

    #[test]
    fn unreadable_existing_store_is_not_treated_as_absent() {
        let home = tempfile::tempdir().unwrap();
        let key = RelaunchKey::new(7, "100", "alpha");
        let ClaimOutcome::Fresh(claim) = claim_session(home.path(), &key).unwrap() else {
            panic!("first claim is fresh");
        };
        let store = claim.store.clone();
        claim.persist("sess-x").unwrap();
        drop(claim);
        // A read failure other than NotFound (here: the store path is a
        // directory) must surface, never fall through to Fresh.
        std::fs::remove_file(&store).unwrap();
        std::fs::create_dir(&store).unwrap();
        let err = match claim_session(home.path(), &key) {
            Ok(_) => panic!("unreadable store must refuse, not claim fresh"),
            Err(e) => e,
        };
        assert!(err.contains("session store"), "{err}");
        assert!(store.is_dir(), "existing store path is preserved");
    }

    #[test]
    fn chunked_bodies_decode() {
        let raw = b"5\r\nhello\r\n6;ext=1\r\n world\r\n0\r\n\r\n";
        assert_eq!(decode_chunked(raw).unwrap(), b"hello world");
        assert!(decode_chunked(b"5\r\nhel").is_err());
    }
}
