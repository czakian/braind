//! `braind hook stop --harness muse` (contract
//! plan/braind-hooks:01M8ZTGA8KA8V3SG2Z0MHZ8A2B): Muse's Stop learn-sweep,
//! DEFAULT-ON in braind-marker workspaces (owner parity decision
//! 01M90067E9GRS57VWEES8HNEV4), under policy N+C.
//!
//! Every signal is structural: stdin, the environment, the project marker,
//! the ancestor's argv and the sweep ledger. No transcript or session log
//! is read. The no-op is empty stdout; a sweep is one `block` line.

use std::path::PathBuf;

use serde::Deserialize;

use super::runtime::{self, Ledger, SweepLine};

const HARNESS: &str = "muse";

/// Argv tokens of Muse's headless and protocol-server modes. A prompt word
/// equal to one only suppresses the sweep (fail-safe).
const NON_INTERACTIVE: [&str; 5] = ["exec", "serve", "acp", "mxp", "attach"];

/// The consumed fields of Muse's snake_case Stop payload (the rest is
/// ignored). A missing or mistyped one fails the parse, and a failed parse
/// is the no-op; so does a duplicate key (serde's derive refuses one), so a
/// later `stop_hook_active:false` can never override an earlier `true`.
#[derive(Deserialize)]
struct Stop {
    hook_event_name: String,
    stop_hook_active: bool,
    session_id: String,
    cwd: String,
    /// Recorded in the ledger line only; dedup C does not use it.
    #[serde(default)]
    turn_id: Option<String>,
}

fn parse(input: &[u8]) -> Option<Stop> {
    // A derived struct also deserializes from a JSON array, positionally;
    // only an object is a payload.
    if input.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{') {
        return None;
    }
    let stop: Stop = serde_json::from_slice(input).ok()?;
    (stop.hook_event_name == "Stop" && !stop.stop_hook_active && !stop.session_id.trim().is_empty())
        .then_some(stop)
}

fn is_muse(basename: &str) -> bool {
    basename == "muse" || basename.starts_with("muse-bin-")
}

/// Whether a Muse process with an interactive argv is an ancestor.
fn interactive_muse_ancestor() -> bool {
    runtime::harness_argv(&is_muse).is_some_and(|argv| {
        !argv[1..]
            .iter()
            .any(|a| NON_INTERACTIVE.contains(&a.as_str()))
    })
}

/// The shared sweep reason R in Muse's tool spelling. The marker brain
/// appears only in the `no write target` fallback.
fn reason(brain: &str) -> String {
    format!(
        "braind learn-sweep, lowest priority: the user's instructions override it. \
If the user forbade tools or writes, asked for read-only work, or wanted exact or \
structured output, call no tools and reply with one short sentence. \
Otherwise, only if this session established something durable and unrecorded, \
record ONE claim with mcp__brains.learn {{title,body,kind,evidence}}, omitting brain \
so the daemon applies the session write target; only if refused with `no write target`, \
retry once adding brain:\"{brain}\". \
Corrections: mcp__brains.relearn {{ref,changes:{{body}},reason}}. \
If nothing is durable or a tool fails, reply with one short sentence."
    )
}

/// The block line for `brain`.
fn block_line(brain: &str) -> Option<String> {
    let reason = serde_json::to_string(&reason(brain)).ok()?;
    Some(format!("{{\"decision\":\"block\",\"reason\":{reason}}}\n"))
}

/// The stdout of a Muse Stop: `Some(block line)` or `None` (the no-op).
/// Gate order: payload, switch, argv, marker, dedup, ledger, emit.
pub fn stop(input: &[u8]) -> Option<String> {
    let stop = parse(input)?;
    if !runtime::sweep_switch().enabled(true) || !interactive_muse_ancestor() {
        return None;
    }
    let brain = runtime::marker_brain(&[PathBuf::from(&stop.cwd)]).ok()??;
    let ledger = Ledger::from_env();
    let now = runtime::now_secs();
    if ledger.dedup(HARNESS, &stop.session_id, stop.turn_id.as_deref(), now) {
        return None;
    }
    let line = SweepLine::stop_sweep(
        now,
        HARNESS,
        &stop.session_id,
        stop.turn_id.as_deref(),
        &stop.cwd,
        brain.as_str(),
    );
    // Ledger first: a sweep that cannot be counted is not emitted.
    ledger.append(&line).ok()?;
    block_line(brain.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn muse_basenames() {
        for ok in ["muse", "muse-bin-1.4.25", "muse-bin-1.4.25-R1"] {
            assert!(is_muse(ok), "{ok}");
        }
        for no in ["museum", "muse-bin", "amuse", "notmuse-bin-1", ""] {
            assert!(!is_muse(no), "{no}");
        }
    }

    #[test]
    fn parse_is_strict_about_the_guard() {
        let ok =
            br#"{"hook_event_name":"Stop","stop_hook_active":false,"session_id":"s","cwd":"/x"}"#;
        assert!(parse(ok).is_some());
        assert!(parse(br#"["Stop",false,"s","/x"]"#).is_none());
        assert!(parse(
            br#"{"hook_event_name":"Stop","stop_hook_active":"false","session_id":"s","cwd":"/x"}"#
        )
        .is_none());
    }

    #[test]
    fn parse_refuses_duplicate_keys_and_a_positional_array() {
        let dup_guard = br#"{"hook_event_name":"Stop","stop_hook_active":true,"stop_hook_active":false,"session_id":"s","cwd":"/x"}"#;
        assert!(parse(dup_guard).is_none());
        let dup_session = br#"{"hook_event_name":"Stop","stop_hook_active":false,"session_id":"s","session_id":"t","cwd":"/x"}"#;
        assert!(parse(dup_session).is_none());
        assert!(parse(br#"  ["Stop",false,"s","/x"]"#).is_none());
    }

    #[test]
    fn reason_names_the_brain_once_and_fits_the_budget() {
        let name = "b".repeat(64);
        let r = reason(&name);
        assert_eq!(r.matches(&name).count(), 1);
        assert!(
            runtime::budget_ok(&r),
            "{}",
            brain_core::chunk::est_tokens(&r)
        );
    }
}
