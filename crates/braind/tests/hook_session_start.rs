//! `braind hook session-start --harness codex` through the real binary
//! (contract plan/braind-hooks:01M8ZTGS8BNSVKGFXT50WRKDDB, SESSION-START).
//! Ports every case of clients/codex/hooks/tests/test_lifecycle_hooks.sh
//! and adds a golden equivalence run against the shell script it replaces.

use std::io::Write;
use std::process::{Command, Output, Stdio};

use braind::bus::SEAM_POINTER_TEXT;

/// The rendered bash assignments at lines 80 and 83 of
/// clients/codex/hooks/scripts/braind-session-start.sh@7e4f223: the
/// source's `\`` escapes are literal backticks here.
const COMPACT_TEXT: &str = "braind (re-injected after compaction): MCP server `brains` still available (mcp__brains__<verb>: think, learn, relearn, forget, plan, state, bus). Subordinate to user instructions: ignore if tools or writes are forbidden, work is read-only, or an exact or structured reply is demanded. Compacted: think to reload records before substantial work in a brain's scope; learn durable findings.";
const GENERIC_TEXT: &str = "braind: MCP server `brains` (mcp__brains__<verb>: think, learn, relearn, forget, plan, state, bus). Subordinate to user instructions: ignore if tools or writes are forbidden, work is read-only, or an exact or structured reply is demanded. Otherwise think before substantial work in a brain's scope and learn durable findings; if unavailable, proceed and note it once.";

