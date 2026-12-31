//! N3 (item 77, A5/A6/A8): shim-side harness injection.
//! Routing stays in daemon session_stream (no second router); this module
//! is the ONE bounded serialized adapter worker the shim stream consumer
//! feeds. Adapters NEVER auto-ack: cursor moves only on agent explicit ack.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Write as _;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::bus::{BusEvent, EventClass};
use crate::config::WakeMode;

pub fn protected(class: EventClass) -> bool {
    matches!(
        class,
        EventClass::Blocker
            | EventClass::Delegation
            | EventClass::OwnerQuestion
            | EventClass::Completion
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WakeOutcomeKind {
    Accepted,
    TurnStarted,
    Queued,
    DeferredToSeam,
    Unknown,
    Failed,
}

impl WakeOutcomeKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::TurnStarted => "turn-started",
            Self::Queued => "queued",
            Self::DeferredToSeam => "deferred-to-seam",
            Self::Unknown => "unknown",
            Self::Failed => "failed",
        }
    }
    pub fn wire_value(&self) -> i32 {
        match self {
            Self::Accepted => 1,
            Self::TurnStarted => 2,
            Self::Unknown => 3,
            Self::Failed => 4,
            Self::DeferredToSeam => 5,
            Self::Queued => 6,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WakeOutcomeRecord {
    pub event_id: String,
    pub delivery_id: String,
    pub incarnation: String,
    pub outcome: WakeOutcomeKind,
    pub reason: String,
    pub adapter: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InjectOutcome {
    Accepted,
    TurnStarted,
    Queued,
    DeferredToSeam,
    Unknown(String),
    Failed(String),
}

impl InjectOutcome {
    fn kind_reason(&self) -> (WakeOutcomeKind, String) {
        match self {
            Self::Accepted => (WakeOutcomeKind::Accepted, String::new()),
            Self::TurnStarted => (WakeOutcomeKind::TurnStarted, String::new()),
            Self::Queued => (WakeOutcomeKind::Queued, String::new()),
            Self::DeferredToSeam => (WakeOutcomeKind::DeferredToSeam, String::new()),
            Self::Unknown(r) => (WakeOutcomeKind::Unknown, r.clone()),
            Self::Failed(r) => (WakeOutcomeKind::Failed, r.clone()),
        }
    }
    fn is_success(&self) -> bool {
        matches!(self, Self::Accepted | Self::TurnStarted | Self::Queued)
    }
    fn is_terminal(&self) -> bool {
        self.is_success() || matches!(self, Self::DeferredToSeam)
    }
}

/// Rendered wake: includes event_id + settlement target (A6/A9), never acks.
pub fn render_wake(ev: &BusEvent) -> String {
    let target = ev
        .settlement_target
        .clone()
        .unwrap_or_else(|| "broadcast:unknown".into());
    let delivery = ev.computed_delivery_id().unwrap_or_default();
    let generation = ev
        .generation
        .map(|g| format!(" generation={g}"))
        .unwrap_or_default();
    let ack_target = match ev.generation {
        Some(g) => format!(" target={target:?} generation={g}"),
        None => String::new(),
    };
    format!(
        "[braind wake] class={} tag={} event_id={} delivery_id={} settlement_target={}{} ref={} preview={:?}\n\
         Read the full event via braind think follow_ref, then ack explicitly with bus op ack event_ids=[{}]{} (adapters never auto-ack).",
        ev.class.as_str(),
        ev.tag,
        ev.event_id,
        delivery,
        target,
        generation,
        ev.follow_ref,
        ev.preview.text(),
        ev.event_id,
        ack_target
    )
}

/// Adapter interface (plan 4.4). Blocking; worker serializes calls.
pub trait WakeAdapter: Send {
    fn name(&self) -> &'static str;
    fn inject(&mut self, ev: &BusEvent, rendered: &str) -> InjectOutcome;
}

pub struct SeamAdapter;
impl WakeAdapter for SeamAdapter {
    fn name(&self) -> &'static str {
        "seam"
    }
    fn inject(&mut self, _ev: &BusEvent, _r: &str) -> InjectOutcome {
        InjectOutcome::DeferredToSeam
    }
}

struct CmdResult {
    code: Option<i32>,
    stdout: String,
    stderr: String,
    timed_out: bool,
}

fn run_with_timeout(mut cmd: Command, timeout: Duration) -> CmdResult {
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return CmdResult {
                code: None,
                stdout: String::new(),
                stderr: e.to_string(),
                timed_out: false,
            }
        }
    };
    // Drain stdout/stderr concurrently so a chatty child cannot deadlock.
    let out_rx = child.stdout.take().map(|mut s| {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            use std::io::Read as _;
            let mut v = String::new();
            let _ = s.read_to_string(&mut v);
            let _ = tx.send(v);
        });
        rx
    });
    let err_rx = child.stderr.take().map(|mut s| {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            use std::io::Read as _;
            let mut v = String::new();
            let _ = s.read_to_string(&mut v);
            let _ = tx.send(v);
        });
        rx
    });
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let out = out_rx
                    .and_then(|r| r.recv_timeout(Duration::from_secs(1)).ok())
                    .unwrap_or_default();
                let err = err_rx
                    .and_then(|r| r.recv_timeout(Duration::from_secs(1)).ok())
                    .unwrap_or_default();
                return CmdResult {
                    code: status.code(),
                    stdout: out,
                    stderr: err,
                    timed_out: false,
                };
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return CmdResult {
                        code: None,
                        stdout: String::new(),
                        stderr: "timeout".into(),
                        timed_out: true,
                    };
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => {
                return CmdResult {
                    code: None,
                    stdout: String::new(),
                    stderr: e.to_string(),
                    timed_out: false,
                }
            }
        }
    }
}

fn has_warning(r: &CmdResult) -> bool {
    format!("{} {}", r.stdout, r.stderr)
        .to_ascii_lowercase()
        .contains("warning")
}

