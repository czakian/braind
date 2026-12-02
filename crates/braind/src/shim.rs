//! `braind shim` (T2a, plan/braind-next item 22) — a stdio MCP server
//! whose `tools/call`s ride the daemon's tonic verb RPCs
//! ([`crate::grpc`]) instead of `/mcp` HTTP. A NEW subcommand beside
//! `braind connect`: connect keeps its HTTP behavior through the soak
//! (ratified transport charter), so each harness flips registrations
//! one at a time.
//!
//! The shim owns the MCP edge. `initialize` (protocolVersion echoed,
//! `serverInfo` braind, NO `Mcp-Session-Id` semantics), `ping` and
//! `tools/list` are answered locally — `tools/list` from
//! [`crate::tools::schemas`], which is sound only under the
//! same-binary invariant (daemon and shim are one installed binary):
//! a shim running against a DIFFERENT daemon build would advertise
//! its own schemas while calls dispatch against the daemon's, so skew
//! surfaces as ordinary argument refusals, never silent drift.
//! `tools/call` maps the closed eleven names 1:1 to the per-verb RPCs;
//! an unknown name synthesizes the dispatch refusal verbatim
//! (there is no RPC for it). Replies reassemble via
//! [`crate::grpc::collect`]; `terminal.is_error` becomes MCP
//! `isError`, with `content[0].text` the reassembled bytes verbatim —
//! never truncated, no paging. A stream error or missing terminal is
//! NO result: a JSON-RPC error naming the cause for a request, stderr
//! for a notification. Nothing is queued offline; the only retry is
//! the T2b receipt retry — a bounded re-send of an INDETERMINATE
//! outcome (a stream that broke after the call was sent, or the
//! daemon's aborted-indeterminate refusal) under the SAME
//! per-call ULID `request_id`, which the daemon's durable receipt
//! makes exactly-once. A daemon never reached (connect refused
//! before send) is never retried; a completed reply is never
//! retried; a down daemon answers immediately rather than hanging.
//! Messages are handled one at a time (unacked window = 1, like
//! the bridge).
//!
//! Session: at startup the shim claims item 20's relaunch key
//! ((parent pid, parent start, `BRAIND_CONNECT_SLOT` default `main`)
//! through the SAME [`crate::client::claim_session`] store
//! `braind connect` uses, so both transports resolve one key to one
//! session id — no shim-only key, no shim-local session file. A
//! fresh claim mints one ULID and persists it before any message is
//! answered; a resumed claim presents the stored id on every
//! `VerbRequest` and re-sends only the agent-only Attach
//! registration (never the old attach brains — the daemon's durable
//! R2 scope is restored, not reset); a second LIVE claim on the key
//! mints a fresh id and prints the collision to stderr before
//! `initialize` is answered. Registration happens once via an
//! agent-only Attach before the first forwarded `tools/call`.
//! A refused registration is loud — stderr
//! plus that call's error reply — and the call does not proceed
//! unregistered; the next call re-attempts registration, so a daemon
//! that comes up later still gets a registered shim. A registration
//! ack reporting `restored: expired` (T4b) is equally loud on stderr
//! before the triggering call is served: the daemon cleared the
//! session's attach scope past the TTL, and the shim does NOT
//! auto-reattach the old brains or fabricate a write target.

use serde_json::{json, Map, Value};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};

use crate::grpc::{collect, connect, Client, Request, VerbRequest};
use crate::tools;

/// Self-described registration labels (provenance only, stored
/// verbatim by the daemon, conferring no authority). Populated from
/// `--harness`/`--model`/`--persona` flags over `BRAIND_SHIM_*` env
/// vars, with `cwd` falling back to the process working directory.
#[derive(Debug, Clone, Default)]
pub struct ShimLabels {
    pub harness: Option<String>,
    pub model: Option<String>,
    pub harness_session: Option<String>,
    pub cwd: Option<String>,
    pub persona: Option<String>,
}

