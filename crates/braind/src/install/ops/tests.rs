//! Unit tests for recorded install operations (item 64). They live beside
//! ops.rs so the `install/*.rs` line budget counts only shipped code.

use std::collections::HashSet;
use std::fs;
use std::path::Path;

use serde_json::json;

use super::*;
use crate::install::hooks;

#[test]
fn is_live_matches_only_canonical_passwd_dot_codex() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("passwd-home");
    let live_dir = p.join(".codex");
    fs::create_dir_all(&live_dir).unwrap();

    // Direct match (existing and non-existing).
    assert!(is_live(&live_dir, Some(&p)));
    let missing_home = dir.path().join("missing-home");
    assert!(is_live(&missing_home.join(".codex"), Some(&missing_home)));

    // Symlinked alias of P/.codex -> live.
    let alias_codex = dir.path().join("alias-codex");
    std::os::unix::fs::symlink(&live_dir, &alias_codex).unwrap();
    assert!(is_live(&alias_codex, Some(&p)));

    // Symlinked alias of P -> alias/.codex -> live.
    let alias_home = dir.path().join("alias-home");
    std::os::unix::fs::symlink(&p, &alias_home).unwrap();
    assert!(is_live(&alias_home.join(".codex"), Some(&p)));

    // Scratch home outside P -> NOT live.
    let scratch = dir.path().join("scratch/.codex");
    fs::create_dir_all(&scratch).unwrap();
    assert!(!is_live(&scratch, Some(&p)));

    // Scratch CODEX_HOME *below* P (e.g. P/work/scratch/.codex) -> NOT live (equality, not prefix).
    let sub = p.join("work/scratch/.codex");
    fs::create_dir_all(&sub).unwrap();
    assert!(!is_live(&sub, Some(&p)));

    // No passwd entry -> fail-safe: every target is live.
    assert!(is_live(&scratch, None));
}

#[test]
fn f2_accepts_v3_and_clean_v2_and_refuses_foreign_v2() {
    let path = Path::new("/tmp/state.json");
    let v3 = json!({"version": 3, "created_hooks_json": true, "commands": ["/bin/braind hook session-start --harness codex"]});
    assert!(check_state_journalable(path, v3.to_string().as_bytes()).is_ok());

    let live_v2 = json!({
        "version": 2,
        "created_hooks_json": true,
        "settled": true,
        "installed": [{"script": "s.sh", "stage": "2", "event": "SessionStart", "command": "/a/s.sh"}]
    });
    assert!(check_state_journalable(path, live_v2.to_string().as_bytes()).is_ok());

    let v2_empty_protected = json!({
        "version": 2,
        "created_hooks_json": false,
        "settled": true,
        "installed": [],
        "protected": []
    });
    assert!(check_state_journalable(path, v2_empty_protected.to_string().as_bytes()).is_ok());

    let v2_protected = json!({
        "version": 2,
        "created_hooks_json": false,
        "settled": true,
        "installed": [],
        "protected": [{"hook": {"command": "SENTINEL_FOREIGN"}, "group_base": {"matcher": "x"}}]
    });
    let err = check_state_journalable(path, v2_protected.to_string().as_bytes()).unwrap_err();
    assert!(err.contains("`protected`"), "{err}");
    assert!(err.contains("aside, then rerun"), "{err}");
    assert!(!err.contains("install.sh"), "{err}");
    assert!(err.contains("braind never journals them"), "{err}");

    let v2_group_base = json!({
        "version": 2,
        "created_hooks_json": false,
        "settled": true,
        "installed": [{"script": "s.sh", "stage": "2", "event": "SessionStart", "command": "/a/s.sh", "group_base": {"matcher": "SENTINEL_FOREIGN"}}]
    });
    let err = check_state_journalable(path, v2_group_base.to_string().as_bytes()).unwrap_err();
    assert!(
        err.contains("aside, then rerun") && !err.contains("install.sh"),
        "{err}"
    );
}

#[test]
fn hook_ops_schema_is_valid_and_has_all_contract_fields() {
    let schema = hook_ops_schema();
    let names: HashSet<&str> = schema.fields.iter().map(|f| f.name.as_str()).collect();
    for req in [
        "harness",
        "target",
        "argv",
        "op",
        "stage",
        "status",
        "abandoned",
        "reverts",
        "parts",
        "inverse",
        "forward",
        "trust_seen",
        "summary",
    ] {
        assert!(names.contains(req), "missing field {req}");
    }
    // Validate against a sample row body.
    let body = json!({
        "harness": "codex",
        "target": "/tmp/codex",
        "argv": "[\"braind\",\"install\",\"codex\"]",
        "op": "install",
        "stage": "1",
        "status": "begun",
        "abandoned": false,
        "reverts": null,
        "parts": "{}",
        "inverse": "{}",
        "forward": "{}",
        "trust_seen": "{}",
        "summary": "install stage 1"
    });
    schema.validate(&body).unwrap();
}

#[test]
fn owned_slice_excludes_foreign_groups_and_detects_owned_edits() {
    let m = "/opt/braind hook session-start --harness codex";
    let m_stop = "/opt/braind hook stop --harness codex";
    let managed = hooks::ManagedSets::from_vecs(&[m.to_string()], &[m_stop.to_string()]);
    let base = json!({
        "hooks": {
            "SessionStart": [
                {"hooks": [{"type": "command", "command": m}]},
                {"hooks": [{"type": "command", "command": "SENTINEL_FOREIGN"}]},
                {"hooks": [{"type": "command", "command": m_stop}]}
            ],
            "Stop": [
                {"hooks": [{"type": "command", "command": m}]},
                {"hooks": [{"type": "command", "command": m_stop}]}
            ]
        }
    });
    let with_different_foreign = json!({
        "hooks": {
            "SessionStart": [
                {"hooks": [{"type": "command", "command": m}]},
                {"hooks": [{"type": "command", "command": "OTHER_FOREIGN"}]},
                {"hooks": [{"type": "command", "command": m_stop}]}
            ],
            "Stop": [
                {"hooks": [{"type": "command", "command": m}]},
                {"hooks": [{"type": "command", "command": m_stop}]}
            ]
        }
    });
    let edited_owned = json!({
        "hooks": {
            "SessionStart": [
                {"hooks": [{"type": "command", "command": m, "timeout": 42}]},
                {"hooks": [{"type": "command", "command": "SENTINEL_FOREIGN"}]},
                {"hooks": [{"type": "command", "command": m_stop}]}
            ],
            "Stop": [
                {"hooks": [{"type": "command", "command": m}]},
                {"hooks": [{"type": "command", "command": m_stop}]}
            ]
        }
    });
    let s1 = hooks::observe_slice(Some(base.to_string().as_bytes()), &managed).unwrap();
    let s2 = hooks::observe_slice(
        Some(with_different_foreign.to_string().as_bytes()),
        &managed,
    )
    .unwrap();
    let s3 = hooks::observe_slice(Some(edited_owned.to_string().as_bytes()), &managed).unwrap();
    // Event scope: only (SessionStart, 0) and (Stop, 1) are owned; cross-event entries excluded.
    assert_eq!(s1.len(), 2);
    assert_eq!((s1[0].event.as_str(), s1[0].g), ("SessionStart", 0));
    assert_eq!((s1[1].event.as_str(), s1[1].g), ("Stop", 1));
    assert_eq!(hooks::slice_digest(&s1), hooks::slice_digest(&s2));
    assert_ne!(hooks::slice_digest(&s1), hooks::slice_digest(&s3));
    assert!(!serde_json::to_string(&s1)
        .unwrap()
        .contains("SENTINEL_FOREIGN"));
}
