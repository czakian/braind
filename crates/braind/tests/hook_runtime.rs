//! `braind hook` through the real binary: the fail-open invariants of the
//! shared runtime (contract plan/braind-hooks:01M8ZTF3WBBJ6Y6N09WHQVFF1N).
//! Whatever the arguments or stdin, the hook exits 0, prints the harness
//! no-op (or one JSON line) and keeps stderr silent.

use std::io::Write;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

const AGY_NOOP: &str = "{\"decision\":\"allow\"}\n";

fn hook(args: &[&str], stdin: &[u8]) -> Output {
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
    // The hook may exit before reading: a broken pipe is fine.
    let _ = child.stdin.take().unwrap().write_all(stdin);
    child.wait_with_output().unwrap()
}

fn assert_failopen(out: &Output, stdout: &str) {
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(String::from_utf8_lossy(&out.stdout), stdout, "{out:?}");
    assert!(out.stderr.is_empty(), "stderr not silent: {out:?}");
}

#[test]
fn an_unknown_event_is_the_silent_noop_not_a_block() {
    assert_failopen(&hook(&["bogus"], b"{}"), "");
    assert_failopen(&hook(&[], b""), "");
    assert_failopen(&hook(&["bogus", "--harness", "nope"], b"{}"), "");
}

#[test]
fn a_missing_or_unknown_harness_is_the_silent_noop() {
    assert_failopen(&hook(&["stop"], b"{}"), "");
    assert_failopen(&hook(&["stop", "--harness"], b"{}"), "");
    assert_failopen(&hook(&["stop", "--harness", "nope"], b"{}"), "");
}

#[test]
fn garbage_stdin_gives_each_harness_its_own_noop() {
    assert_failopen(
        &hook(&["stop", "--harness", "agy"], b"\xff\xfe not json"),
        AGY_NOOP,
    );
    assert_failopen(
        &hook(&["stop", "--harness", "muse"], b"\xff\xfe not json"),
        "",
    );
    assert_failopen(
        &hook(&["session-start", "--harness", "codex"], b"\x00\x01"),
        "",
    );
}

#[test]
fn a_bad_pair_or_bad_args_still_get_the_harness_noop() {
    assert_failopen(
        &hook(&["session-start", "--harness", "agy"], b"{}"),
        AGY_NOOP,
    );
    assert_failopen(&hook(&["bogus", "--harness", "agy"], b"{}"), AGY_NOOP);
    assert_failopen(
        &hook(&["stop", "extra", "--harness", "agy"], b"{}"),
        AGY_NOOP,
    );
    // a repeated --harness is a bad invocation; the first one names the no-op
    assert_failopen(
        &hook(&["stop", "--harness", "agy", "--harness", "muse"], b"{}"),
        AGY_NOOP,
    );
}

#[test]
fn oversized_stdin_is_the_noop() {
    let big = vec![b' '; (1 << 20) + 10];
    assert_failopen(&hook(&["stop", "--harness", "agy"], &big), AGY_NOOP);
}

#[test]
fn a_stdin_left_open_returns_within_five_seconds() {
    let home = tempfile::tempdir().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_braind"))
        .args(["hook", "stop", "--harness", "agy"])
        .env("BRAIND_HOME", home.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Hold the write end open and send nothing.
    let held = child.stdin.take().unwrap();
    let t0 = Instant::now();
    let out = child.wait_with_output().unwrap();
    let took = t0.elapsed();
    drop(held);
    assert!(took < Duration::from_secs(5), "took {took:?}");
    assert!(
        took >= Duration::from_secs(2),
        "returned before the deadline: {took:?}"
    );
    assert_failopen(&out, AGY_NOOP);
}

#[test]
fn policy_prints_the_compiled_constants_and_needs_no_stdin() {
    let out = hook(&["policy"], b"");
    assert_failopen(&out, "{\"interactive\":\"N\",\"dedup\":\"C\"}\n");
    // extra arguments are a bad invocation: the silent no-op, never policy
    assert_failopen(&hook(&["policy", "junk"], b""), "");
}
