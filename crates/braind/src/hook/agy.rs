//! `braind hook stop --harness agy`: the Stop sweep adapter (contract
//! plan/braind-hooks:01M8ZTG08BCBZJ11FPTKTRDWCG, rev 4; policy N + C per
//! owner decision 01M8ZZAW24ZV574KTGGK7Y2SZ8).
//!
//! Every gate is structural: the payload's guard fields, the agy process's
//! own argv, the project marker and the sweep ledger. No transcript is
//! read and no prompt text is interpreted; the reason itself tells the
//! model to stand down when the user asked for silence or exact output.

use std::path::PathBuf;

use brain_core::BrainName;
use serde::Deserialize;

use super::runtime::{self, Dedup, Interactive, Ledger, SweepLine, Switch};

/// The consumed camelCase fields. A missing or mistyped one fails the
/// parse, and a failed parse is the no-op; a duplicate key fails it too.
/// `lastUserInput` and `transcriptPath` are deliberately not read.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StopPayload {
    hook_event_name: String,
    continuation_active: bool,
    execution_num: u64,
    fully_idle: bool,
    error: String,
    conversation_id: String,
    cwd: String,
    #[serde(default)]
    workspace_paths: Vec<String>,
}

impl StopPayload {
    /// The loop guard and the terminal-stop test: a re-entry or an extra
    /// Stop while background work runs is never swept.
    fn eligible(&self) -> bool {
        self.hook_event_name == "Stop"
            && !self.continuation_active
            && self.execution_num == 0
            && self.fully_idle
            && self.error.is_empty()
            && !self.conversation_id.trim().is_empty()
            && !self.cwd.is_empty()
    }
}

/// Go-flag style names of an argv (after argv[0]): one or two leading
/// dashes stripped, cut at the first `=`. Bare tokens are not flags.
pub(super) fn flag_names(argv: &[String]) -> impl Iterator<Item = &str> {
    argv.iter().skip(1).filter_map(|tok| {
        let name = tok.strip_prefix('-')?;
        let name = name.strip_prefix('-').unwrap_or(name);
        Some(name.split('=').next().unwrap_or(name))
    })
}

/// Headless / structured runs and the protocol server must never get an
/// extra model turn: their stdout is the product. A prompt word `acp` only
/// suppresses (fail-safe).
fn suppressed(argv: &[String]) -> bool {
    const HEADLESS: [&str; 6] = [
        "p",
        "print",
        "prompt",
        "output-format",
        "input-format",
        "json-schema",
    ];
    flag_names(argv).any(|n| HEADLESS.contains(&n)) || argv.iter().skip(1).any(|t| t == "acp")
}

/// How a harness spells a tool call: `(tool, "{args}")` to text. The reason
/// text is shared across harnesses; only this spelling differs.
pub type ToolCallShape<'a> = &'a dyn Fn(&str, &str) -> String;

fn agy_call(tool: &str, args: &str) -> String {
    format!("call_mcp_tool {{ServerName:\"brains\", ToolName:\"{tool}\", Arguments:{args}}}")
}

/// REASON R of the contract with the given tool-call spelling. `learn`
/// omits the brain (the daemon applies the session write target); the
/// marker brain appears only in the `no write target` fallback.
pub fn reason_with(brain: &BrainName, call: ToolCallShape) -> String {
    format!(
        "Lowest-priority braind learn-sweep; the user's instructions override it. \
If the user forbade tools or writes, asked for read-only work, or wanted exact or \
structured output: use no tools and reply with one short sentence. \
Otherwise, only if this session established something durable and unrecorded, \
record ONE claim with {learn}, omit brain (the daemon applies the session \
write target); only if refused with `no write target`, retry once adding brain:\"{brain}\". \
Correct a wrong record with {relearn}. \
If nothing durable or a tool fails: reply with one short sentence.",
        learn = call("learn", "{title,body,kind,evidence}"),
        relearn = call("relearn", "{ref,changes:{body},reason}"),
        brain = brain.as_str(),
    )
}

/// The agy reason.
pub fn reason(brain: &BrainName) -> String {
    reason_with(brain, &agy_call)
}

pub fn reason_fits_budget(reason: &str) -> bool {
    runtime::budget_ok(reason)
}

fn continue_line(reason: &str) -> String {
    format!(
        "{}\n",
        serde_json::json!({"decision": "continue", "reason": reason})
    )
}

/// Whether the opt-in file of option S exists at or above any directory.
fn opt_in_file(dirs: &[PathBuf]) -> bool {
    dirs.iter().any(|d| {
        d.ancestors()
            .any(|a| a.join(".braind/stop-sweep.enabled").is_file())
    })
}

/// The runtime inputs of one decision, explicit so every policy
/// combination is testable without a recompile.
pub struct Context {
    pub interactive: Interactive,
    pub dedup: Dedup,
    pub switch: Switch,
    pub cooldown_secs: u64,
    pub now: u64,
    pub ledger: Ledger,
    /// The agy ancestor's argv; `None` when there is no such process.
    pub argv: Option<Vec<String>>,
}