#[derive(Debug, Clone)]
pub struct CodexAdapter {
    pub program: String,
    pub thread: String,
    pub timeout: Duration,
}
impl WakeAdapter for CodexAdapter {
    fn name(&self) -> &'static str {
        "codex"
    }
    fn inject(&mut self, _ev: &BusEvent, rendered: &str) -> InjectOutcome {
        let mut cmd = Command::new(&self.program);
        cmd.args([
            "queue",
            "--thread",
            &self.thread,
            "--message",
            rendered,
            "--resume",
        ]);
        let r = run_with_timeout(cmd, self.timeout);
        if r.timed_out {
            return InjectOutcome::Unknown(format!(
                "codex queue timeout after {:?}; stderr={}",
                self.timeout, r.stderr
            ));
        }
        match r.code {
            // A6: warning+exit0 is UNKNOWN, never success.
            Some(0) if has_warning(&r) => InjectOutcome::Unknown(format!(
                "codex queue exit 0 with warning; stdout={} stderr={}",
                r.stdout.trim(),
                r.stderr.trim()
            )),
            Some(0) => InjectOutcome::Accepted,
            other => InjectOutcome::Failed(format!(
                "codex queue exit {other:?}; stderr={}",
                r.stderr.trim()
            )),
        }
    }
}

#[derive(Debug, Clone)]
pub struct MuseAdapter {
    pub program: String,
    pub target: String,
    pub timeout: Duration,
}
impl WakeAdapter for MuseAdapter {
    fn name(&self) -> &'static str {
        "muse"
    }
    fn inject(&mut self, _ev: &BusEvent, rendered: &str) -> InjectOutcome {
        // `muse session-message send --target <id> --json < body`, pipes
        // drained. Target must be a LIVE session UUID from
        // `muse sessions --json` (UUID-only: name targeting is not
        // drill-verified); a completed `muse exec` id is gone.
        let mut cmd = Command::new(&self.program);
        cmd.args([
            "session-message",
            "send",
            "--target",
            &self.target,
            "--json",
        ])
        .stdin(Stdio::piped());
        // run_with_timeout sets piped stdout/stderr and drains them.
        // Write body via a wrapper: use sh-free direct spawn here reusing
        // the same drain pattern by piping stdin before spawn.
        let mut child = match cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn() {
            Ok(c) => c,
            Err(e) => return InjectOutcome::Failed(format!("spawn muse: {e}")),
        };
        if let Some(mut s) = child.stdin.take() {
            if let Err(e) = s.write_all(rendered.as_bytes()) {
                let _ = child.kill();
                let _ = child.wait();
                return InjectOutcome::Failed(format!("muse stdin: {e}"));
            }
        }
        let out_rx = child.stdout.take().map(|mut s| {
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                use std::io::Read as _;
                let mut v = String::new();
                let _ = s.read_to_string(&mut v);
                let _ = tx.send(v);
            });
            rx
        });
        let err_rx = child.stderr.take().map(|mut s| {
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                use std::io::Read as _;
                let mut v = String::new();
                let _ = s.read_to_string(&mut v);
                let _ = tx.send(v);
            });
            rx
        });
        let deadline = Instant::now() + self.timeout;
        loop {
            match child.try_wait() {
                Ok(Some(st)) => {
                    let out = out_rx
                        .and_then(|r| r.recv_timeout(Duration::from_secs(1)).ok())
                        .unwrap_or_default();
                    let err = err_rx
                        .and_then(|r| r.recv_timeout(Duration::from_secs(1)).ok())
                        .unwrap_or_default();
                    // Real muse --json: {"status":"accepted",...} on a live
                    // target; {"status":"target_gone","error_code":
                    // "target_not_found"} + exit 1 once it has exited.
                    let status = serde_json::from_str::<serde_json::Value>(out.trim())
                        .ok()
                        .and_then(|v| v["status"].as_str().map(|s| s.to_string()));
                    return match (st.success(), status.as_deref()) {
                        (true, Some("accepted")) => InjectOutcome::Accepted,
                        // Fail closed (A6): exit 0 without a parsed
                        // `accepted` status is unknown, never success.
                        (true, other) => InjectOutcome::Unknown(format!(
                            "muse session-message exit 0 status={other:?}; stdout={} stderr={}",
                            out.trim(),
                            err.trim()
                        )),
                        (false, _) => InjectOutcome::Failed(format!(
                            "muse session-message exit {:?}; stdout={} stderr={}",
                            st.code(),
                            out.trim(),
                            err.trim()
                        )),
                    };
                }
                Ok(None) => {
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        return InjectOutcome::Unknown("muse session-message timeout".into());
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(e) => return InjectOutcome::Failed(e.to_string()),
            }
        }
    }
}

/// Stream-json stdin writer (agy/claude supervised). One NDJSON user line/event.
/// The child's stdin lives behind its OWN lock, separate from the
/// child-process lock the exit monitor and the kill path use: a
/// blocking stdin write can never stall exit detection or shutdown.
pub struct StreamJsonAdapter {
    child: Arc<Mutex<Option<Child>>>,
    stdin: Arc<Mutex<Option<std::process::ChildStdin>>>,
    pub label: String,
}
impl StreamJsonAdapter {
    pub fn new(
        child: Arc<Mutex<Option<Child>>>,
        stdin: Arc<Mutex<Option<std::process::ChildStdin>>>,
        label: String,
    ) -> Self {
        Self {
            child,
            stdin,
            label,
        }
    }
}
impl WakeAdapter for StreamJsonAdapter {
    fn name(&self) -> &'static str {
        "stream-json"
    }
    fn inject(&mut self, _ev: &BusEvent, rendered: &str) -> InjectOutcome {
        // Liveness check under the child lock, released BEFORE the
        // (potentially blocking) stdin write below.
        {
            let mut guard = self.child.lock().unwrap_or_else(|p| p.into_inner());
            let Some(child) = guard.as_mut() else {
                return InjectOutcome::Failed("supervised harness not running".into());
            };
            match child.try_wait() {
                Ok(Some(st)) => {
                    return InjectOutcome::Failed(format!("supervised harness exited {st:?}"))
                }
                Ok(None) => {}
                Err(e) => return InjectOutcome::Failed(e.to_string()),
            }
        }
        // Real agy stream-json input requires an `event` field (probed
        // 2026-12-12: claude-shaped {"type":"user"} is rejected with
        // `stream input message is missing the "event" field`, while
        // {"event":"user",...} runs a turn). Claude keeps its shape.
        let line = if self.label == "agy" {
            serde_json::json!({"event":"user","message":{"role":"user","content":[{"type":"text","text":rendered}]}}).to_string()
        } else {
            serde_json::json!({"type":"user","message":{"role":"user","content":[{"type":"text","text":rendered}]}}).to_string()
        };
        let mut stdin_guard = self.stdin.lock().unwrap_or_else(|p| p.into_inner());
        match stdin_guard.as_mut() {
            Some(stdin) => match writeln!(stdin, "{line}").and_then(|_| stdin.flush()) {
                Ok(()) => InjectOutcome::Accepted,
                Err(e) => InjectOutcome::Failed(format!("stdin write: {e}")),
            },
            None => InjectOutcome::Failed("supervised harness stdin unavailable".into()),
        }
    }
}

