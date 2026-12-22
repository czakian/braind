//! CLI flag validation and offline gate regressions for `brain-evals`.
//!
//! Runs every test inside a disposable scratch directory with `GEMINI_API_KEY`
//! removed and an isolated empty `HOME` so no test can ever contact a live
//! decision API, read host credentials, or overwrite `evals/results/latest.json`.

use std::process::{Command, Output};

fn repo_root() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

fn scratch_workspace(with_fixtures: bool) -> tempfile::TempDir {
    let ws = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(ws.path().join("skills")).unwrap();
    std::fs::create_dir_all(ws.path().join("evals")).unwrap();
    if with_fixtures {
        std::fs::create_dir_all(ws.path().join("crates/brain-evals")).unwrap();
        let fixtures_src = repo_root().join("crates/brain-evals/fixtures");
        let fixtures_dst = ws.path().join("crates/brain-evals/fixtures");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&fixtures_src, &fixtures_dst).unwrap();
    }
    ws
}

fn run_evals_in(cwd: &std::path::Path, home: &std::path::Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_brain-evals"))
        .current_dir(cwd)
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
    let scratch_ws = scratch_workspace(false);
    for args in [
        ["--fixtures", "--live-decide"],
        ["--live-decide", "--fixtures"],
    ] {
        let out = run_evals_in(scratch_ws.path(), home.path(), &args);
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(
            out.status.code(),
            Some(2),
            "args={args:?}\nstdout: {stdout}\nstderr: {stderr}"
        );
        assert!(
            stderr.contains("--fixtures cannot be combined with --live-decide"),
            "args={args:?}: {stderr}"
        );
    }
}

#[test]
fn special_modes_refuse_decide_gate_and_live_decide() {
    let home = tempfile::tempdir().unwrap();
    let scratch_ws = scratch_workspace(false);
    for mode in ["--ablate", "--candle-exact-probe", "--candle-ab"] {
        let out = run_evals_in(scratch_ws.path(), home.path(), &[mode, "--decide-gate", "1.1"]);
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(
            out.status.code(),
            Some(2),
            "{mode} stdout: {stdout}\nstderr: {stderr}"
        );
        assert!(stderr.contains("--decide-gate"), "{mode}: {stderr}");

        let out_live = run_evals_in(scratch_ws.path(), home.path(), &[mode, "--live-decide"]);
        let live_stdout = String::from_utf8_lossy(&out_live.stdout);
        let live_stderr = String::from_utf8_lossy(&out_live.stderr);
        assert_eq!(
            out_live.status.code(),
            Some(2),
            "{mode} --live-decide stdout: {live_stdout}\nstderr: {live_stderr}"
        );
        assert!(
            live_stderr.contains("--live-decide"),
            "{mode} --live-decide: {live_stderr}"
        );
    }
}

#[test]
fn impossible_decide_gate_fails_offline_fixture_run() {
    let home = tempfile::tempdir().unwrap();
    let scratch_ws = scratch_workspace(true);
    let out = run_evals_in(
        scratch_ws.path(),
        home.path(),
        &["--fixtures", "--decide-gate", "1.1"],
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success(),
        "impossible decide gate 1.1 must fail\nstdout: {stdout}\nstderr: {stderr}"
    );
    assert_eq!(
        out.status.code(),
        Some(1),
        "stdout: {stdout}\nstderr: {stderr}"
    );
    assert!(
        stderr.contains("GATE FAILED: decide"),
        "expected decision-specific gate failure in stderr:\n{stderr}"
    );
    assert!(
        scratch_ws.path().join("evals/results/latest.json").is_file(),
        "results must be written inside disposable scratch workspace"
    );
}