impl ShimLabels {
    /// Labels from the `BRAIND_SHIM_*` environment; `cwd` is
    /// best-effort from the process working directory when unset.
    pub fn from_env() -> Self {
        let var = |name: &str| {
            std::env::var(name)
                .ok()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        ShimLabels {
            harness: var("BRAIND_SHIM_HARNESS"),
            model: var("BRAIND_SHIM_MODEL"),
            harness_session: var("BRAIND_SHIM_HARNESS_SESSION"),
            cwd: var("BRAIND_SHIM_CWD").or_else(|| {
                std::env::current_dir()
                    .ok()
                    .map(|p| p.to_string_lossy().into_owned())
            }),
            persona: var("BRAIND_SHIM_PERSONA"),
        }
    }

    /// The agent-only attach arguments: only present labels are sent,
    /// no brains are bound and nothing is created.
    fn registration_args(&self) -> Value {
        let mut agent = Map::new();
        for (key, label) in [
            ("harness", &self.harness),
            ("model", &self.model),
            ("harness_session", &self.harness_session),
            ("cwd", &self.cwd),
            ("persona", &self.persona),
        ] {
            if let Some(label) = label {
                agent.insert(key.into(), json!(label));
            }
        }
        json!({ "agent": Value::Object(agent) })
    }
}

/// The closed twelve, in registry order — membership decides the RPC.
const VERBS: [&str; 12] = [
    "attach", "detach", "discover", "delete", "think", "learn", "relearn", "forget", "plan",
    "state", "query", "bus",
];

fn rpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn tool_result(id: Value, text: String, is_error: bool) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": {
            "content": [{ "type": "text", "text": text }],
            "isError": is_error,
        }
    })
}

/// One failed verb attempt: the caller-facing message, and whether
/// the outcome is INDETERMINATE (the call was sent but no complete
/// reply came back — the only failures the receipt retry re-sends).
struct AttemptFailure {
    message: String,
    indeterminate: bool,
}

/// Bounded receipt retry (T2b): attempts per logical call, counting
/// the first send. Backoff between attempts is linear in the
/// attempt number — enough for a daemon mid-restart to come back,
/// never a storm.
const MAX_ATTEMPTS: u32 = 3;
const RETRY_BACKOFF_MS: u64 = 100;

/// One shim process's client: a lazy channel, one minted session id,
/// and registration state for the agent-only Attach sent before the
/// first forwarded call.
pub struct ShimClient {
    addr: String,
    session_id: String,
    labels: ShimLabels,
    client: Option<Client>,
    registered: bool,
    /// The held relaunch claim (T2c): its flock is the one-live-bridge
    /// exclusion shared with `braind connect`. `None` for a claimless
    /// client ([`ShimClient::new`] / [`ShimClient::with_session_id`],
    /// used in-process) and for a collision-fresh shim, which must
    /// never overwrite the live owner's stored session.
    _claim: Option<crate::client::SessionClaim>,
    /// Loud expired-rebuild lines already printed to stderr (T4b),
    /// kept so callers and tests can observe the signal.
    expired_notices: Vec<String>,
}

impl ShimClient {
    /// A shim client for `addr` (`http://127.0.0.1:<port>`) with a
    /// freshly minted session id.
    pub fn new(addr: String, labels: ShimLabels) -> Self {
        Self::with_session_id(addr, labels, ulid::Ulid::new().to_string())
    }

    /// A shim client presenting an EXISTING session id — the resume
    /// seam parent-key relaunch (T2c) builds on, and how an
    /// expired-at-start registration is exercised: the daemon's
    /// ack then reports `restored: live|expired` for that id.
    pub fn with_session_id(addr: String, labels: ShimLabels, session_id: String) -> Self {
        ShimClient {
            addr,
            session_id,
            labels,
            client: None,
            registered: false,
            _claim: None,
            expired_notices: Vec::new(),
        }
    }

