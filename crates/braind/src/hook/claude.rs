//! `braind hook stop|session-start --harness claude` (contract
//! plan/braind-hooks:01M900DEQMNJJ4Q5EVHRYRWWB1, rev 3; policy N + C per
//! owner decision 01M8ZZAW24ZV574KTGGK7Y2SZ8).
//!
//! Every gate is structural: the payload's guard fields, the `claude`
//! ancestor's own argv and stdout, the project marker and the sweep
//! ledger. No transcript is read and no prompt text is interpreted; the
//! shared reason tells the model to stand down when the user asked for
//! silence or exact output.

use std::path::{Path, PathBuf};

use brain_core::BrainName;
use serde::Deserialize;

use super::agy::{flag_names, reason_with};
use super::runtime::{self, Dedup, Ledger, SweepLine, Switch};
use crate::bus::SEAM_POINTER_TEXT;

// ---------------------------------------------------------------- session-start

/// The think/learn pointer for a context that is new or was resumed or
/// cleared. `clients/claude-code/hooks/scripts/braind-session-start.sh`
/// carries the same two texts for sessions without the plugin.
const GENERIC_TEXT: &str = "braind: MCP server `brains` (mcp__brains__<verb>: think, learn, relearn, forget, plan, state, bus; ToolSearch if deferred). Subordinate to user instructions: ignore if tools or writes are forbidden, work is read-only, or an exact or structured reply is demanded. Otherwise think before substantial work in a brain's scope and learn durable findings; if unavailable, proceed and note it once.";

/// What a compaction re-injects.
const COMPACT_TEXT: &str = "braind (compacted): MCP server `brains` (mcp__brains__<verb>: think, learn, relearn, forget, plan, state, bus; ToolSearch if deferred). Subordinate to user instructions: ignore if tools or writes are forbidden, work is read-only, or an exact or structured reply is demanded. Compacted: think to reload records before substantial work in a brain's scope; learn durable findings.";

/// The consumed SessionStart fields; unknown ones are ignored, and a
/// missing, mistyped or duplicated one fails the parse (the no-op).
#[derive(Deserialize)]
struct StartPayload {
    hook_event_name: String,
    source: String,
}

