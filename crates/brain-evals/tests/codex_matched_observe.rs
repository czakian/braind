//! `codex-matched observe` (plan/braind-hooks item 70, contract part 5).
//! Black-box behavioral tests against fake producers written by the test:
//! read-only, producer-bound pointer counting over a single rollout.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const BIN: &str = env!("CARGO_BIN_EXE_codex-matched");
const LEGACY_TEXT: &str = "legacy braind pointer: registered shell script text (v1)";
const RUST_TEXT: &str = "rust braind pointer: braind hook session-start --harness codex text (v2)";
const FOREIGN_TEXT: &str = "foreign codeword XYZZY from another hook";

fn sha(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn write_exe(path: &Path, body: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// Shell script that verifies the exact SessionStart startup stdin before emitting
/// `additionalContext` JSON.
fn producer_script(text: &str, expect_args: Option<&str>) -> String {
    let payload = json!({
        "hookSpecificOutput": {
            "hookEventName": "SessionStart",
            "additionalContext": text,
        }
    });
    let arg_check = match expect_args {
        Some(want) => {
            format!("if [ \"$*\" != {want:?} ]; then echo \"bad args: $*\" >&2; exit 41; fi\n")
        }
        None => String::new(),
    };
    format!(
        "#!/bin/sh\nset -eu\n{arg_check}\
         stdin=$(cat)\n\
         if [ \"$stdin\" != '{{\"hook_event_name\":\"SessionStart\",\"source\":\"startup\"}}' ]; then\n\
           echo \"bad stdin: $stdin\" >&2; exit 42\n\
         fi\n\
         printf '%s\\n' '{payload}'\n"
    )
}

fn dev_line(kinds: &[&str], texts: &[&str]) -> Value {
    let content: Vec<Value> = texts
        .iter()
        .map(|t| json!({"type": "input_text", "text": t}))
        .collect();
    json!({
        "type": "response_item",
        "payload": {
            "type": "message",
            "role": "developer",
            "content": content,
            "internal_chat_message_metadata_passthrough": {
                "content_item_kinds": kinds,
            },
        },
    })
}

fn write_rollout(path: &Path, lines: &[Value]) -> String {
    let body = lines
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    fs::write(path, &body).unwrap();
    sha(body.as_bytes())
}

fn snapshot(root: &Path) -> BTreeMap<PathBuf, String> {
    fn walk(dir: &Path, out: &mut BTreeMap<PathBuf, String>) {
        out.insert(dir.to_path_buf(), "dir".into());
        for e in fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            let md = fs::symlink_metadata(&p).unwrap();
            if md.is_dir() {
                walk(&p, out);
            } else if md.file_type().is_symlink() {
                out.insert(
                    p.clone(),
                    format!("link:{}", fs::read_link(&p).unwrap().display()),
                );
            } else {
                out.insert(p.clone(), sha(&fs::read(&p).unwrap()));
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, &mut out);
    out
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn parse_single_line_json(o: &Output) -> Value {
    assert!(
        o.status.success(),
        "expected success, stderr: {}",
        stderr(o)
    );
    let out = stdout(o);
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(
        lines.len(),
        1,
        "expected exactly one JSON line, got: {out:?}"
    );
    serde_json::from_str(lines[0]).unwrap_or_else(|e| panic!("invalid JSON ({e}): {out:?}"))
}

fn assert_refused(o: &Output) -> String {
    assert!(
        !o.status.success(),
        "expected refusal, got success: {}",
        stdout(o)
    );
    assert_eq!(
        o.status.code(),
        Some(2),
        "refusal should exit 2: {}",
        stderr(o)
    );
    assert!(
        o.stdout.is_empty(),
        "refusal must emit no stdout, got: {:?}",
        stdout(o)
    );
    stderr(o)
}

fn producer_by_label<'a>(doc: &'a Value, label: &str) -> &'a Value {
    doc["producers"]
        .as_array()
        .expect("producers array")
        .iter()
        .find(|p| p["label"] == label)
        .unwrap_or_else(|| panic!("missing producer {label:?} in {doc}"))
}

struct Fixture {
    tmp: tempfile::TempDir,
    legacy_script: PathBuf,
    rust_bin: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let legacy_script = tmp.path().join("legacy/braind-session-start.sh");
        let rust_bin = tmp.path().join("bin/fake-braind");
        write_exe(&legacy_script, &producer_script(LEGACY_TEXT, None));
        write_exe(
            &rust_bin,
            &producer_script(RUST_TEXT, Some("hook session-start --harness codex")),
        );
        Self {
            tmp,
            legacy_script,
            rust_bin,
        }
    }

    fn legacy_cmd(&self) -> String {
        self.legacy_script.display().to_string()
    }

    fn rust_cmd(&self) -> String {
        format!(
            "{} hook session-start --harness codex",
            self.rust_bin.display()
        )
    }

    fn observe(&self, rollout: &Path, producers: &[(&str, &str)]) -> Output {
        let mut cmd = Command::new(BIN);
        cmd.args(["observe", "--rollout"]).arg(rollout);
        for (label, pcmd) in producers {
            cmd.args(["--producer", &format!("{label}={pcmd}")]);
        }
        cmd.output().unwrap()
    }

    fn observe_pair(&self, rollout: &Path) -> Output {
        let legacy = self.legacy_cmd();
        let rust = self.rust_cmd();
        self.observe(rollout, &[("legacy", &legacy), ("rust", &rust)])
    }
}

/// 1. A rollout with the LEGACY text at the indexed slot: legacy n=1, rust n=0, slots_total=1.
#[test]
fn t1_legacy_text_at_indexed_slot() {
    let f = Fixture::new();
    let rollout = f.tmp.path().join("rollout-legacy.jsonl");
    let r_sha = write_rollout(
        &rollout,
        &[
            json!({"type": "session_meta", "payload": {"id": "t1", "cwd": "/tmp"}}),
            dev_line(&["hooks.additional_context"], &[LEGACY_TEXT]),
        ],
    );
    let before = snapshot(f.tmp.path());

    let doc = parse_single_line_json(&f.observe_pair(&rollout));

    assert_eq!(snapshot(f.tmp.path()), before, "observe must be read-only");
    assert_eq!(doc["rollout"], rollout.display().to_string());
    assert_eq!(doc["rollout_sha256"], r_sha);
    assert_eq!(doc["slots_total"], 1);
    let leg = producer_by_label(&doc, "legacy");
    let rst = producer_by_label(&doc, "rust");
    assert_eq!(leg["n"], 1);
    assert_eq!(rst["n"], 0);
    assert_eq!(leg["command"], f.legacy_cmd());
    assert_eq!(rst["command"], f.rust_cmd());
    assert_eq!(leg["pointer_sha256"], sha(LEGACY_TEXT.as_bytes()));
    assert_eq!(rst["pointer_sha256"], sha(RUST_TEXT.as_bytes()));
}

/// 2. RUST text at the slot: rust n=1, legacy n=0, slots_total=1.
#[test]
fn t2_rust_text_at_indexed_slot() {
    let f = Fixture::new();
    let rollout = f.tmp.path().join("rollout-rust.jsonl");
    write_rollout(
        &rollout,
        &[
            json!({"type": "session_meta", "payload": {"id": "t2", "cwd": "/tmp"}}),
            dev_line(&["hooks.additional_context"], &[RUST_TEXT]),
        ],
    );

    let doc = parse_single_line_json(&f.observe_pair(&rollout));
    assert_eq!(doc["slots_total"], 1);
    assert_eq!(producer_by_label(&doc, "rust")["n"], 1);
    assert_eq!(producer_by_label(&doc, "legacy")["n"], 0);
}

/// 3. Both at their own slots: both n=1, slots_total=2.
#[test]
fn t3_both_legacy_and_rust_at_their_own_slots() {
    let f = Fixture::new();
    // Separate developer messages
    let r1 = f.tmp.path().join("rollout-both-separate.jsonl");
    write_rollout(
        &r1,
        &[
            dev_line(&["hooks.additional_context"], &[LEGACY_TEXT]),
            dev_line(&["hooks.additional_context"], &[RUST_TEXT]),
        ],
    );
    let doc1 = parse_single_line_json(&f.observe_pair(&r1));
    assert_eq!(doc1["slots_total"], 2);
    assert_eq!(producer_by_label(&doc1, "legacy")["n"], 1);
    assert_eq!(producer_by_label(&doc1, "rust")["n"], 1);

    // Same developer message with two indexed slots
    let r2 = f.tmp.path().join("rollout-both-combined.jsonl");
    write_rollout(
        &r2,
        &[dev_line(
            &["hooks.additional_context", "hooks.additional_context"],
            &[LEGACY_TEXT, RUST_TEXT],
        )],
    );
    let doc2 = parse_single_line_json(&f.observe_pair(&r2));
    assert_eq!(doc2["slots_total"], 2);
    assert_eq!(producer_by_label(&doc2, "legacy")["n"], 1);
    assert_eq!(producer_by_label(&doc2, "rust")["n"], 1);
}

/// 4. A foreign codeword only: both n=0, slots_total=1.
#[test]
fn t4_foreign_codeword_only() {
    let f = Fixture::new();
    let rollout = f.tmp.path().join("rollout-foreign.jsonl");
    write_rollout(
        &rollout,
        &[dev_line(&["hooks.additional_context"], &[FOREIGN_TEXT])],
    );

    let doc = parse_single_line_json(&f.observe_pair(&rollout));
    assert_eq!(doc["slots_total"], 1);
    assert_eq!(producer_by_label(&doc, "legacy")["n"], 0);
    assert_eq!(producer_by_label(&doc, "rust")["n"], 0);
}

/// 5. Pointer copies outside the slot (tool output, user/assistant mention, wrong index/kind): n=0.
#[test]
fn t5_pointer_copies_outside_the_slot_count_zero() {
    let f = Fixture::new();
    let rollout = f.tmp.path().join("rollout-outside.jsonl");
    write_rollout(
        &rollout,
        &[
            // Tool output carrying both pointers
            json!({
                "type": "response_item",
                "payload": {
                    "type": "function_call_output",
                    "call_id": "c1",
                    "output": format!("{LEGACY_TEXT}\n{RUST_TEXT}"),
                },
            }),
            // User mention carrying both pointers
            json!({
                "type": "response_item",
                "payload": {
                    "type": "message",
                    "role": "user",
                    "content": [
                        {"type": "input_text", "text": LEGACY_TEXT},
                        {"type": "input_text", "text": RUST_TEXT},
                    ],
                },
            }),
            // Assistant mention
            json!({
                "type": "response_item",
                "payload": {
                    "type": "message",
                    "role": "assistant",
                    "content": [{"type": "output_text", "text": RUST_TEXT}],
                },
            }),
            // Developer message with no content_item_kinds metadata
            json!({
                "type": "response_item",
                "payload": {
                    "type": "message",
                    "role": "developer",
                    "content": [{"type": "input_text", "text": LEGACY_TEXT}],
                },
            }),
            // Developer message with input_text kind (not hooks.additional_context)
            dev_line(&["input_text", "input_text"], &[LEGACY_TEXT, RUST_TEXT]),
        ],
    );

    let doc = parse_single_line_json(&f.observe_pair(&rollout));
    assert_eq!(doc["slots_total"], 0);
    assert_eq!(producer_by_label(&doc, "legacy")["n"], 0);
    assert_eq!(producer_by_label(&doc, "rust")["n"], 0);

    // Wrong index: hooks.additional_context is at 0 (foreign), pointer is at 1 (input_text)
    let wrong_slot = f.tmp.path().join("rollout-wrong-slot.jsonl");
    write_rollout(
        &wrong_slot,
        &[dev_line(
            &["hooks.additional_context", "input_text"],
            &[FOREIGN_TEXT, RUST_TEXT],
        )],
    );
    let doc2 = parse_single_line_json(&f.observe_pair(&wrong_slot));
    assert_eq!(doc2["slots_total"], 1);
    assert_eq!(producer_by_label(&doc2, "legacy")["n"], 0);
    assert_eq!(producer_by_label(&doc2, "rust")["n"], 0);
}

/// 6. Two producers with identical text: refuse, no stdout.
#[test]
fn t6_two_producers_with_identical_text_refuse_with_no_stdout() {
    let f = Fixture::new();
    let dup = f.tmp.path().join("legacy-copy.sh");
    write_exe(&dup, &producer_script(LEGACY_TEXT, None));
    let rollout = f.tmp.path().join("rollout.jsonl");
    write_rollout(
        &rollout,
        &[dev_line(&["hooks.additional_context"], &[LEGACY_TEXT])],
    );

    let out = f.observe(
        &rollout,
        &[("a", &f.legacy_cmd()), ("b", &dup.display().to_string())],
    );
    let err = assert_refused(&out);
    assert!(
        err.contains("pointer") || err.contains("identical") || err.contains("equal"),
        "expected duplicate pointer refusal, got: {err}"
    );
}

/// 7. A producer that exits non-zero or prints nothing (or empty additionalContext): refuse.
#[test]
fn t7_producer_exiting_nonzero_or_printing_nothing_refuses() {
    let f = Fixture::new();
    let rollout = f.tmp.path().join("rollout.jsonl");
    write_rollout(
        &rollout,
        &[dev_line(&["hooks.additional_context"], &[RUST_TEXT])],
    );

    let cases = [
        ("nonzero", "#!/bin/sh\nexit 7\n"),
        ("empty-stdout", "#!/bin/sh\nexit 0\n"),
        (
            "empty-context",
            "#!/bin/sh\nprintf '%s\\n' '{\"hookSpecificOutput\":{\"additionalContext\":\"\"}}'\n",
        ),
        ("bad-json", "#!/bin/sh\necho not-json\n"),
    ];
    for (name, body) in cases {
        let bad = f.tmp.path().join(format!("bad-{name}.sh"));
        write_exe(&bad, body);
        let out = f.observe(
            &rollout,
            &[("rust", &f.rust_cmd()), ("bad", &bad.display().to_string())],
        );
        let err = assert_refused(&out);
        assert!(
            err.contains("bad"),
            "{name}: error should name producer: {err}"
        );
    }
}

/// 8. file_sha256 equals the sha256 of each producer's resolved first word
///    (including multi-word commands, symlinks, PATH resolution, and shlex quoting).
#[test]
fn t8_file_sha256_equals_sha256_of_resolved_first_word() {
    let f = Fixture::new();
    let rollout = f.tmp.path().join("rollout.jsonl");
    write_rollout(
        &rollout,
        &[
            dev_line(&["hooks.additional_context"], &[LEGACY_TEXT]),
            dev_line(&["hooks.additional_context"], &[RUST_TEXT]),
        ],
    );

    // Symlink to legacy script
    let legacy_link = f.tmp.path().join("legacy-link.sh");
    symlink(&f.legacy_script, &legacy_link).unwrap();

    // Quoted path with a space
    let spaced = f.tmp.path().join("dir with space/quoted-producer.sh");
    write_exe(&spaced, &producer_script("spaced producer text", None));

    // Bare executable resolved through PATH
    let path_dir = f.tmp.path().join("extra-path");
    let path_bin = path_dir.join("my-bare-producer");
    write_exe(
        &path_bin,
        &producer_script("path producer text", Some("--mode probe")),
    );

    let orig_path = std::env::var_os("PATH").unwrap_or_default();
    let mut joined = std::ffi::OsString::from(&path_dir);
    joined.push(":");
    joined.push(&orig_path);

    let out = Command::new(BIN)
        .env("PATH", joined)
        .args(["observe", "--rollout"])
        .arg(&rollout)
        .args([
            "--producer",
            &format!("legacy={}", legacy_link.display()),
            "--producer",
            &format!("rust={}", f.rust_cmd()),
            "--producer",
            &format!("spaced='{}'", spaced.display()),
            "--producer",
            "onpath=my-bare-producer --mode probe",
        ])
        .output()
        .unwrap();

    let doc = parse_single_line_json(&out);
    assert_eq!(
        producer_by_label(&doc, "legacy")["file_sha256"],
        sha(&fs::read(&f.legacy_script).unwrap())
    );
    assert_eq!(
        producer_by_label(&doc, "rust")["file_sha256"],
        sha(&fs::read(&f.rust_bin).unwrap())
    );
    assert_eq!(
        producer_by_label(&doc, "spaced")["file_sha256"],
        sha(&fs::read(&spaced).unwrap())
    );
    assert_eq!(
        producer_by_label(&doc, "onpath")["file_sha256"],
        sha(&fs::read(&path_bin).unwrap())
    );
}

/// 9. A `.zst` or missing rollout refuses (with no stdout, and without running producers).
#[test]
fn t9_zst_or_missing_rollout_refuses() {
    let f = Fixture::new();
    let sentinel = f.tmp.path().join("producer-ran");
    let spy = f.tmp.path().join("spy.sh");
    write_exe(
        &spy,
        &format!(
            "#!/bin/sh\ntouch '{}'\nprintf '%s\\n' '{{\"hookSpecificOutput\":{{\"additionalContext\":\"x\"}}}}'\n",
            sentinel.display()
        ),
    );
    let spy_cmd = spy.display().to_string();

    let zst1 = f.tmp.path().join("rollout.jsonl.zst");
    fs::write(&zst1, b"fake zst bytes").unwrap();
    let err1 = assert_refused(&f.observe(&zst1, &[("spy", &spy_cmd)]));
    assert!(err1.contains(".zst"), "{err1}");

    let zst2 = f.tmp.path().join("rollout.zst");
    fs::write(&zst2, b"fake zst bytes").unwrap();
    let err2 = assert_refused(&f.observe(&zst2, &[("spy", &spy_cmd)]));
    assert!(err2.contains(".zst"), "{err2}");

    let missing = f.tmp.path().join("does-not-exist.jsonl");
    let err3 = assert_refused(&f.observe(&missing, &[("spy", &spy_cmd)]));
    assert!(
        err3.contains("does-not-exist.jsonl")
            || err3.contains("missing")
            || err3.contains("unreadable"),
        "{err3}"
    );

    assert!(
        !sentinel.exists(),
        "observe should refuse a missing/.zst rollout before running any producer"
    );
}

/// 10. Empty PATH or an empty PATH segment must not search cwd for a bare producer name.
#[test]
fn t10_empty_path_or_empty_path_segment_does_not_search_cwd() {
    let f = Fixture::new();
    let rollout = f.tmp.path().join("rollout.jsonl");
    write_rollout(
        &rollout,
        &[dev_line(&["hooks.additional_context"], &[RUST_TEXT])],
    );
    let cwd_dir = f.tmp.path().join("cwd-trap");
    let trap = cwd_dir.join("cwd-only-producer");
    write_exe(&trap, &producer_script("cwd trap text", None));

    for bad_path in ["", ":/nonexistent-dir-xyz", "/nonexistent-dir-xyz:"] {
        let out = Command::new(BIN)
            .current_dir(&cwd_dir)
            .env("PATH", bad_path)
            .args([
                "observe",
                "--rollout",
                rollout.to_str().unwrap(),
                "--producer",
                "trap=cwd-only-producer",
            ])
            .output()
            .unwrap();
        let err = assert_refused(&out);
        assert!(
            err.contains("trap") && err.contains("PATH"),
            "PATH={bad_path:?}: expected PATH refusal naming producer, got: {err}"
        );
    }
}