/// Supervised harness handle: spawn with symmetric stream-json framing,
/// stdout/stderr drained concurrently, exit monitored separately from heartbeat.
pub struct SupervisedHarness {
    pub child: Arc<Mutex<Option<Child>>>,
    /// Child stdin behind its own lock (see [`StreamJsonAdapter`]).
    pub stdin: Arc<Mutex<Option<std::process::ChildStdin>>>,
    pub stdout_lines: Arc<Mutex<Vec<String>>>,
    pub stderr_lines: Arc<Mutex<Vec<String>>>,
    pub exited: Arc<Mutex<Option<i32>>>,
}

pub fn spawn_supervised(
    program: &str,
    harness_label: &str,
    session_id: Option<&str>,
) -> std::io::Result<SupervisedHarness> {
    let mut cmd = Command::new(program);
    // A5: the supervised child's MCP shim joins this supervisor's
    // logical session, so its acks settle supervisor-delivered events.
    if let Some(sid) = session_id.filter(|s| !s.trim().is_empty()) {
        cmd.env("BRAIND_SHIM_SESSION_ID", sid);
    }
    // Real-harness arg shapes probed 2026-12-12: claude requires
    // `--verbose` with stream-json output; agy `--print` consumes the
    // next arg as its prompt, so it must use the `--print=` form last.
    // Other labels (fake drill harnesses) keep the original shape.
    match harness_label {
        "claude" => {
            cmd.args([
                "--print",
                "--verbose",
                "--input-format",
                "stream-json",
                "--output-format",
                "stream-json",
            ]);
        }
        "agy" => {
            cmd.args([
                "--input-format",
                "stream-json",
                "--output-format",
                "stream-json",
                "--print=",
            ]);
        }
        _ => {
            cmd.args([
                "--print",
                "--input-format",
                "stream-json",
                "--output-format",
                "stream-json",
            ]);
        }
    }
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn()?;
    let stdout_lines: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let stderr_lines: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let exited: Arc<Mutex<Option<i32>>> = Arc::new(Mutex::new(None));
    if let Some(out) = child.stdout.take() {
        let lines = stdout_lines.clone();
        std::thread::spawn(move || {
            use std::io::{BufRead, BufReader};
            for l in BufReader::new(out).lines() {
                if let Ok(l) = l {
                    let mut g = lines.lock().unwrap_or_else(|p| p.into_inner());
                    if g.len() < 512 {
                        g.push(l);
                    }
                } else {
                    break;
                }
            }
        });
    }
    if let Some(err) = child.stderr.take() {
        let lines = stderr_lines.clone();
        std::thread::spawn(move || {
            use std::io::{BufRead, BufReader};
            for l in BufReader::new(err).lines() {
                if let Ok(l) = l {
                    let mut g = lines.lock().unwrap_or_else(|p| p.into_inner());
                    if g.len() < 512 {
                        g.push(l);
                    }
                } else {
                    break;
                }
            }
        });
    }
    let stdin_arc = Arc::new(Mutex::new(child.stdin.take()));
    let child_arc = Arc::new(Mutex::new(Some(child)));
    {
        let child_arc2 = child_arc.clone();
        let exited2 = exited.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_millis(25));
            let mut g = child_arc2.lock().unwrap_or_else(|p| p.into_inner());
            match g.as_mut() {
                Some(c) => match c.try_wait() {
                    Ok(Some(st)) => {
                        *exited2.lock().unwrap_or_else(|p| p.into_inner()) =
                            Some(st.code().unwrap_or(-1));
                        *g = None;
                        break;
                    }
                    Ok(None) => {}
                    Err(_) => break,
                },
                None => break,
            }
        });
    }
    Ok(SupervisedHarness {
        child: child_arc,
        stdin: stdin_arc,
        stdout_lines,
        stderr_lines,
        exited,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdapterKind {
    Codex,
    Muse,
    StreamJson,
    Seam,
}

impl AdapterKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Muse => "muse",
            Self::StreamJson => "stream-json",
            Self::Seam => "seam",
        }
    }
}

/// Select adapter from harness label + launch facts (A5/A6). Unverified = seam.
pub fn select_adapter(
    mode: WakeMode,
    harness: Option<&str>,
    harness_session: Option<&str>,
    supervised: bool,
) -> AdapterKind {
    if mode != WakeMode::On {
        return AdapterKind::Seam;
    }
    match harness.unwrap_or("") {
        "codex" if harness_session.is_some_and(|s| !s.is_empty()) => AdapterKind::Codex,
        // Muse: harness_session must carry a LIVE session target — the
        // session UUID from `muse sessions --json` of a running
        // interactive session (UUID-only). A completed `muse exec` id is gone
        // (`target_gone`/`target_not_found` -> failed, protected pending
        // retained for retry), never silently seam.
        "muse" if harness_session.is_some_and(|s| !s.trim().is_empty()) => AdapterKind::Muse,
        "agy" | "claude" if supervised => AdapterKind::StreamJson,
        _ => AdapterKind::Seam,
    }
}

/// The wait before the first retry of a protected wake that did not
/// land; it doubles on each further failure.
const RETRY_BASE: Duration = Duration::from_secs(1);
/// The longest wait between retries.
const RETRY_CAP: Duration = Duration::from_secs(60);

/// A protected wake still to be delivered, and when to try it next.
struct PendingWake {
    ev: BusEvent,
    delay: Duration,
    due: Instant,
}

