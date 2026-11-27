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
    pub slot: String,
}

/// `(ppid, starttime)` from one `/proc/<pid>/stat` body: fields after
/// the parenthesized comm are state(3), ppid(4), …, starttime(22).
fn parse_proc_stat(text: &str) -> Option<(u32, String)> {
    let rest = text.rsplit(')').next()?;
    let fields: Vec<&str> = rest.split_whitespace().collect();
    Some((fields.get(1)?.parse().ok()?, fields.get(19)?.to_string()))
}

impl RelaunchKey {
    pub fn new(parent_pid: u32, parent_start: impl Into<String>, slot: impl Into<String>) -> Self {
        RelaunchKey {
            parent_pid,
            parent_start: parent_start.into(),
            slot: slot.into(),
        }
    }

    /// This process's key: its parent from `/proc/self/stat`, the
    /// parent's start time from `/proc/<ppid>/stat` (a recycled pid
    /// with a different start is a different conversation), and the
    /// slot env. Without `/proc` the key degrades to (0, "0", slot) —
    /// still slot-distinct, never a silent cross-restore risk beyond
    /// what the trusted-local model already accepts.
    pub fn current() -> Self {
        let slot = std::env::var("BRAIND_CONNECT_SLOT")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "main".to_string());
        let (ppid, start) = std::fs::read_to_string("/proc/self/stat")
            .ok()
            .and_then(|s| parse_proc_stat(&s))
            .map(|(ppid, _)| {
                let start = std::fs::read_to_string(format!("/proc/{ppid}/stat"))
                    .ok()
                    .and_then(|s| parse_proc_stat(&s))
                    .map(|(_, start)| start)
                    .unwrap_or_else(|| "0".to_string());
                (ppid, start)
            })
            .unwrap_or((0, "0".to_string()));
        RelaunchKey::new(ppid, start, slot)
    }

    fn file_stem(&self) -> String {
        let mut h = Sha256::new();
        h.update(self.parent_pid.to_string().as_bytes());
        h.update(b"\0");
        h.update(self.parent_start.as_bytes());
        h.update(b"\0");
        h.update(self.slot.as_bytes());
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

impl SessionClaim {
    fn persist(&self, session: &str) -> std::io::Result<()> {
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
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(dir.join(format!("{stem}.lock")))
        .map_err(|e| format!("connect claim lock: {e}"))?;
    if lock.try_lock().is_err() {
        return Ok(ClaimOutcome::Collision);
    }
    let store = dir.join(format!("{stem}.session"));
    let stored = std::fs::read_to_string(&store)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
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
        let key = RelaunchKey::current();
        match claim_session(home, &key)? {
            ClaimOutcome::Fresh(claim) => client.claim = Some(claim),
            ClaimOutcome::Resumed { session, claim } => {
                eprintln!(
                    "braind connect: resuming session {session} for slot {:?} (parent {})",
                    key.slot, key.parent_pid
                );
                client.session = Some(session);
                client.resumed = true;
                client.claim = Some(claim);
            }
            ClaimOutcome::Collision => {
                eprintln!(
                    "braind connect: slot {:?} under parent {} is already claimed by a live \
                     bridge — starting a fresh session; the live bridge's attach state will \
                     NOT be restored here (one live bridge per slot)",
                    key.slot, key.parent_pid
                );
            }
        }
        Ok(client)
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
        // assigned id so its own relaunch can resume it; a
        // collision-fresh client (no claim) never writes the store.
        if !self.resumed {
            if let Some(session) = resp.session {
                if self.session.as_deref() != Some(session.as_str()) {
                    if let Some(claim) = &self.claim {
                        if let Err(e) = claim.persist(&session) {
                            eprintln!("braind connect: cannot store session for relaunch: {e}");
                        }
                    }
                }
                self.session = Some(session);
            }
        }
        serde_json::from_slice(&resp.body)
            .map(Some)
            .map_err(|e| e.to_string())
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
        let body: Value = serde_json::from_str(text).unwrap_or(Value::Null);
        if result["isError"].as_bool().unwrap_or(false) {
            return Err(body["error"].as_str().unwrap_or(text).to_string());
        }
        Ok(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proc_stat_fields_parse_past_a_spaced_comm() {
        // comm may contain spaces/parens; fields count from the last ')'.
        let stat = "123 (weird ) name) S 42 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 999 20";
        assert_eq!(parse_proc_stat(stat), Some((42, "999".to_string())));
        assert_eq!(parse_proc_stat("garbage"), None);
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
    fn chunked_bodies_decode() {
        let raw = b"5\r\nhello\r\n6;ext=1\r\n world\r\n0\r\n\r\n";
        assert_eq!(decode_chunked(raw).unwrap(), b"hello world");
        assert!(decode_chunked(b"5\r\nhel").is_err());
    }
}
