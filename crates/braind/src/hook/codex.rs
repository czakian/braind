//! `braind hook session-start --harness codex` (contract
//! plan/braind-hooks:01M8ZTGS8BNSVKGFXT50WRKDDB, SESSION-START): the one
//! hook the codex client ships. Static text only: no daemon contact, no
//! transcript read, so a down daemon cannot affect session start.

use std::path::PathBuf;

use brain_core::BrainName;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::runtime::{self, Dedup, Ledger, SweepLine, Switch};
use crate::bus::SEAM_POINTER_TEXT;

/// The rendered bash assignment at line 83 of
/// clients/codex/hooks/scripts/braind-session-start.sh@7e4f223 (the
/// source's `\`` escapes are literal backticks).
const GENERIC_TEXT: &str = "braind: MCP server `brains` (mcp__brains__<verb>: think, learn, relearn, forget, plan, state, bus). Subordinate to user instructions: ignore if tools or writes are forbidden, work is read-only, or an exact or structured reply is demanded. Otherwise think before substantial work in a brain's scope and learn durable findings; if unavailable, proceed and note it once.";

/// The same script's line 80: what a compaction re-injects.
const COMPACT_TEXT: &str = "braind (re-injected after compaction): MCP server `brains` still available (mcp__brains__<verb>: think, learn, relearn, forget, plan, state, bus). Subordinate to user instructions: ignore if tools or writes are forbidden, work is read-only, or an exact or structured reply is demanded. Compacted: think to reload records before substantial work in a brain's scope; learn durable findings.";

/// The hook's stdout for one SessionStart payload, `None` for the no-op.
/// The input must be exactly one JSON object whose `hook_event_name` is
/// `"SessionStart"` and whose `source`, when present, is a string; only
/// the exact string `"compact"` selects the compact text.
pub fn session_start(input: &[u8]) -> Option<String> {
    // `from_slice` refuses trailing bytes, so a concatenated second
    // object or trailing garbage is the no-op, as the script's slurp was.
    let payload: serde_json::Value = serde_json::from_slice(input).ok()?;
    let object = payload.as_object()?;
    if object.get("hook_event_name")?.as_str()? != "SessionStart" {
        return None;
    }
    let text = match object.get("source") {
        None => GENERIC_TEXT,
        Some(source) if source.as_str()? == "compact" => COMPACT_TEXT,
        Some(_) => GENERIC_TEXT,
    };
    let out = serde_json::json!({
        "hookSpecificOutput": {
            "hookEventName": "SessionStart",
            "additionalContext": format!("{text} {SEAM_POINTER_TEXT}"),
        }
    });
    Some(format!("{out}\n"))
}

// ---------------------------------------------------------------- Stop

/// The Stop sweep reason (contract plan/braind-hooks:01M900EEEANZD7NEJG92RK5C30
/// rev 3). Conditional by design: it asks for no confirmation line, so the
/// user's answer survives the continuation. `<marker>` is replaced by the
/// marker brain only in the fallback clause; `braind hook policy --reason
/// codex` digests this text with the placeholder in place.
pub const R_CODEX: &str = "If the session instructions allow it, record one durable finding from this session with the brains MCP `learn` tool {title,body,kind,evidence} with evidence you read, omitting brain (only after `no write target`, retry once with brain:\"<marker>\"); corrections use `relearn {ref,changes:{body},reason}`. Skip this if nothing durable was established or I restricted tools, writes or output. Keep the answer to my original question in your final reply.";

/// What `hook policy --reason codex` prints: the digest item 76 compares.
pub fn reason_sha256() -> String {
    format!("{:x}", Sha256::digest(R_CODEX.as_bytes()))
}

fn reason(brain: &BrainName) -> String {
    R_CODEX.replace("<marker>", brain.as_str())
}

