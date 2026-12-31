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
        // The gates measure the default retrieval configuration.
        .env_remove("BRAIND_ABSTENTION")
        .env_remove("BRAIND_EMBED_BREADCRUMB")
        .env_remove("BRAIND_MAXSIM")
        .env_remove("BRAIND_SPARSE")
        .env_remove("BRAIND_TOKEN_ACCOUNTING")
        .env_remove("BRAIND_VIEW_ECHO")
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
        let out = run_evals_in(
            scratch_ws.path(),
            home.path(),
            &[mode, "--decide-gate", "1.1"],
        );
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

/// The floors documented in `evals/README.md`, over the frozen fixtures.
#[test]
fn fixture_evaluation_meets_every_documented_floor() {
    let home = tempfile::tempdir().unwrap();
    let scratch_ws = scratch_workspace(true);
    let out_dir = tempfile::tempdir().unwrap();
    let report = out_dir.path().join("report.json");
    let out = run_evals_in(
        scratch_ws.path(),
        home.path(),
        &[
            "--fixtures",
            "--gate",
            "0.746",
            "--nav-gate",
            "1.0",
            "--route-gate",
            "0.916",
            "--decide-gate",
            "0.90",
            "--out",
            report.to_str().unwrap(),
        ],
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "a floor was missed\nstderr: {stderr}\nstdout: {stdout}"
    );
    for gate in [
        "nDCG@10",
        "navigated",
        "routed",
        "decide",
        "knowledge_update",
        "abstention",
        "temporal",
        "lifecycle",
        "portability",
        "public",
    ] {
        assert!(
            stdout.contains(&format!("gate passed: {gate} ")),
            "gate {gate} was not evaluated\nstdout: {stdout}"
        );
    }
    assert!(report.is_file(), "--out names the result file");
    assert!(
        !scratch_ws.path().join("evals/results").exists(),
        "--out replaces the default result path"
    );
}