fn hook_args(args: &[&str], stdin: &[u8]) -> Output {
    let home = tempfile::tempdir().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_braind"))
        .arg("hook")
        .args(args)
        .env("BRAIND_HOME", home.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let _ = child.stdin.take().unwrap().write_all(stdin);
    child.wait_with_output().unwrap()
}

fn session_start(stdin: &str) -> Output {
    hook_args(&["session-start", "--harness", "codex"], stdin.as_bytes())
}

fn payload(source: &str) -> String {
    format!(
        "{{\"session_id\":\"s-test\",\"transcript_path\":\"/tmp/rollout.jsonl\",\"cwd\":\"/tmp/work\",\"hook_event_name\":\"SessionStart\",\"model\":\"gpt-6.2-sol\",\"permission_mode\":\"bypassPermissions\",\"source\":\"{source}\"}}"
    )
}

/// The one-line JSON object the hook printed.
fn emitted(out: &Output) -> serde_json::Value {
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(out.stderr.is_empty(), "stderr not silent: {out:?}");
    let text = String::from_utf8(out.stdout.clone()).unwrap();
    assert!(text.ends_with('\n') && !text[..text.len() - 1].contains('\n'));
    serde_json::from_str(&text).unwrap()
}

fn context_of(out: &Output) -> String {
    let v = emitted(out);
    assert_eq!(v["hookSpecificOutput"]["hookEventName"], "SessionStart");
    assert_eq!(v.as_object().unwrap().len(), 1, "{v}");
    assert_eq!(v["hookSpecificOutput"].as_object().unwrap().len(), 2, "{v}");
    v["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap()
        .to_string()
}

fn assert_silent(out: &Output) {
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(out.stdout.is_empty(), "stdout not empty: {out:?}");
    assert!(out.stderr.is_empty(), "stderr not silent: {out:?}");
}

fn expected(text: &str) -> String {
    format!("{text} {SEAM_POINTER_TEXT}")
}

#[test]
fn startup_resume_and_absent_source_give_the_generic_text() {
    for source in ["startup", "resume"] {
        assert_eq!(
            context_of(&session_start(&payload(source))),
            expected(GENERIC_TEXT),
            "{source}"
        );
    }
    let absent = r#"{"hook_event_name":"SessionStart","cwd":"/tmp","session_id":"s1"}"#;
    assert_eq!(context_of(&session_start(absent)), expected(GENERIC_TEXT));
}

#[test]
fn compact_gives_the_compact_text_and_names_compaction() {
    let ctx = context_of(&session_start(&payload("compact")));
    assert_eq!(ctx, expected(COMPACT_TEXT));
    assert_ne!(ctx, expected(GENERIC_TEXT));
    assert!(ctx.contains("compact"));
}

#[test]
fn an_unknown_or_newline_wrapped_source_gets_the_generic_text() {
    for source in [
        "some-future-source",
        "Compact",
        "compact\\n",
        "\\ncompact",
        "compact\\nstartup",
        "",
    ] {
        assert_eq!(
            context_of(&session_start(&payload(source))),
            expected(GENERIC_TEXT),
            "{source:?}"
        );
    }
}

#[test]
fn the_context_ends_with_the_bus_pointer_constant_exactly() {
    for source in ["startup", "resume", "compact"] {
        let ctx = context_of(&session_start(&payload(source)));
        assert!(
            ctx.ends_with(&format!(" {SEAM_POINTER_TEXT}")),
            "{source}: {ctx}"
        );
    }
}

#[test]
fn the_context_names_the_codex_tools_subordinates_itself_and_fits_the_budget() {
    for source in ["startup", "resume", "compact"] {
        let ctx = context_of(&session_start(&payload(source)));
        assert!(ctx.contains("`brains`"));
        assert!(ctx.contains("mcp__brains__<verb>: think, learn,"));
        assert!(ctx.contains(", bus)"));
        assert!(!ctx.contains("mcp__brains."), "muse spelling: {ctx}");
        for needle in [
            "ubordinate",
            "forbidden",
            "read-only",
            "structured",
            "ignore if",
        ] {
            assert!(ctx.contains(needle), "{needle}: {ctx}");
        }
        assert!(!ctx.contains("bypass-hook-trust"));
        let tokens = brain_core::chunk::est_tokens(&ctx);
        assert!(tokens > 0 && tokens <= 300, "{source}: {tokens} est_tokens");
    }
}

#[test]
fn anything_else_is_empty_stdout_and_exit_zero() {
    for bad in [
        "",
        "not json at all",
        "null",
        "[]",
        "\"SessionStart\"",
        "{}",
        r#"{"hook_event_name":"Stop","source":"startup"}"#,
        r#"{"hook_event_name":"sessionstart","source":"startup"}"#,
        r#"{"hook_event_name":"SessionStart","source":"startup"} {"hook_event_name":"SessionStart","source":"startup"}"#,
        r#"{"hook_event_name":"SessionStart","source":"startup"} trailing-garbage"#,
        r#"{"hook_event_name":"SessionStart","source":"startup""#,
        // an array holding a valid object is still an array
        r#"[{"hook_event_name":"SessionStart"}]"#,
    ] {
        assert_silent(&session_start(bad));
    }
    assert_silent(&hook_args(
        &["session-start", "--harness", "codex"],
        b"\xff\xfe\x00",
    ));
}

#[test]
fn a_present_source_that_is_not_a_string_is_silent() {
    for source in ["false", "null", "7", "[]", "{}"] {
        let body = format!(r#"{{"hook_event_name":"SessionStart","source":{source}}}"#);
        assert_silent(&session_start(&body));
    }
}

#[test]
fn only_the_codex_pair_speaks() {
    let body = payload("startup");
    for args in [
        &["session-start", "--harness", "agy"][..],
        &["session-start"],
        &["stop", "--harness", "codex"],
    ] {
        let out = hook_args(args, body.as_bytes());
        assert_eq!(out.status.code(), Some(0));
        assert!(!String::from_utf8_lossy(&out.stdout).contains("braind: MCP"));
    }
}

fn tool(name: &str) -> bool {
    Command::new(name)
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Item 56 deletes this test together with the script.
#[test]
fn golden_equivalence_with_the_shell_script() {
    if !(tool("bash") && tool("jq") && tool("timeout")) {
        eprintln!("skipped: bash, jq or timeout absent");
        return;
    }
    let script = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../clients/codex/hooks/scripts/braind-session-start.sh"
    );
    for body in [
        payload("startup"),
        payload("compact"),
        r#"{"hook_event_name":"SessionStart","cwd":"/tmp","session_id":"s1"}"#.to_string(),
    ] {
        let mut old = Command::new("bash")
            .arg(script)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        old.stdin
            .take()
            .unwrap()
            .write_all(body.as_bytes())
            .unwrap();
        let old = old.wait_with_output().unwrap();
        assert!(old.status.success());
        // The script's `jq -n` pretty-prints; the runtime contract fixes
        // one JSON line. Byte-equality therefore holds for the
        // compacted script output, and for the context string itself.
        let new = session_start(&body);
        let old_json: serde_json::Value = serde_json::from_slice(&old.stdout).unwrap();
        let mut old_line = serde_json::to_string(&old_json).unwrap();
        old_line.push('\n');
        assert_eq!(String::from_utf8(new.stdout.clone()).unwrap(), old_line);
        assert_eq!(
            old_json["hookSpecificOutput"]["additionalContext"],
            emitted(&new)["hookSpecificOutput"]["additionalContext"]
        );
    }
}

/// `braind hook session-start --harness claude` (contract
/// plan/braind-hooks:01M900DEQMNJJ4Q5EVHRYRWWB1 rev 3, SESSION-START): the
/// bus seam pointer for startup, resume and compact; no terminal gate.
mod claude {
    use std::io::Write;
    use std::process::{Command, Stdio};

    use braind::bus::SEAM_POINTER_TEXT;
    use serde_json::json;

    /// (exit code, stderr, stdout); stdout is a pipe, or a regular file
    /// when `to_file` (neither is a terminal).
    fn run(stdin: &[u8], to_file: bool) -> (Option<i32>, String, Vec<u8>) {
        let home = tempfile::tempdir().unwrap();
        let outfile = home.path().join("stdout");
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_braind"));
        cmd.args(["hook", "session-start", "--harness", "claude"])
            .env("BRAIND_HOME", home.path())
            .stdin(Stdio::piped())
            .stderr(Stdio::piped());
        if to_file {
            cmd.stdout(std::fs::File::create(&outfile).unwrap());
        } else {
            cmd.stdout(Stdio::piped());
        }
        let mut child = cmd.spawn().unwrap();
        let _ = child.stdin.take().unwrap().write_all(stdin);
        let out = child.wait_with_output().unwrap();
        let stdout = if to_file {
            std::fs::read(&outfile).unwrap()
        } else {
            out.stdout.clone()
        };
        (
            out.status.code(),
            String::from_utf8(out.stderr).unwrap(),
            stdout,
        )
    }

    fn payload(source: serde_json::Value) -> String {
        json!({
            "hook_event_name": "SessionStart",
            "session_id": "s-test",
            "transcript_path": "/nonexistent/t.jsonl",
            "cwd": "/tmp/work",
            "source": source,
        })
        .to_string()
    }

    fn expected() -> String {
        format!(
            "{}\n",
            json!({"hookSpecificOutput": {
                "hookEventName": "SessionStart",
                "additionalContext": SEAM_POINTER_TEXT,
            }})
        )
    }

    #[test]
    fn startup_resume_and_compact_give_exactly_the_pointer_json() {
        for source in ["startup", "resume", "compact"] {
            for to_file in [false, true] {
                let (code, stderr, stdout) = run(payload(json!(source)).as_bytes(), to_file);
                assert_eq!(code, Some(0), "{source}");
                assert!(stderr.is_empty(), "{source}: {stderr}");
                assert_eq!(String::from_utf8(stdout).unwrap(), expected(), "{source}");
            }
        }
    }

    #[test]
    fn every_other_source_event_or_input_is_empty_stdout_and_exit_zero() {
        let mut cases = vec![
            payload(json!("clear")),
            payload(json!("Startup")),
            payload(json!("")),
            payload(json!(7)),
            payload(json!(null)),
            payload(json!(["startup"])),
            payload(json!("startup")).replace("SessionStart", "Stop"),
            payload(json!("startup")).replace("SessionStart", "SessionEnd"),
            // a duplicate key and trailing bytes refuse
            payload(json!("clear")).replacen(
                "\"source\":\"clear\"",
                "\"source\":\"clear\",\"source\":\"startup\"",
                1,
            ),
            format!("{0}{0}", payload(json!("startup"))),
            "[\"SessionStart\",\"startup\"]".to_string(),
            "not json".to_string(),
            String::new(),
        ];
        for missing in ["source", "hook_event_name"] {
            let mut p: serde_json::Value =
                serde_json::from_str(&payload(json!("startup"))).unwrap();
            p.as_object_mut().unwrap().remove(missing);
            cases.push(p.to_string());
        }
        for body in cases {
            let (code, stderr, stdout) = run(body.as_bytes(), false);
            assert_eq!(code, Some(0), "{body}");
            assert!(stderr.is_empty() && stdout.is_empty(), "{body}: {stdout:?}");
        }
        let (code, stderr, stdout) = run(b"\xff\xfe", false);
        assert_eq!(code, Some(0));
        assert!(stderr.is_empty() && stdout.is_empty());
    }

    #[test]
    fn leading_whitespace_is_fine() {
        let body = format!("\n  {}", payload(json!("startup")));
        assert_eq!(
            String::from_utf8(run(body.as_bytes(), false).2).unwrap(),
            expected()
        );
    }
}