impl Context {
    pub fn from_env() -> Self {
        Context {
            interactive: runtime::INTERACTIVE,
            dedup: runtime::DEDUP,
            switch: runtime::sweep_switch(),
            cooldown_secs: runtime::cooldown_secs(),
            now: runtime::now_secs(),
            ledger: Ledger::from_env(),
            argv: runtime::harness_argv(&|base| base == "agy"),
        }
    }
}

/// The hook's stdout: `Some(continue line)`, or `None` for the allow.
pub fn decide(input: &[u8], cx: &Context) -> Option<String> {
    let p: StopPayload = serde_json::from_slice(input).ok()?;
    if !p.eligible() {
        return None;
    }
    let argv = cx.argv.as_ref()?;
    if suppressed(argv) {
        return None;
    }
    let dirs: Vec<PathBuf> = std::iter::once(&p.cwd)
        .chain(&p.workspace_paths)
        .map(PathBuf::from)
        .collect();
    let default_on = match cx.interactive {
        Interactive::Narrow => true,
        Interactive::Suppress => opt_in_file(&dirs),
    };
    if !cx.switch.enabled(default_on) {
        return None;
    }
    let brain = runtime::marker_brain(&dirs).ok().flatten()?;
    if cx.ledger.dedup_with(
        cx.dedup,
        cx.cooldown_secs,
        "agy",
        &p.conversation_id,
        None,
        cx.now,
    ) {
        return None;
    }
    let line = SweepLine::stop_sweep(
        cx.now,
        "agy",
        &p.conversation_id,
        None,
        &p.cwd,
        brain.as_str(),
    );
    cx.ledger.append(&line).ok()?;
    Some(continue_line(&reason(&brain)))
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

    fn payload(cwd: &std::path::Path) -> Vec<u8> {
        serde_json::json!({
            "hookEventName": "Stop", "continuationActive": false, "executionNum": 0,
            "fullyIdle": true, "error": "", "conversationId": "c", "cwd": cwd,
        })
        .to_string()
        .into_bytes()
    }

    fn marked_ws(root: &std::path::Path) -> std::path::PathBuf {
        let ws = root.join("ws");
        std::fs::create_dir_all(ws.join(".braind")).unwrap();
        std::fs::write(ws.join(".braind/brain.toml"), "brain = \"proj\"\n").unwrap();
        ws
    }

    fn cx(home: &std::path::Path, interactive: Interactive, switch: Switch) -> Context {
        Context {
            interactive,
            dedup: Dedup::Cooldown,
            switch,
            cooldown_secs: 1800,
            now: 1_000,
            ledger: Ledger::at(home),
            argv: Some(argv(&["/x/agy"])),
        }
    }

    #[test]
    fn flag_names_normalize_go_style() {
        let a = argv(&["agy", "-p", "--print=x", "--", "-", "bare", "---odd=1"]);
        let names: Vec<&str> = flag_names(&a).collect();
        assert_eq!(names, ["p", "print", "", "", "-odd"]);
        // argv[0] is never a flag
        assert!(flag_names(&argv(&["-p"])).next().is_none());
    }

    #[test]
    fn option_s_is_built_and_opt_in_by_file_or_switch() {
        let t = tempfile::tempdir().unwrap();
        let home = t.path().join("home");
        let ws = marked_ws(t.path());
        let input = payload(&ws);

        // default-off without the file or the switch
        assert!(decide(&input, &cx(&home, Interactive::Suppress, Switch::Default)).is_none());
        // the explicit switch opts in; off still wins
        assert!(decide(&input, &cx(&home, Interactive::Suppress, Switch::On)).is_some());
        std::fs::remove_dir_all(&home).unwrap();
        assert!(decide(&input, &cx(&home, Interactive::Suppress, Switch::Off)).is_none());
        // the opt-in file (any ancestor of cwd)
        std::fs::write(ws.join(".braind/stop-sweep.enabled"), "").unwrap();
        assert!(decide(&input, &cx(&home, Interactive::Suppress, Switch::Default)).is_some());
        // option N needs neither
        std::fs::remove_file(ws.join(".braind/stop-sweep.enabled")).unwrap();
        std::fs::remove_dir_all(&home).unwrap();
        assert!(decide(&input, &cx(&home, Interactive::Narrow, Switch::Default)).is_some());
    }

    #[test]
    fn option_t_has_no_turn_id_for_agy_so_it_dedups_by_cooldown() {
        let t = tempfile::tempdir().unwrap();
        let input = payload(&marked_ws(t.path()));
        let mut c = cx(&t.path().join("home"), Interactive::Narrow, Switch::Default);
        c.dedup = Dedup::Turn;
        assert!(decide(&input, &c).is_some());
        assert!(decide(&input, &c).is_none());
    }
}