    /// The `braind shim` client (T2c): claim this process's item-20
    /// relaunch key under `home` and resume the session a previous
    /// bridge (shim OR connect) under the same (parent, slot) stored,
    /// so a killed shim's relaunch restores its own daemon-side
    /// attach state. A fresh claim mints a ULID and persists it
    /// BEFORE returning — before `initialize` can be answered — so
    /// no acknowledged work can land in an unpersisted session; a
    /// store failure refuses startup loudly instead. A second LIVE
    /// claim on the key starts fresh loudly and holds no claim, so
    /// it can never overwrite the owner's stored session. Stdout is
    /// the MCP protocol channel, so every notice goes to stderr. On
    /// resume the agent-only registration is re-sent before the
    /// first call (item-19 idempotent re-register); the old attach
    /// brains are NOT re-sent and the scope is NOT reset. An
    /// expired restore surfaces via the existing T4b notice at that
    /// registration ([`crate::client::expired_rebuild_notice`]).
    pub fn for_shim(
        home: &std::path::Path,
        addr: String,
        labels: ShimLabels,
    ) -> Result<Self, String> {
        use crate::client::{claim_session, ClaimOutcome, RelaunchKey};
        // No parent identity, no claim: a synthetic key would be
        // shared by unrelated parents and cross-restore a stranger's
        // session, so start fresh and say so (as `for_connect`).
        let Some(key) = RelaunchKey::current() else {
            eprintln!(
                "braind shim: parent identity unavailable (no readable parent pid/start \
                 time in /proc) — starting a fresh session without relaunch continuity; \
                 attach state will NOT be restored on relaunch"
            );
            return Ok(Self::new(addr, labels));
        };
        let slot = String::from_utf8_lossy(&key.slot).into_owned();
        match claim_session(home, &key)? {
            ClaimOutcome::Fresh(claim) => {
                let session_id = ulid::Ulid::new().to_string();
                claim
                    .persist(&session_id)
                    .map_err(|e| format!("cannot store session for relaunch: {e}"))?;
                let mut client = Self::with_session_id(addr, labels, session_id);
                client._claim = Some(claim);
                Ok(client)
            }
            ClaimOutcome::Resumed { session, claim } => {
                eprintln!(
                    "braind shim: resuming session {session} for slot {slot:?} (parent {})",
                    key.parent_pid
                );
                let mut client = Self::with_session_id(addr, labels, session);
                client._claim = Some(claim);
                Ok(client)
            }
            ClaimOutcome::Collision => {
                eprintln!(
                    "braind shim: slot {slot:?} under parent {} is already claimed by a live \
                     bridge — starting a fresh session; the live bridge's attach state will \
                     NOT be restored here (one live bridge per slot)",
                    key.parent_pid
                );
                Ok(Self::new(addr, labels))
            }
        }
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// The loud expired-rebuild lines printed so far (T4b): one if
    /// the startup registration ack reported `restored: expired`.
    pub fn expired_notices(&self) -> &[String] {
        &self.expired_notices
    }

    fn unreachable(&self, cause: impl std::fmt::Display) -> String {
        format!(
            "cannot reach the daemon at {} ({cause}): is braind running?",
            self.addr
        )
    }

    /// The channel, connected on first use: the daemon may be down
    /// when the harness spawns the shim, and locally answered methods
    /// must work regardless.
    async fn grpc_client(&mut self) -> Result<Client, String> {
        if let Some(c) = &self.client {
            return Ok(c.clone());
        }
        let c = connect(&self.addr).await.map_err(|e| self.unreachable(e))?;
        self.client = Some(c.clone());
        Ok(c)
    }

    /// One logical verb call drained through [`collect`], under ONE
    /// freshly minted ULID `request_id` kept across every retry of
    /// THIS call (T2b): only an indeterminate outcome re-sends,
    /// bounded by [`MAX_ATTEMPTS`] with backoff, and the daemon's
    /// durable receipt turns the re-send into a replay of the
    /// original result — never a second effect. A failed attempt
    /// drops the cached channel, so the next attempt (or call)
    /// reconnects from scratch and a daemon bounced mid-call is
    /// found again rather than wedging behind a dead connection.
    /// A completed reply — success or tool refusal — returns at
    /// once and is never retried.
    async fn call_verb(&mut self, verb: &str, args: Value) -> Result<(Vec<u8>, bool), String> {
        // Serialized ONCE: every attempt sends byte-identical
        // args_json under the same request_id.
        let args_json = args.to_string();
        let request_id = ulid::Ulid::new().to_string();
        let mut attempt = 1;
        loop {
            match self.call_verb_inner(verb, &args_json, &request_id).await {
                Ok(r) => return Ok(r),
                Err(f) => {
                    self.client = None;
                    if !f.indeterminate || attempt >= MAX_ATTEMPTS {
                        return Err(f.message);
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(
                        RETRY_BACKOFF_MS * attempt as u64,
                    ))
                    .await;
                    attempt += 1;
                }
            }
        }
    }

    async fn call_verb_inner(
        &mut self,
        verb: &str,
        args_json: &str,
        request_id: &str,
    ) -> Result<(Vec<u8>, bool), AttemptFailure> {
        // Connect happens BEFORE anything is sent: a refusal here
        // never reached the daemon and is never retried.
        let mut client = self.grpc_client().await.map_err(|message| AttemptFailure {
            message,
            indeterminate: false,
        })?;
        let req = Request::new(VerbRequest {
            session_id: self.session_id.clone(),
            args_json: args_json.to_string(),
            request_id: request_id.to_string(),
        });
        let resp = match verb {
            "attach" => client.attach(req).await,
            "detach" => client.detach(req).await,
            "discover" => client.discover(req).await,
            "delete" => client.delete(req).await,
            "think" => client.think(req).await,
            "learn" => client.learn(req).await,
            "relearn" => client.relearn(req).await,
            "forget" => client.forget(req).await,
            "plan" => client.plan(req).await,
            "state" => client.state(req).await,
            "query" => client.query(req).await,
            "bus" => client.bus(req).await,
            // Gated on VERBS membership by callers; refuse loudly
            // rather than guess an RPC if that ever drifts.
            other => {
                return Err(AttemptFailure {
                    message: format!("no verb RPC for tool {other:?}"),
                    indeterminate: false,
                })
            }
        }
        .map_err(|s| self.attempt_failure(verb, s))?;
        let (bytes, terminal) = collect(resp.into_inner())
            .await
            .map_err(|s| self.attempt_failure(verb, s))?;
        Ok((bytes, terminal.is_error))
    }

    /// Classify one failed attempt AFTER the call was sent. The
    /// daemon's aborted indeterminate refusal and a stream that
    /// broke without a valid terminal (transport loss, or
    /// `collect`'s data-loss on a gap) leave the outcome unknown —
    /// exactly what the same-`request_id` retry resolves. A
    /// determinate refusal (`already_exists`, `invalid_argument`,
    /// …) is final: re-sending could only repeat it.
    fn attempt_failure(&self, verb: &str, status: tonic::Status) -> AttemptFailure {
        use tonic::Code;
        let indeterminate = match status.code() {
            Code::Aborted => status.message().contains("outcome indeterminate"),
            Code::Unavailable | Code::DataLoss | Code::Unknown => true,
            _ => false,
        };
        AttemptFailure {
            message: self.rpc_failure(verb, status),
            indeterminate,
        }
    }

    /// A transport failure names the daemon as unreachable; any other
    /// status is the RPC's own refusal, named with its verb. Either
    /// way the cause is in the message — never a bare hang or a
    /// partial result.
    fn rpc_failure(&self, verb: &str, status: tonic::Status) -> String {
        use tonic::Code;
        match status.code() {
            Code::Unavailable => self.unreachable(status.message()),
            _ => format!("{verb} RPC failed: {status}"),
        }
    }

    /// The agent-only Attach, sent once (on success) before the first
    /// forwarded call. A refusal — transport or `is_error` — is loud
    /// on stderr and fails the call that triggered it, so a shim is
    /// never silently unregistered. An ack reporting
    /// `restored: expired` (T4b) is loud on stderr here — before the
    /// triggering `tools/call` is served — and nothing is
    /// auto-reattached: the daemon deliberately cleared the scope.
    async fn ensure_registered(&mut self) -> Result<(), String> {
        if self.registered {
            return Ok(());
        }
        let args = self.labels.registration_args();
        match self.call_verb("attach", args).await {
            Ok((bytes, true)) => {
                let cause = format!(
                    "agent registration refused: {}",
                    String::from_utf8_lossy(&bytes)
                );
                eprintln!("braind shim: {cause}");
                Err(cause)
            }
            Ok((bytes, false)) => {
                if let Ok(ack) = serde_json::from_slice::<Value>(&bytes) {
                    if let Some(notice) =
                        crate::client::expired_rebuild_notice(&self.session_id, &ack)
                    {
                        eprintln!("braind shim: {notice}");
                        self.expired_notices.push(notice);
                    }
                }
                self.registered = true;
                Ok(())
            }
            Err(e) => {
                let cause = format!("agent registration failed: {e}");
                eprintln!("braind shim: {cause}");
                Err(cause)
            }
        }
    }

    async fn call_tool(&mut self, id: Value, msg: &Value) -> Result<Value, String> {
        let name = msg
            .pointer("/params/name")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let args = msg
            .pointer("/params/arguments")
            .cloned()
            .unwrap_or_else(|| json!({}));
        if !VERBS.contains(&name) {
            // No RPC exists for an unknown tool: synthesize the
            // dispatch refusal verbatim (`tools::dispatch_at`), as the
            // `isError` result the daemon would have returned — and,
            // like dispatch, do it without touching the session.
            let refusal = json!({ "error": format!("unknown tool {name:?}") }).to_string();
            return Ok(tool_result(id, refusal, true));
        }
        self.ensure_registered().await?;
        let (bytes, is_error) = self.call_verb(name, args).await?;
        let text =
            String::from_utf8(bytes).map_err(|e| format!("{name} reply was not UTF-8: {e}"))?;
        Ok(tool_result(id, text, is_error))
    }

    /// Answer one JSON-RPC message: `Ok(None)` for a notification
    /// (never executed, never replied to — as over `/mcp`, where it
    /// draws a bare 202), `Ok(Some(reply))` for a request, `Err` when
    /// the daemon could not answer a `tools/call` (the caller in
    /// [`shim`] renders it as a JSON-RPC error for a request).
    pub async fn forward(&mut self, msg: &Value) -> Result<Option<Value>, String> {
        let Some(id) = msg.get("id").cloned() else {
            return Ok(None);
        };
        let method = msg.get("method").and_then(|m| m.as_str()).unwrap_or("");
        let reply = match method {
            "initialize" => {
                let client_version = msg
                    .pointer("/params/protocolVersion")
                    .and_then(|v| v.as_str())
                    .unwrap_or("2025-03-26");
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "protocolVersion": client_version,
                        "capabilities": { "tools": {} },
                        "serverInfo": { "name": "braind", "version": env!("CARGO_PKG_VERSION") },
                    }
                })
            }
            "ping" => json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
            "tools/list" => {
                json!({ "jsonrpc": "2.0", "id": id, "result": { "tools": tools::schemas() } })
            }
            "tools/call" => self.call_tool(id, msg).await?,
            other => rpc_error(id, -32601, &format!("unknown method {other:?}")),
        };
        Ok(Some(reply))
    }
}

/// Relay newline-delimited JSON-RPC from `input` through the shim to
/// `output`, one message at a time until `input` closes — the
/// bridge's loop, with the MCP edge owned locally: a line that does
/// not parse is a `-32700`, a request the daemon cannot answer is a
/// `-32000` naming the cause, a failed notification is stderr. The
/// process neither hangs nor exits on a down daemon.
pub async fn shim<R, W>(client: &mut ShimClient, input: R, mut output: W) -> std::io::Result<()>
where
    R: AsyncBufRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut lines = input.lines();
    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Err(e) => Some(rpc_error(Value::Null, -32700, &format!("parse error: {e}"))),
            Ok(msg) => match client.forward(&msg).await {
                Ok(reply) => reply,
                Err(e) => match msg.get("id") {
                    Some(id) => Some(rpc_error(id.clone(), -32000, &format!("braind: {e}"))),
                    None => {
                        eprintln!("braind shim: {e}");
                        None
                    }
                },
            },
        };
        if let Some(reply) = reply {
            output.write_all(format!("{reply}\n").as_bytes()).await?;
            output.flush().await?;
        }
    }
    Ok(())
}