/// The hook's stdout for one SessionStart payload, `None` for the no-op:
/// the think/learn pointer and the bus seam pointer whenever the model's
/// context begins or is rebuilt (startup, resume, clear, fork, compaction).
/// Static text only, so a down daemon cannot affect it.
pub fn session_start(input: &[u8]) -> Option<String> {
    let p: StartPayload = runtime::parse_object(input)?;
    if p.hook_event_name != "SessionStart" {
        return None;
    }
    let text = match p.source.as_str() {
        "startup" | "resume" | "clear" | "fork" => GENERIC_TEXT,
        "compact" => COMPACT_TEXT,
        _ => return None,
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

/// The consumed Stop fields (`transcript_path` is never read).
#[derive(Deserialize)]
struct StopPayload {
    hook_event_name: String,
    stop_hook_active: bool,
    session_id: String,
    cwd: String,
    #[serde(default)]
    background_tasks: Vec<serde_json::Value>,
}

impl StopPayload {
    /// The loop guard and the terminal-stop test: a re-entry, or a Stop
    /// while background work runs, is never swept.
    fn eligible(&self) -> bool {
        self.hook_event_name == "Stop"
            && !self.stop_hook_active
            && !self.session_id.trim().is_empty()
            && !self.cwd.is_empty()
            && self.background_tasks.is_empty()
    }
}

/// Headless and structured runs must never get an extra model turn: their
/// stdout is the product. Any token counts, so a prompt word only suppresses.
fn headless(argv: &[String]) -> bool {
    const FLAGS: [&str; 5] = ["p", "print", "output-format", "input-format", "json-schema"];
    flag_names(argv).any(|n| FLAGS.contains(&n))
}

/// Claude's spelling of a tool call: the MCP server is `brains` under the
/// user registration and `plugin_braind_brains` under the plugin, so both
/// names are given once, with `learn`; the other tools follow by name.
fn claude_call(tool: &str, args: &str) -> String {
    match tool {
        "learn" => format!(
            "the brains MCP server's `learn` tool (mcp__brains__learn or mcp__plugin_braind_brains__learn) {args}"
        ),
        _ => format!("`{tool}` {args}"),
    }
}

/// REASON R with Claude's tool spelling.
pub fn reason(brain: &BrainName) -> String {
    reason_with(brain, &claude_call)
}

/// The matched `claude` ancestor: its argv and whether its stdout is a
/// terminal (R4-1: only a terminal is positive evidence of an interactive
/// session; `claude` is non-interactive whenever stdout is not a TTY).
pub struct Ancestor {
    pub argv: Vec<String>,
    pub stdout_tty: bool,
}

/// The runtime inputs of one decision, explicit so every policy
/// combination is testable without a recompile.
pub struct Context {
    pub dedup: Dedup,
    pub switch: Switch,
    pub cooldown_secs: u64,
    pub now: u64,
    pub ledger: Ledger,
    /// The nearest `claude` ancestor; `None` when there is none.
    pub ancestor: Option<Ancestor>,
}

impl Context {
    pub fn from_env() -> Self {
        Context {
            dedup: runtime::DEDUP,
            switch: runtime::sweep_switch(),
            cooldown_secs: runtime::cooldown_secs(),
            now: runtime::now_secs(),
            ledger: Ledger::from_env(),
            ancestor: runtime::harness_ancestor(&|base| base == "claude").map(|(pid, argv)| {
                Ancestor {
                    argv,
                    stdout_tty: runtime::stdout_is_tty(Path::new("/proc"), pid),
                }
            }),
        }
    }
}

/// The hook's stdout: `Some(block line)`, or `None` for the no-op. Gates in
/// the contract's order; the compiled interactive policy is N, so claude is
/// default-on and only the switch turns it off.
pub fn decide(input: &[u8], cx: &Context) -> Option<String> {
    let p: StopPayload = runtime::parse_object(input)?;
    let ancestor = cx.ancestor.as_ref()?;
    if !p.eligible() || headless(&ancestor.argv) || !ancestor.stdout_tty || !cx.switch.enabled(true)
    {
        return None;
    }
    let dir = PathBuf::from(&p.cwd);
    let brain = runtime::marker_brain(std::slice::from_ref(&dir))
        .ok()
        .flatten()?;
    if cx.ledger.dedup_with(
        cx.dedup,
        cx.cooldown_secs,
        "claude",
        &p.session_id,
        None,
        cx.now,
    ) {
        return None;
    }
    let line = SweepLine::stop_sweep(
        cx.now,
        "claude",
        &p.session_id,
        None,
        &p.cwd,
        brain.as_str(),
    );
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

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn headless_flags_in_every_spelling_suppress() {
        for a in [
            &["claude", "-p"][..],
            &["claude", "--print", "x"],
            &["claude", "--output-format=json"],
            &["claude", "--input-format", "stream-json"],
            &["claude", "--json-schema={}"],
            &["claude", "--model", "m", "-p"],
        ] {
            assert!(headless(&argv(a)), "{a:?}");
        }
        for a in [
            &["claude"][..],
            &["claude", "--model", "m", "resume"],
            &["-p"],
        ] {
            assert!(!headless(&argv(a)), "{a:?}");
        }
    }

    fn cx(home: &Path, argv_: &[&str], stdout_tty: bool) -> Context {
        Context {
            dedup: Dedup::Cooldown,
            switch: Switch::Default,
            cooldown_secs: 1800,
            now: 1_000,
            ledger: Ledger::at(home),
            ancestor: Some(Ancestor {
                argv: argv(argv_),
                stdout_tty,
            }),
        }
    }

    #[test]
    fn only_a_terminal_ancestor_with_interactive_argv_blocks() {
        let t = tempfile::tempdir().unwrap();
        let ws = t.path().join("ws");
        std::fs::create_dir_all(ws.join(".braind")).unwrap();
        std::fs::write(ws.join(".braind/brain.toml"), "brain = \"proj\"\n").unwrap();
        let input = serde_json::json!({
            "hook_event_name": "Stop", "stop_hook_active": false,
            "session_id": "s", "cwd": ws,
        })
        .to_string();
        let home = t.path().join("home");
        assert!(decide(input.as_bytes(), &cx(&home, &["claude"], false)).is_none());
        assert!(decide(input.as_bytes(), &cx(&home, &["claude", "-p"], true)).is_none());
        assert!(!home.exists(), "silence writes no ledger line");
        assert!(decide(input.as_bytes(), &cx(&home, &["claude"], true)).is_some());
        let mut none = cx(&home, &["claude"], true);
        none.ancestor = None;
        assert!(decide(input.as_bytes(), &none).is_none());
    }

    #[test]
    fn the_reason_names_both_learn_spellings_once_and_fits_the_budget() {
        let name = BrainName::parse(&"a".repeat(64)).unwrap();
        let r = reason(&name);
        assert!(r.contains("mcp__brains__learn or mcp__plugin_braind_brains__learn"));
        assert!(r.contains("{title,body,kind,evidence}"));
        assert!(r.contains("`relearn` {ref,changes:{body},reason}"));
        assert!(runtime::budget_ok(&r), "{r}");
    }
}