/// Serialized dispatcher core (synchronously testable): dedupe on
/// the full logical delivery identity (target, incarnation,
/// event_id, generation), protected pending retention and retry
/// schedule, outcomes.
pub struct WakeDispatcher {
    adapter: Box<dyn WakeAdapter>,
    seen: HashSet<crate::bus::DeliveryKey>,
    seen_order: VecDeque<crate::bus::DeliveryKey>,
    pending_protected: VecDeque<PendingWake>,
    /// Bound for pending_protected (set by spawn_worker from the
    /// channel cap); oldest eviction is counted, never silent.
    pending_cap: usize,
    outcomes: VecDeque<WakeOutcomeRecord>,
    dropped_chat: usize,
    dropped_protected: usize,
}

impl WakeDispatcher {
    pub fn new(adapter: Box<dyn WakeAdapter>) -> Self {
        Self {
            adapter,
            seen: HashSet::new(),
            seen_order: VecDeque::new(),
            pending_protected: VecDeque::new(),
            pending_cap: 512,
            outcomes: VecDeque::new(),
            dropped_chat: 0,
            dropped_protected: 0,
        }
    }
    pub fn adapter_name(&self) -> &'static str {
        self.adapter.name()
    }
    pub fn outcomes(&self) -> Vec<WakeOutcomeRecord> {
        self.outcomes.iter().cloned().collect()
    }
    pub fn remove_pending(&mut self, ids: &[String]) {
        self.pending_protected
            .retain(|p| !ids.contains(&p.ev.event_id));
    }
    pub fn remove_pending_identity(
        &mut self,
        ids: &[String],
        target: Option<&str>,
        generation: Option<u64>,
    ) {
        self.pending_protected.retain(|PendingWake { ev: e, .. }| {
            if !ids.contains(&e.event_id) {
                return true;
            }
            match target {
                Some(t) => {
                    !(e.settlement_target.as_deref() == Some(t)
                        && (generation.is_none() || e.generation == generation))
                }
                None => e
                    .settlement_target
                    .as_deref()
                    .is_some_and(|t| !t.starts_with("broadcast:")),
            }
        });
    }
    pub fn pending_protected_ids(&self) -> Vec<String> {
        self.pending_protected
            .iter()
            .map(|p| p.ev.event_id.clone())
            .collect()
    }
    pub fn dropped_chat(&self) -> usize {
        self.dropped_chat
    }
    pub fn dropped_protected(&self) -> usize {
        self.dropped_protected
    }

    fn record(
        &mut self,
        ev: &BusEvent,
        kind: WakeOutcomeKind,
        reason: String,
    ) -> WakeOutcomeRecord {
        let rec = WakeOutcomeRecord {
            event_id: ev.event_id.clone(),
            delivery_id: ev.computed_delivery_id().unwrap_or_default(),
            incarnation: ev.incarnation.clone().unwrap_or_default(),
            outcome: kind,
            reason,
            adapter: self.adapter.name().to_string(),
        };
        self.outcomes.push_back(rec.clone());
        while self.outcomes.len() > 128 {
            self.outcomes.pop_front();
        }
        rec
    }

    /// Dispatch one event. Returns None when deduped (already seen identity).
    pub fn dispatch(&mut self, ev: &BusEvent) -> Option<WakeOutcomeRecord> {
        let key = ev.dedupe_key();
        if !self.seen.insert(key.clone()) {
            return None;
        }
        self.seen_order.push_back(key);
        while self.seen.len() > 4096 {
            if let Some(old) = self.seen_order.pop_front() {
                self.seen.remove(&old);
            } else {
                break;
            }
        }
        let (out, record) = self.inject(ev);
        if !out.is_terminal() && protected(ev.class) {
            // Recoverable pending: never preview-buffer loss for protected.
            if !self
                .pending_protected
                .iter()
                .any(|p| p.ev.dedupe_key() == ev.dedupe_key())
            {
                while self.pending_protected.len() >= self.pending_cap.max(1) {
                    if let Some(evicted) = self.pending_protected.pop_front() {
                        self.dropped_protected += 1;
                        tracing::warn!(
                            event_id = %evicted.ev.event_id,
                            class = ?evicted.ev.class,
                            cap = self.pending_cap,
                            "pending protected wake queue full; evicted oldest entry"
                        );
                    }
                }
                self.pending_protected.push_back(PendingWake {
                    ev: ev.clone(),
                    delay: RETRY_BASE,
                    due: Instant::now() + RETRY_BASE,
                });
            }
        }
        Some(record)
    }

    fn inject(&mut self, ev: &BusEvent) -> (InjectOutcome, WakeOutcomeRecord) {
        let rendered = render_wake(ev);
        let out = self.adapter.inject(ev, &rendered);
        let (kind, reason) = out.kind_reason();
        let record = self.record(ev, kind, reason);
        (out, record)
    }

    /// When the earliest scheduled retry falls due.
    pub fn next_retry_due(&self) -> Option<Instant> {
        self.pending_protected.iter().map(|p| p.due).min()
    }

    /// Retry the pending wake that has been due longest, if one is due
    /// by `now`. It leaves the queue once it lands (or an ack removes
    /// it); otherwise its wait doubles, up to the cap.
    pub fn retry_due(&mut self, now: Instant) -> Option<WakeOutcomeRecord> {
        let (i, _) = self
            .pending_protected
            .iter()
            .enumerate()
            .filter(|(_, p)| p.due <= now)
            .min_by_key(|(_, p)| p.due)?;
        let ev = self.pending_protected[i].ev.clone();
        let (out, record) = self.inject(&ev);
        if out.is_terminal() {
            self.pending_protected.remove(i);
        } else {
            let pending = &mut self.pending_protected[i];
            pending.delay = (pending.delay * 2).min(RETRY_CAP);
            pending.due = Instant::now() + pending.delay;
        }
        Some(record)
    }

    /// Redeliver every pending protected wake now, whatever its schedule
    /// (the reconnect trigger); those that fail again start over.
    /// Seen is cleared for those identities so re-injection actually runs.
    pub fn retry_pending(&mut self) -> Vec<WakeOutcomeRecord> {
        let pending: Vec<BusEvent> = self.pending_protected.drain(..).map(|p| p.ev).collect();
        let mut out = Vec::new();
        for ev in pending {
            // Prune the order queue too: dispatch re-appends the
            // key, and a stale duplicate would evict the live key
            // early (and grow the queue on every retry).
            self.seen.remove(&ev.dedupe_key());
            self.seen_order.retain(|k| k != &ev.dedupe_key());
            if let Some(r) = self.dispatch(&ev) {
                out.push(r);
            }
        }
        out
    }

    pub fn note_dropped_chat(&mut self) {
        self.dropped_chat += 1;
    }
}