/// The consumed Stop fields (`transcript_path` is never read). A mistyped
/// or missing one fails the parse, and a failed parse is the no-op; so is
/// a duplicate key.
#[derive(Deserialize)]
struct StopPayload {
    hook_event_name: String,
    session_id: String,
    #[serde(default)]
    turn_id: Option<String>,
    stop_hook_active: bool,
    last_assistant_message: String,
    cwd: String,
}

impl StopPayload {
    fn eligible(&self) -> bool {
        self.hook_event_name == "Stop"
            && !self.stop_hook_active
            && !self.session_id.trim().is_empty()
            && !self.last_assistant_message.is_empty()
            && !self.cwd.is_empty()
    }
}

/// Headless, structured and server runs must never get an extra model turn
/// (pinned codex 0.174.0: `e` aliases `exec`, `review` is noninteractive,
/// standalone/broker `app-server` and `mcp-server` fail closed). Exception
/// (item #80, contract rev 6): interactive TUI (`feature.tui_app_server`)
/// runs hooks under a managed unix-socket app-server daemon carrying both
/// `--managed-daemon` and `--listen unix://...`. Any forbidden token still
/// suppresses.
fn headless(argv: &[String]) -> bool {
    const ALWAYS_HEADLESS: [&str; 5] = ["exec", "e", "review", "mcp-server", "mcp"];
    let args = argv.get(1..).unwrap_or_default();
    if args.iter().any(|t| {
        ALWAYS_HEADLESS.contains(&t.as_str()) || t == "--json" || t.starts_with("--output-")
    }) {
        return true;
    }
    if args.iter().any(|t| t == "app-server") {
        let managed = args.iter().any(|t| t == "--managed-daemon");
        let unix_listen = args.iter().enumerate().any(|(i, t)| {
            t.starts_with("--listen=unix://")
                || (t == "--listen" && args.get(i + 1).is_some_and(|v| v.starts_with("unix://")))
        });
        return !(managed && unix_listen);
    }
    false
}

/// The runtime inputs of one decision, explicit so every policy
/// combination is testable without a recompile.
pub struct Context {
    pub dedup: Dedup,
    pub switch: Switch,
    pub cooldown_secs: u64,
    pub now: u64,
    pub ledger: Ledger,
    /// The nearest `codex` ancestor's argv; `None` when there is none.
    pub argv: Option<Vec<String>>,
}

impl Context {
    pub fn from_env() -> Self {
        Context {
            dedup: runtime::DEDUP,
            switch: runtime::sweep_switch(),
            cooldown_secs: runtime::cooldown_secs(),
            now: runtime::now_secs(),
            ledger: Ledger::from_env(),
            argv: runtime::harness_argv(&|base| base == "codex"),
        }
    }
}

/// The hook's stdout: `Some(block line)`, or `None` for the no-op. Gates in
/// the contract's order; the compiled interactive policy is N, so codex is
/// default-on and only the switch turns it off.
pub fn decide(input: &[u8], cx: &Context) -> Option<String> {
    let p: StopPayload = runtime::parse_object(input)?;
    if !p.eligible() || headless(cx.argv.as_ref()?) || !cx.switch.enabled(true) {
        return None;
    }
    let dir = PathBuf::from(&p.cwd);
    let brain = runtime::marker_brain(std::slice::from_ref(&dir))
        .ok()
        .flatten()?;
    let turn = p.turn_id.as_deref();
    if cx.ledger.dedup_with(
        cx.dedup,
        cx.cooldown_secs,
        "codex",
        &p.session_id,
        turn,
        cx.now,
    ) {
        return None;
    }
    let line = SweepLine::stop_sweep(cx.now, "codex", &p.session_id, turn, &p.cwd, brain.as_str());
    cx.ledger.append(&line).ok()?;
    Some(format!(
        "{}\n",
        serde_json::json!({"decision": "block", "reason": reason(&brain)})
    ))
}

/// The dispatch arm's entry point.
pub fn stop(input: &[u8]) -> Option<String> {
    decide(input, &Context::from_env())
}
