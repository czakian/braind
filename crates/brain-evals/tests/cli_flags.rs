//! CLI flag validation and offline gate regressions for `brain-evals`.
//!
//! Runs with `GEMINI_API_KEY` removed and an isolated empty `HOME` so no test
//! can ever contact a live decision API or read host credentials.

use std::process::{Command, Output};

fn run_evals(home: &std::path::Path, args: &[&str]) -> Output {
    let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let repo_root = manifest_dir.parent().unwrap().parent().unwrap();
    Command::new(env!("CARGO_BIN_EXE_brain-evals"))
        .current_dir(repo_root)
        .env("HOME", home)
        .env_remove("GEMINI_API_KEY")
        .env_remove("BRAIND_HOME")
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn fixtures_and_live_decide_are_mutually_exclusive() {
    let home = tempfile::tempdir().unwrap();
    let out = run_evals(home.path(), &["--fixtures", "--live-decide"]);
    assert_eq!(
        out.status.code(),
        Some(2),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("--fixtures cannot be combined with --live-decide"),
        "{stderr}"
    );
}

#[test]
fn special_modes_refuse_decide_gate_and_live_decide() {
    let home = tempfile::tempdir().unwrap();
    for mode in ["--ablate", "--candle-exact-probe", "--candle-ab"] {
        let out = run_evals(home.path(), &[mode, "--decide-gate", "1.1"]);
        assert_eq!(
            out.status.code(),
            Some(2),
            "{mode} stdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("--decide-gate"), "{mode}: {stderr}");

        let out_live = run_evals(home.path(), &[mode, "--live-decide"]);
        assert_eq!(
            out_live.status.code(),
            Some(2),
            "{mode} --live-decide stdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out_live.stdout),
            String::from_utf8_lossy(&out_live.stderr)
        );
    }
}

#[test]
fn impossible_decide_gate_fails_offline_fixture_run() {
    let home = tempfile::tempdir().unwrap();
    let out = run_evals(home.path(), &["--fixtures", "--decide-gate", "1.1"]);
    assert!(
        !out.status.success(),
        "impossible decide gate 1.1 must fail\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        out.status.code(),
        Some(1),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}