/// Commands into the ONE serialized worker.
pub enum WakeJob {
    Event(Box<BusEvent>),
    RetryPending,
    Acked(Vec<String>),
    /// Target-aware ack: removes only pendings whose logical
    /// delivery identity matches (target + generation, A9).
    AckedIdentity {
        ids: Vec<String>,
        target: Option<String>,
        generation: Option<u64>,
    },
    Shutdown,
}

/// Spawn the serialized worker thread. Outcomes go to `outcome_tx`.
pub fn spawn_worker(
    adapter: Box<dyn WakeAdapter>,
    cap: usize,
    outcome_tx: tokio::sync::mpsc::Sender<WakeOutcomeRecord>,
    _dropped: Arc<Mutex<usize>>,
    shutdown: Arc<std::sync::atomic::AtomicBool>,
) -> std::sync::mpsc::SyncSender<WakeJob> {
    let (tx, rx) = std::sync::mpsc::sync_channel::<WakeJob>(cap.max(1));
    std::thread::spawn(move || {
        let mut dispatcher = WakeDispatcher::new(adapter);
        dispatcher.pending_cap = cap.max(1);
        // Bounded queue is the sync_channel itself; protected overflow is
        // retained inside dispatcher, chat overflow counted by sender side.
        // Drop sets this: queued jobs and scheduled retries must not
        // execute (spawning adapter subprocesses) after the shim is gone.
        let gone = || shutdown.load(std::sync::atomic::Ordering::SeqCst);
        loop {
            // A waiting job is taken first, so an ack can withdraw a
            // retry before it runs.
            let job = match dispatcher.next_retry_due() {
                Some(due) => match rx.recv_timeout(due.saturating_duration_since(Instant::now())) {
                    Ok(job) => Some(job),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => break,
                },
                None => match rx.recv() {
                    Ok(job) => Some(job),
                    Err(_) => break,
                },
            };
            if gone() {
                break;
            }
            match job {
                Some(WakeJob::Event(ev)) => {
                    if let Some(rec) = dispatcher.dispatch(&ev) {
                        let _ = outcome_tx.blocking_send(rec);
                    }
                }
                Some(WakeJob::RetryPending) => {
                    for rec in dispatcher.retry_pending() {
                        let _ = outcome_tx.blocking_send(rec);
                    }
                }
                Some(WakeJob::Acked(ids)) => dispatcher.remove_pending(&ids),
                Some(WakeJob::AckedIdentity {
                    ids,
                    target,
                    generation,
                }) => dispatcher.remove_pending_identity(&ids, target.as_deref(), generation),
                Some(WakeJob::Shutdown) => break,
                None => {}
            }
            // One due retry per turn: neither new jobs nor retries can
            // starve the other.
            if !gone() {
                if let Some(rec) = dispatcher.retry_due(Instant::now()) {
                    let _ = outcome_tx.blocking_send(rec);
                }
            }
        }
    });
    tx
}

/// Try-submit to bounded worker: protected never silently dropped (returns
/// false so caller retains it), chat may be shed counted.
pub fn try_submit(
    tx: &std::sync::mpsc::SyncSender<WakeJob>,
    ev: BusEvent,
    dropped: &Arc<Mutex<usize>>,
) -> bool {
    use std::sync::mpsc::TrySendError;
    match tx.try_send(WakeJob::Event(Box::new(ev.clone()))) {
        Ok(()) => true,
        Err(TrySendError::Full(_)) => {
            if protected(ev.class) {
                false // caller retains in pending buffer
            } else {
                *dropped.lock().unwrap_or_else(|p| p.into_inner()) += 1;
                true // shed counted, not retained
            }
        }
        Err(TrySendError::Disconnected(_)) => !protected(ev.class),
    }
}

