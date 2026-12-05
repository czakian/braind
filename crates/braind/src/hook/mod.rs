//! `braind hook <event> --harness <h>`: the fail-open seam between a
//! harness's hook configuration and braind (contract
//! plan/braind-hooks:01M8ZTF3WBBJ6Y6N09WHQVFF1N).
//!
//! The invariants, whatever the arguments, stdin or environment: exit 0
//! (a non-zero exit would BLOCK the harness), stdout is the harness no-op
//! or one JSON line, stderr is silent, the daemon is never contacted and a
//! panic is caught into the no-op. Harness logic lives in adapters; this
//! module only parses, bounds stdin and dispatches.

pub mod agy;
pub mod claude;
pub mod codex;
pub mod muse;
pub mod runtime;

use std::io::Write;
use std::panic::{catch_unwind, AssertUnwindSafe};

/// The invocation, parsed by hand: `main`'s `Args`/`die` exit 2, which
/// harnesses read as "block".
#[derive(Debug, Default, PartialEq, Eq)]
struct Invocation {
    event: Option<String>,
    harness: Option<String>,
    /// `--reason <name>`: which sweep reason `policy` digests.
    reason: Option<String>,
    /// Anything unparseable: no dispatch, only the harness no-op.
    bad: bool,
}

fn parse(args: &[String]) -> Invocation {
    let mut inv = Invocation::default();
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        if arg == "--harness" {
            match (it.next(), &inv.harness) {
                (Some(v), None) => inv.harness = Some(v.clone()),
                _ => inv.bad = true,
            }
        } else if arg == "--reason" {
            match (it.next(), &inv.reason) {
                (Some(v), None) => inv.reason = Some(v.clone()),
                _ => inv.bad = true,
            }
        } else if arg.starts_with('-') {
            inv.bad = true;
        } else if inv.event.is_none() {
            inv.event = Some(arg.clone());
        } else {
            inv.bad = true;
        }
    }
    inv
}

/// What a harness reads as "nothing to say". agy wants an explicit allow;
/// every other harness, known or not, wants empty stdout.
fn noop(harness: Option<&str>) -> &'static str {
    match harness {
        Some("agy") => "{\"decision\":\"allow\"}\n",
        _ => "",
    }
}

/// The supported (event, harness) pairs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Seam {
    StopAgy,
    StopMuse,
    StopCodex,
    SessionStartCodex,
    StopClaude,
    SessionStartClaude,
}

fn seam(inv: &Invocation) -> Option<Seam> {
    match (inv.event.as_deref()?, inv.harness.as_deref()?) {
        ("stop", "agy") => Some(Seam::StopAgy),
        ("stop", "muse") => Some(Seam::StopMuse),
        ("stop", "codex") => Some(Seam::StopCodex),
        ("session-start", "codex") => Some(Seam::SessionStartCodex),
        ("stop", "claude") => Some(Seam::StopClaude),
        ("session-start", "claude") => Some(Seam::SessionStartClaude),
        _ => None,
    }
}

/// The stdout of an invocation: `Some(text)` to print, `None` for the no-op.
fn dispatch(inv: &Invocation) -> Option<String> {
    if inv.event.as_deref() == Some("policy") && inv.harness.is_none() && !inv.bad {
        return match inv.reason.as_deref() {
            None => Some(runtime::policy_line(runtime::INTERACTIVE, runtime::DEDUP) + "\n"),
            Some("codex") => Some(format!(
                "{{\"reason_sha256\":\"{}\"}}\n",
                codex::reason_sha256()
            )),
            Some(_) => None,
        };
    }
    if inv.bad || inv.reason.is_some() {
        return None;
    }
    let which = seam(inv)?;
    let input = runtime::read_stdin()?;
    match which {
        Seam::StopAgy => agy::stop(&input),
        Seam::StopMuse => muse::stop(&input),
        Seam::StopCodex => codex::stop(&input),
        Seam::SessionStartCodex => codex::session_start(&input),
        Seam::StopClaude => claude::stop(&input),
        Seam::SessionStartClaude => claude::session_start(&input),
    }
}

/// Run `f`, turning a panic or a refusal into `noop`.
fn guarded(noop: &str, f: impl FnOnce() -> Option<String>) -> String {
    catch_unwind(AssertUnwindSafe(f))
        .ok()
        .flatten()
        .unwrap_or_else(|| noop.to_string())
}

/// The text a hook invocation prints.
fn execute(args: &[String]) -> String {
    let inv = parse(args);
    guarded(noop(inv.harness.as_deref()), || dispatch(&inv))
}

/// Entry point (`braind hook ...`): prints and returns the exit code,
/// which is always 0.
pub fn run(args: Vec<String>) -> i32 {
    std::panic::set_hook(Box::new(|_| {}));
    let out = execute(&args);
    let mut stdout = std::io::stdout();
    let _ = stdout.write_all(out.as_bytes());
    let _ = stdout.flush();
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parse_reads_event_and_harness_in_either_order() {
        let a = parse(&argv(&["stop", "--harness", "agy"]));
        let b = parse(&argv(&["--harness", "agy", "stop"]));
        assert_eq!(a, b);
        assert_eq!(a.event.as_deref(), Some("stop"));
        assert_eq!(a.harness.as_deref(), Some("agy"));
        assert!(!a.bad);
    }

    #[test]
    fn parse_flags_every_malformed_shape() {
        for bad in [
            &["stop", "--harness"][..],
            &["stop", "--harness", "a", "--harness", "b"],
            &["stop", "extra"],
            &["stop", "--other"],
            &["stop", "--harness=agy"],
        ] {
            assert!(parse(&argv(bad)).bad, "{bad:?}");
        }
    }

    #[test]
    fn a_panic_is_caught_into_the_noop() {
        let out = guarded("NOOP", || panic!("boom"));
        assert_eq!(out, "NOOP");
        assert_eq!(guarded("NOOP", || Some("x".into())), "x");
        assert_eq!(guarded("NOOP", || None), "NOOP");
    }

    #[test]
    fn only_agy_has_a_nonempty_noop() {
        assert_eq!(noop(Some("agy")), "{\"decision\":\"allow\"}\n");
        for h in [Some("muse"), Some("codex"), Some("nope"), None] {
            assert_eq!(noop(h), "");
        }
    }

    #[test]
    fn exactly_six_pairs_are_seams() {
        let s = |a: &[&str]| seam(&parse(&argv(a)));
        assert_eq!(s(&["stop", "--harness", "agy"]), Some(Seam::StopAgy));
        assert_eq!(s(&["stop", "--harness", "muse"]), Some(Seam::StopMuse));
        assert_eq!(
            s(&["session-start", "--harness", "codex"]),
            Some(Seam::SessionStartCodex)
        );
        assert_eq!(s(&["stop", "--harness", "codex"]), Some(Seam::StopCodex));
        assert_eq!(s(&["stop", "--harness", "claude"]), Some(Seam::StopClaude));
        assert_eq!(
            s(&["session-start", "--harness", "claude"]),
            Some(Seam::SessionStartClaude)
        );
        assert_eq!(s(&["session-start", "--harness", "agy"]), None);
        assert_eq!(s(&["stop"]), None);
    }
}