#[test]
fn impossible_decide_gate_fails_offline_fixture_run() {
    let home = tempfile::tempdir().unwrap();
    let scratch_ws = scratch_workspace(true);
    let out_dir = tempfile::tempdir().unwrap();
    let report = out_dir.path().join("report.json");
    let out = run_evals_in(
        scratch_ws.path(),
        home.path(),
        &[
            "--fixtures",
            "--decide-gate",
            "1.1",
            "--out",
            report.to_str().unwrap(),
        ],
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
    assert_eq!(
        stdout.matches("GATE FAILED").count() + stderr.matches("GATE FAILED").count(),
        1,
        "only the impossible gate is missed\nstderr: {stderr}\nstdout: {stdout}"
    );
    assert!(
        report.is_file(),
        "a missed gate still leaves the results of the run"
    );
}

/// A live corpus of `docs` documents of CJK prose, the script that costs
/// the most tokens per character, and one query that every one of them
/// answers. Each body is several full chunks, so every result is as
/// expensive as a result can be.
fn dense_script_workspace(docs: usize) -> tempfile::TempDir {
    let ws = scratch_workspace(true);
    let body = "潮".repeat(1190);
    let mut relevant = Vec::new();
    for i in 0..docs {
        std::fs::write(
            ws.path().join(format!("skills/tide{i}.md")),
            format!("---\ntitle: tide log {i}\nkind: skill\n---\n{body}\n"),
        )
        .unwrap();
        relevant.push(serde_json::json!({ "doc": format!("tide{i}"), "grade": 1 }));
    }
    let query = serde_json::json!({ "id": "d1", "query": "tide log", "relevant": relevant });
    std::fs::write(ws.path().join("evals/queries.jsonl"), format!("{query}\n")).unwrap();
    ws
}

fn read_report(path: &std::path::Path) -> serde_json::Value {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

#[test]
fn ranking_metrics_are_measured_at_depth_k() {
    let home = tempfile::tempdir().unwrap();
    let ws = dense_script_workspace(10);
    let report = ws.path().join("report.json");
    let out = run_evals_in(ws.path(), home.path(), &["--out", report.to_str().unwrap()]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "stderr: {stderr}\nstdout: {stdout}");
    let report = read_report(&report);

    // Every relevant document can be returned at k=10, whatever it costs.
    let row = &report["per_query"][0];
    assert_eq!(row["recall_10"], 1.0, "{row}");
    assert_eq!(row["returned"], 10, "{row}");
    assert_eq!(row["truncated"], false, "{row}");
    assert_eq!(report["aggregate"]["hash"]["recall_10"], 1.0);

    // The page an agent gets without naming a budget is its own metric,
    // and the default budget holds a full page of full chunks.
    let view = &report["agent_view_per_query"][0];
    assert_eq!(view["id"], "d1", "{view}");
    assert_eq!(view["returned"], 10, "{view}");
    assert_eq!(view["truncated"], false, "{view}");
    assert_eq!(view["recall_10"], 1.0, "{view}");
    assert_eq!(
        report["aggregate"]["agent_view"]["recall_10"],
        view["recall_10"]
    );
}

/// A live corpus of two documents and one query, small enough that every
/// ablation arm runs in moments.
fn small_workspace() -> tempfile::TempDir {
    let ws = scratch_workspace(true);
    for (stem, title, body) in [
        (
            "ledger",
            "ledger notes",
            "sqlite keeps the exact state of the ledger",
        ),
        (
            "vectors",
            "vector notes",
            "lance stores the chunk vectors on disk",
        ),
    ] {
        std::fs::write(
            ws.path().join(format!("skills/{stem}.md")),
            format!("---\ntitle: {title}\nkind: skill\n---\n{body}\n"),
        )
        .unwrap();
    }
    let query = serde_json::json!({
        "id": "s1",
        "query": "sqlite exact state",
        "relevant": [{ "doc": "ledger", "grade": 2 }],
    });
    std::fs::write(ws.path().join("evals/queries.jsonl"), format!("{query}\n")).unwrap();
    ws
}

#[test]
fn ablation_honours_the_ndcg_gate() {
    let home = tempfile::tempdir().unwrap();
    let ws = small_workspace();
    let report = ws.path().join("ablation.json");
    let run = |floor: &str| {
        let out = run_evals_in(
            ws.path(),
            home.path(),
            &[
                "--ablate",
                "--gate",
                floor,
                "--out",
                report.to_str().unwrap(),
            ],
        );
        (
            out.status.code(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    };
    let (code, stdout, stderr) = run("1.1");
    assert_eq!(code, Some(1), "stderr: {stderr}\nstdout: {stdout}");
    assert_eq!(
        stderr.matches("GATE FAILED: nDCG@10").count(),
        1,
        "{stderr}"
    );
    assert!(report.is_file(), "a missed gate still leaves the results");

    let (code, stdout, stderr) = run("0.5");
    assert_eq!(code, Some(0), "stderr: {stderr}\nstdout: {stdout}");
    assert!(stdout.contains("gate passed: nDCG@10"), "{stdout}");
}

#[test]
fn modes_refuse_the_flags_they_cannot_honour() {
    let home = tempfile::tempdir().unwrap();
    let ws = small_workspace();
    let report = ws.path().join("report.json");
    for (args, named) in [
        (vec!["--ablate", "--nav-gate", "1.0"], "--nav-gate"),
        (vec!["--ablate", "--route-gate", "1.0"], "--route-gate"),
        (vec!["--ablate", "--sparse"], "--sparse"),
        (vec!["--ablate", "--candle-ab"], "--candle-ab"),
    ] {
        let mut args = args;
        args.extend(["--out", report.to_str().unwrap()]);
        let out = run_evals_in(ws.path(), home.path(), &args);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {stderr}");
        assert!(stderr.contains(named), "{args:?}: {stderr}");
        assert!(!report.exists(), "{args:?} ran before being refused");
    }
}

#[cfg(not(feature = "candle-perf"))]
#[test]
fn candle_modes_are_refused_without_the_candle_build() {
    let home = tempfile::tempdir().unwrap();
    let ws = small_workspace();
    let report = ws.path().join("report.json");
    for args in [
        vec!["--candle"],
        vec!["--gate", "0.5", "--candle"],
        vec!["--ablate", "--candle"],
        vec!["--candle-ab"],
        vec!["--fixtures", "--candle-exact-probe"],
    ] {
        let mut args = args;
        if !args.contains(&"--candle-exact-probe") {
            args.extend(["--out", report.to_str().unwrap()]);
        }
        let out = run_evals_in(ws.path(), home.path(), &args);
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(
            out.status.code(),
            Some(2),
            "{args:?}\nstderr: {stderr}\nstdout: {stdout}"
        );
        assert!(stderr.contains("candle-perf"), "{args:?}: {stderr}");
        assert!(!report.exists(), "{args:?} produced results");
    }
}

/// One run reports every configuration the ranking defaults are chosen
/// between, each with its metrics per query.
#[test]
fn ablation_reports_every_tuning_arm() {
    let home = tempfile::tempdir().unwrap();
    let ws = scratch_workspace(true);
    // The query's words are split between the manual's top heading and
    // the body of one of its sections. A chunk's text holds its own
    // section; only its breadcrumb names the headings above it. So only an
    // arm that embeds the breadcrumb sees four of the query's words in one
    // chunk and ranks the manual above the timetable, which holds three.
    for (stem, title, kind, body) in [
        (
            "manual",
            "pump manual",
            "source",
            "# zanzibar protocol\n\n## overview\n\nthe unit has two stages\n\n\
             ## startup\n\nopen the valve before priming",
        ),
        (
            "timetable",
            "boat times",
            "skill",
            "the zanzibar protocol ferry leaves at noon",
        ),
    ] {
        std::fs::write(
            ws.path().join(format!("skills/{stem}.md")),
            format!("---\ntitle: {title}\nkind: {kind}\n---\n{body}\n"),
        )
        .unwrap();
    }
    let query = serde_json::json!({
        "id": "h1",
        "query": "zanzibar protocol ferry valve priming",
        "relevant": [{ "doc": "manual", "grade": 2 }],
    });
    std::fs::write(ws.path().join("evals/queries.jsonl"), format!("{query}\n")).unwrap();
    let report = ws.path().join("ablation.json");
    let out = run_evals_in(
        ws.path(),
        home.path(),
        &["--ablate", "--out", report.to_str().unwrap()],
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    let report = read_report(&report);
    let arms = report["results"].as_array().unwrap();

    // (arm, pool size, MaxSim weight, dense weight, lexical leg, breadcrumb)
    for (name, pool, maxsim, dense, lexical, breadcrumb) in [
        ("full-blend", 100, 0.70, 0.0, false, false),
        ("pool-25", 25, 0.70, 0.0, false, false),
        ("pool-50", 50, 0.70, 0.0, false, false),
        ("dense-0.15", 100, 0.55, 0.15, false, false),
        ("dense-0.30", 100, 0.40, 0.30, false, false),
        ("dense-0.45", 100, 0.25, 0.45, false, false),
        ("dense-0.60", 100, 0.10, 0.60, false, false),
        ("full-blend+sparse", 100, 0.62, 0.0, true, false),
        ("dense-0.30+sparse", 100, 0.32, 0.30, true, false),
        ("breadcrumb", 100, 0.70, 0.0, false, true),
        ("pool-25+sparse", 25, 0.62, 0.0, true, false),
        ("pool-25+sparse+breadcrumb", 25, 0.62, 0.0, true, true),
        ("dense-0.15+pool-25+sparse", 25, 0.47, 0.15, true, false),
        ("dense-0.15+pool-50+sparse", 50, 0.47, 0.15, true, false),
    ] {
        let found: Vec<_> = arms.iter().filter(|a| a["arm"] == name).collect();
        assert_eq!(found.len(), 1, "arm {name}");
        let arm = found[0];
        let close = |field: &str, want: f64| {
            let got = arm["blend"][field].as_f64().unwrap();
            assert!((got - want).abs() < 1e-6, "{name} {field}: {got}");
        };
        assert_eq!(arm["blend"]["top_k"], pool, "{name}");
        close("w_maxsim", maxsim);
        close("w_dense", dense);
        assert_eq!(arm["sparse"], lexical, "{name}");
        assert_eq!(arm["breadcrumb"], breadcrumb, "{name}");
        let row = &arm["per_query"][0];
        assert_eq!(row["id"], "h1", "{name}");
        for metric in ["recall_5", "recall_10", "mrr", "ndcg_10"] {
            assert!(row[metric].is_f64(), "{name} {metric}: {row}");
            assert!(arm["aggregate"][metric].is_f64(), "{name} {metric}");
        }
    }
    let mrr = |name: &str| {
        arms.iter().find(|a| a["arm"] == name).unwrap()["aggregate"]["mrr"]
            .as_f64()
            .unwrap()
    };
    assert_eq!(mrr("full-blend"), 0.5);
    assert_eq!(mrr("breadcrumb"), 1.0);
    // The hash embedder has no dense share, so `full-blend` is the rerank
    // alone and no tuning arm repeats it.
    assert!(arms.iter().all(|a| a["arm"] != "dense-0.00"));
}