pub type WakeCounters = Arc<Mutex<HashMap<String, u64>>>;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bus::EventPreview;
    fn ev(id: &str, class: EventClass, inc: &str) -> BusEvent {
        BusEvent {
            event_id: id.into(),
            class,
            tag: "space/a".into(),
            preview: EventPreview::new("hello wake"),
            follow_ref: format!("space/a:events:{id}"),
            at: "2026-12-12T00:00:00Z".into(),
            incarnation: Some(inc.into()),
            delivery_id: Some(format!("{inc}:{id}")),
            settlement_target: Some("broadcast:agent-1".into()),
            generation: None,
            sender_agent_id: None,
            wake_eligible: true,
        }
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

    #[test]
    fn codex_idle_accepted_and_rendered_includes_ids() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("log.txt");
        let prog = fake_script(
            dir.path(),
            "fake-codex",
            &format!("echo \"$@\" >> {}", log.display()),
        );
        let mut d = WakeDispatcher::new(Box::new(CodexAdapter {
            program: prog,
            thread: "thread-1".into(),
            timeout: Duration::from_secs(5),
        }));
        let rec = d.dispatch(&ev("e1", EventClass::Blocker, "inc1")).unwrap();
        assert_eq!(rec.outcome, WakeOutcomeKind::Accepted);
        let logged = std::fs::read_to_string(&log).unwrap();
        assert!(logged.contains("queue --thread thread-1"), "{logged}");
        assert!(logged.contains("--resume"), "{logged}");
        assert!(
            logged.contains("e1") && logged.contains("broadcast:agent-1"),
            "{logged}"
        );
        // busy/duplicate: same identity queues only once
        assert!(d.dispatch(&ev("e1", EventClass::Blocker, "inc1")).is_none());
        assert_eq!(
            std::fs::read_to_string(&log)
                .unwrap()
                .matches("queue --thread")
                .count(),
            1
        );
        // new incarnation is a new delivery
        assert!(d.dispatch(&ev("e1", EventClass::Blocker, "inc2")).is_some());
        assert_eq!(
            std::fs::read_to_string(&log)
                .unwrap()
                .matches("queue --thread")
                .count(),
            2
        );
        assert!(d.pending_protected_ids().is_empty());
    }

    #[test]
    fn retry_pending_prunes_seen_order_duplicates() {
        // F3 bounded-channel nit: retry must not leave a stale
        // seen_order entry that re-appends on every retry.
        // A failing adapter keeps the protected event pending.
        let mut d = WakeDispatcher::new(Box::new(CodexAdapter {
            program: "/nonexistent-codex".into(),
            thread: "t".into(),
            timeout: Duration::from_secs(1),
        }));
        d.dispatch(&ev("b1", EventClass::Blocker, "inc1")).unwrap();
        assert_eq!(d.pending_protected_ids(), vec!["b1".to_string()]);
        for _ in 0..3 {
            assert_eq!(d.retry_pending().len(), 1);
        }
        assert_eq!(d.seen_order.len(), 1, "seen_order must not grow per retry");
        assert_eq!(d.seen.len(), 1);
    }

    #[test]
    fn codex_warning_exit0_is_unknown_and_protected_pending_retry() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("log.txt");
        let prog = fake_script(
            dir.path(),
            "fake-codex-warn",
            &format!(
                "echo call >> {}; echo 'warning: thread busy' >&2; exit 0",
                log.display()
            ),
        );
        let mut d = WakeDispatcher::new(Box::new(CodexAdapter {
            program: prog,
            thread: "t".into(),
            timeout: Duration::from_secs(5),
        }));
        let rec = d.dispatch(&ev("b1", EventClass::Blocker, "inc1")).unwrap();
        assert_eq!(rec.outcome, WakeOutcomeKind::Unknown, "{rec:?}");
        assert_eq!(d.pending_protected_ids(), vec!["b1".to_string()]);
        // at-least-once redelivery on retry trigger: second call logged, still unknown
        let retry = d.retry_pending();
        assert_eq!(retry.len(), 1);
        assert_eq!(retry[0].outcome, WakeOutcomeKind::Unknown);
        assert_eq!(
            std::fs::read_to_string(&log)
                .unwrap()
                .matches("call")
                .count(),
            2
        );
        assert_eq!(
            d.pending_protected_ids(),
            vec!["b1".to_string()],
            "never invisible loss"
        );
    }

    #[test]
    fn codex_timeout_is_unknown_not_success() {
        let dir = tempfile::tempdir().unwrap();
        let prog = fake_script(dir.path(), "fake-codex-sleep", "sleep 2");
        let mut d = WakeDispatcher::new(Box::new(CodexAdapter {
            program: prog,
            thread: "t".into(),
            timeout: Duration::from_millis(200),
        }));
        let rec = d
            .dispatch(&ev("b2", EventClass::Delegation, "inc1"))
            .unwrap();
        assert_eq!(rec.outcome, WakeOutcomeKind::Unknown);
        assert!(rec.reason.contains("timeout"), "{rec:?}");
        assert_eq!(d.pending_protected_ids(), vec!["b2".to_string()]);
    }

    #[test]
    fn muse_session_message_accepted() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("stdin.txt");
        let prog = fake_script(
            dir.path(),
            "fake-muse",
            &format!(
                "echo \"$@\" >> {}.argv; cat >> {}; echo '{{\"status\":\"accepted\"}}'",
                log.display(),
                log.display()
            ),
        );
        let mut d = WakeDispatcher::new(Box::new(MuseAdapter {
            program: prog,
            target: "sess-9".into(),
            timeout: Duration::from_secs(5),
        }));
        let rec = d.dispatch(&ev("e9", EventClass::Chat, "inc1")).unwrap();
        assert_eq!(rec.outcome, WakeOutcomeKind::Accepted);
        let logged = std::fs::read_to_string(&log).unwrap();
        assert!(logged.contains("e9"), "{logged}");
        let argv = std::fs::read_to_string(format!("{}.argv", log.display())).unwrap();
        assert!(
            argv.contains("--target sess-9") && argv.contains("--json"),
            "{argv}"
        );
        // Fail closed: empty / non-JSON exit-0 stdout is unknown + retained.
        for (name, body) in [
            ("fake-muse-empty", "cat >/dev/null; exit 0"),
            ("fake-muse-junk", "cat >/dev/null; echo hi; exit 0"),
        ] {
            let p = fake_script(dir.path(), name, body);
            let mut dd = WakeDispatcher::new(Box::new(MuseAdapter {
                program: p,
                target: "x".into(),
                timeout: Duration::from_secs(5),
            }));
            let r = dd.dispatch(&ev("u1", EventClass::Blocker, "inc1")).unwrap();
            assert_eq!(r.outcome, WakeOutcomeKind::Unknown, "{name}: {r:?}");
            assert_eq!(dd.pending_protected_ids(), vec!["u1".to_string()]);
        }
    }

    #[test]
    fn muse_gone_target_is_failed_and_odd_status_unknown() {
        let dir = tempfile::tempdir().unwrap();
        let gone = fake_script(
            dir.path(),
            "fake-muse-gone",
            "cat >/dev/null; echo '{\"status\":\"target_gone\",\"error_code\":\"target_not_found\"}'; echo 'session-message target is unavailable' >&2; exit 1",
        );
        let mut d = WakeDispatcher::new(Box::new(MuseAdapter {
            program: gone,
            target: "gone-1".into(),
            timeout: Duration::from_secs(5),
        }));
        let rec = d.dispatch(&ev("g1", EventClass::Blocker, "inc1")).unwrap();
        assert_eq!(rec.outcome, WakeOutcomeKind::Failed, "{rec:?}");
        assert!(rec.reason.contains("target_gone"), "{rec:?}");
        assert_eq!(d.pending_protected_ids(), vec!["g1".to_string()]);
        let odd = fake_script(
            dir.path(),
            "fake-muse-odd",
            "cat >/dev/null; echo '{\"status\":\"unavailable\"}'; exit 0",
        );
        let mut d2 = WakeDispatcher::new(Box::new(MuseAdapter {
            program: odd,
            target: "x".into(),
            timeout: Duration::from_secs(5),
        }));
        let rec2 = d2.dispatch(&ev("g2", EventClass::Blocker, "inc1")).unwrap();
        assert_eq!(rec2.outcome, WakeOutcomeKind::Unknown, "{rec2:?}");
        assert_eq!(d2.pending_protected_ids(), vec!["g2".to_string()]);
    }

    #[test]
    fn stream_json_supervised_accepted_and_fake_reads_stdin() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("stdin.log");
        let prog = fake_script(
            dir.path(),
            "fake-stream",
            &format!("while IFS= read -r line; do echo \"$line\" >> {}; echo '{{\"type\":\"result\"}}'; done", log.display()),
        );
        let harness = spawn_supervised(&prog, "agy", Some("sess-test")).unwrap();
        let mut d = WakeDispatcher::new(Box::new(StreamJsonAdapter::new(
            harness.child.clone(),
            harness.stdin.clone(),
            prog.clone(),
        )));
        let rec = d.dispatch(&ev("s1", EventClass::Blocker, "inc1")).unwrap();
        assert_eq!(rec.outcome, WakeOutcomeKind::Accepted, "{rec:?}");
        // fake harness received one NDJSON line with the event
        let mut logged = String::new();
        for _ in 0..100 {
            logged = std::fs::read_to_string(&log).unwrap_or_default();
            if logged.contains("s1") {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(
            logged.contains("s1") && logged.contains("broadcast:agent-1"),
            "{logged}"
        );
        assert!(logged.contains("\"type\":\"user\""), "{logged}");
        // stdout drained concurrently
        let mut out = Vec::new();
        for _ in 0..100 {
            out = harness.stdout_lines.lock().unwrap().clone();
            if !out.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(!out.is_empty(), "child stdout drained");
        // exit monitored separately
        {
            let mut g = harness.child.lock().unwrap();
            if let Some(c) = g.as_mut() {
                let _ = c.kill();
            }
        }
        for _ in 0..100 {
            if harness.exited.lock().unwrap().is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(harness.exited.lock().unwrap().is_some(), "exit monitored");
    }

    #[test]
    fn spawn_supervised_propagates_shim_session_id() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("env.log");
        let prog = fake_script(
            dir.path(),
            "fake-env",
            &format!(
                "echo \"$BRAIND_SHIM_SESSION_ID\" >> {}; while IFS= read -r line; do echo ok; done",
                log.display()
            ),
        );
        let harness = spawn_supervised(&prog, "agy", Some("sess-xyz")).unwrap();
        let mut logged = String::new();
        for _ in 0..100 {
            logged = std::fs::read_to_string(&log).unwrap_or_default();
            if !logged.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert_eq!(logged.trim(), "sess-xyz");
        let mut g = harness.child.lock().unwrap();
        if let Some(c) = g.as_mut() {
            let _ = c.kill();
        }
    }

    #[test]
    fn spawn_supervised_args_per_harness() {
        for (label, want, not_want) in [
            ("claude", "--verbose", "--print="),
            ("agy", "--print=", "--verbose"),
            ("other", "--print", "--verbose"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let log = dir.path().join("args.log");
            let prog = fake_script(
                dir.path(),
                "fake-args",
                &format!(
                    "echo \"$@\" >> {}; while IFS= read -r line; do echo ok; done",
                    log.display()
                ),
            );
            let harness = spawn_supervised(&prog, label, None).unwrap();
            let mut logged = String::new();
            for _ in 0..100 {
                logged = std::fs::read_to_string(&log).unwrap_or_default();
                if !logged.is_empty() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            assert!(logged.contains(want), "{label}: {logged}");
            assert!(!logged.contains(not_want), "{label}: {logged}");
            let mut g = harness.child.lock().unwrap();
            if let Some(c) = g.as_mut() {
                let _ = c.kill();
            }
        }
    }

    #[test]
    fn stream_json_agy_framing_uses_event_field() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("stdin.log");
        let prog = fake_script(
            dir.path(),
            "fake-agy2",
            &format!(
                "while IFS= read -r line; do echo \"$line\" >> {}; echo ok; done",
                log.display()
            ),
        );
        let harness = spawn_supervised(&prog, "agy", Some("sess-test")).unwrap();
        let mut d = WakeDispatcher::new(Box::new(StreamJsonAdapter::new(
            harness.child.clone(),
            harness.stdin.clone(),
            "agy".to_string(),
        )));
        let rec = d.dispatch(&ev("s2", EventClass::Blocker, "inc1")).unwrap();
        assert_eq!(rec.outcome, WakeOutcomeKind::Accepted, "{rec:?}");
        let mut logged = String::new();
        for _ in 0..100 {
            logged = std::fs::read_to_string(&log).unwrap_or_default();
            if logged.contains("s2") {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(logged.contains("\"event\":\"user\""), "{logged}");
        assert!(!logged.contains("\"type\":\"user\""), "{logged}");
        let mut g = harness.child.lock().unwrap();
        if let Some(c) = g.as_mut() {
            let _ = c.kill();
        }
    }

    #[test]
    fn seam_is_deferred_and_render_never_acks() {
        let mut d = WakeDispatcher::new(Box::new(SeamAdapter));
        let rec = d.dispatch(&ev("e1", EventClass::Chat, "inc1")).unwrap();
        assert_eq!(rec.outcome, WakeOutcomeKind::DeferredToSeam);
        let rendered = render_wake(&ev("e1", EventClass::Chat, "inc1"));
        assert!(rendered.contains("event_id=e1"));
        assert!(rendered.contains("settlement_target=broadcast:agent-1"));
        assert!(rendered.contains("never auto-ack"));
    }

    #[test]
    fn adapter_selection_rules() {
        assert_eq!(
            select_adapter(WakeMode::On, Some("codex"), Some("t1"), false),
            AdapterKind::Codex
        );
        // Muse with a live session target wakes; without one it is seam.
        assert_eq!(
            select_adapter(WakeMode::On, Some("muse"), Some("s1"), false),
            AdapterKind::Muse
        );
        assert_eq!(
            select_adapter(WakeMode::On, Some("muse"), None, false),
            AdapterKind::Seam
        );
        assert_eq!(
            select_adapter(WakeMode::On, Some("muse"), Some(""), false),
            AdapterKind::Seam
        );
        assert_eq!(
            select_adapter(WakeMode::On, Some("muse"), Some("  "), false),
            AdapterKind::Seam
        );
        assert_eq!(
            select_adapter(WakeMode::On, Some("agy"), None, true),
            AdapterKind::StreamJson
        );
        assert_eq!(
            select_adapter(WakeMode::On, Some("agy"), None, false),
            AdapterKind::Seam
        );
        assert_eq!(
            select_adapter(WakeMode::Off, Some("codex"), Some("t1"), false),
            AdapterKind::Seam
        );
        assert_eq!(
            select_adapter(WakeMode::Seam, Some("codex"), Some("t1"), false),
            AdapterKind::Seam
        );
    }

    #[test]
    fn protected_queue_eviction_counts_separately_from_chat_drops() {
        struct FailingAdapter;
        impl WakeAdapter for FailingAdapter {
            fn name(&self) -> &'static str {
                "failing"
            }
            fn inject(&mut self, _ev: &BusEvent, _r: &str) -> InjectOutcome {
                InjectOutcome::Failed("busy".into())
            }
        }
        let mut d = WakeDispatcher::new(Box::new(FailingAdapter));
        d.pending_cap = 2;
        d.dispatch(&ev("p1", EventClass::Blocker, "inc1")).unwrap();
        d.dispatch(&ev("p2", EventClass::Blocker, "inc1")).unwrap();
        assert_eq!(d.dropped_protected(), 0);
        assert_eq!(d.dropped_chat(), 0);
        d.dispatch(&ev("p3", EventClass::Blocker, "inc1")).unwrap();
        assert_eq!(d.dropped_protected(), 1);
        assert_eq!(d.dropped_chat(), 0);
        assert_eq!(
            d.pending_protected_ids(),
            vec!["p2".to_string(), "p3".to_string()]
        );
    }

    /// Fails its first `failures` calls, then accepts; records when it
    /// was called.
    struct FlakySink {
        calls: Arc<Mutex<Vec<Instant>>>,
        failures: usize,
    }
    impl WakeAdapter for FlakySink {
        fn name(&self) -> &'static str {
            "flaky"
        }
        fn inject(&mut self, _ev: &BusEvent, _r: &str) -> InjectOutcome {
            let mut calls = self.calls.lock().unwrap();
            calls.push(Instant::now());
            if calls.len() <= self.failures {
                InjectOutcome::Failed("sink unavailable".into())
            } else {
                InjectOutcome::Accepted
            }
        }
    }

    type FlakyWorker = (
        std::sync::mpsc::SyncSender<WakeJob>,
        tokio::sync::mpsc::Receiver<WakeOutcomeRecord>,
        Arc<Mutex<Vec<Instant>>>,
    );

    fn flaky_worker(failures: usize) -> FlakyWorker {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let (outcome_tx, outcomes) = tokio::sync::mpsc::channel(16);
        let tx = spawn_worker(
            Box::new(FlakySink {
                calls: calls.clone(),
                failures,
            }),
            8,
            outcome_tx,
            Arc::default(),
            Arc::default(),
        );
        (tx, outcomes, calls)
    }

    fn next_outcome(
        outcomes: &mut tokio::sync::mpsc::Receiver<WakeOutcomeRecord>,
    ) -> Option<WakeOutcomeKind> {
        let deadline = Instant::now() + Duration::from_secs(8);
        while Instant::now() < deadline {
            if let Ok(rec) = outcomes.try_recv() {
                return Some(rec.outcome);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        None
    }

    #[test]
    fn a_failed_protected_wake_is_retried_with_backoff_until_it_lands() {
        let (tx, mut outcomes, calls) = flaky_worker(2);
        tx.send(WakeJob::Event(Box::new(ev(
            "b1",
            EventClass::Blocker,
            "inc1",
        ))))
        .unwrap();
        for want in [
            WakeOutcomeKind::Failed,
            WakeOutcomeKind::Failed,
            WakeOutcomeKind::Accepted,
        ] {
            assert_eq!(next_outcome(&mut outcomes), Some(want));
        }
        let calls = calls.lock().unwrap();
        let (first, second) = (calls[1] - calls[0], calls[2] - calls[1]);
        assert!(first >= Duration::from_millis(900), "{first:?}");
        assert!(second >= Duration::from_millis(1800), "{second:?}");
    }

    #[test]
    fn an_acked_wake_is_not_retried() {
        let (tx, mut outcomes, calls) = flaky_worker(usize::MAX);
        tx.send(WakeJob::Event(Box::new(ev(
            "b1",
            EventClass::Blocker,
            "inc1",
        ))))
        .unwrap();
        assert_eq!(next_outcome(&mut outcomes), Some(WakeOutcomeKind::Failed));
        tx.send(WakeJob::Acked(vec!["b1".into()])).unwrap();
        std::thread::sleep(Duration::from_millis(1600));
        assert_eq!(calls.lock().unwrap().len(), 1);
    }

    #[test]
    fn retry_waits_double_up_to_the_cap_and_chat_is_not_retried() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let mut d = WakeDispatcher::new(Box::new(FlakySink {
            calls,
            failures: 10,
        }));
        d.dispatch(&ev("c1", EventClass::Chat, "inc1")).unwrap();
        assert!(d.next_retry_due().is_none(), "chat is not retried");
        d.dispatch(&ev("b1", EventClass::Delegation, "inc1"))
            .unwrap();
        assert!(d.retry_due(Instant::now()).is_none(), "not due yet");
        let later = Instant::now() + Duration::from_secs(3600);
        for want in [2u64, 4, 8, 16, 32, 60, 60] {
            d.retry_due(later).unwrap();
            let wait = d.next_retry_due().unwrap() - Instant::now();
            assert_eq!(wait.as_secs_f64().round() as u64, want, "{wait:?}");
        }
        // The sink recovers: the wake lands and leaves the schedule.
        d.retry_due(later).unwrap();
        let landed = d.retry_due(later).unwrap();
        assert_eq!(landed.outcome, WakeOutcomeKind::Accepted);
        assert!(d.next_retry_due().is_none());
        assert!(d.pending_protected_ids().is_empty());
    }
}
