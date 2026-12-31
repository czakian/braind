use std::fs;
use std::process::Command;

const MANIFEST: &str = r#"schema = "brain-verify/manifest@2"
name = "worker-test"
copy_sources = ["Check.lean"]

[[lean_modules]]
name = "Check"

[[negatives]]
name = "first"
file = "Check.lean"
find = "ok 5"
replace = "ok 10"
expect_substring = "is false"

[[negatives]]
name = "second"
file = "Check.lean"
find = "ok 7"
replace = "ok 11"
expect_substring = "is false"
"#;

#[test]
fn replay_parallel_and_memoized_are_identical_and_invalidate_on_drift() {
    let home = tempfile::tempdir().unwrap();
    let coord = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    fs::write(
        home.path().join("prove-rs.toml"),
        format!("trusted_repo_roots = [{:?}]\n", repo.path()),
    )
    .unwrap();
    fs::write(
        coord.path().join("coord.toml"),
        "max_concurrent_replays = 2\n",
    )
    .unwrap();
    fs::write(
        repo.path().join("lean-toolchain"),
        "leanprover/lean4:v4.36.0\n",
    )
    .unwrap();
    let path = repo.path().join("verify.toml");
    fs::write(&path, MANIFEST).unwrap();
    let proof = "abbrev ok (n : Nat) : Prop := n < 10\ntheorem a : ok 5 := by decide\ntheorem b : ok 7 := by decide\n";
    fs::write(repo.path().join("Check.lean"), proof).unwrap();

    let run = |args: &[&str], success: bool| {
        let out = Command::new(env!("CARGO_BIN_EXE_braind"))
            .env("BRAIND_HOME", home.path())
            .env("BRAIND_COORD_DIR", coord.path())
            .current_dir(repo.path())
            .args(["verify", "replay", "verify.toml"])
            .args(args)
            .output()
            .unwrap();
        let log = String::from_utf8(out.stderr).unwrap();
        assert_eq!(out.status.success(), success, "{args:?}: {log}");
        (out.stdout, log)
    };
    assert!(run(&["--jobs", "0"], false).1.contains("positive integer"));
    let serial = run(&["--jobs", "1", "--no-memoize"], true).0;
    let cache = coord.path().join("negative-cache-v1");
    assert!(!cache.exists());
    let module_profile = |log: &str| {
        let profile: serde_json::Value = serde_json::from_str(log.lines().last().unwrap()).unwrap();
        profile["modules"]["Check"].clone()
    };
    let (cold, log) = run(&["--jobs", "2", "--timings"], true);
    assert_eq!(cold, serial);
    assert!(log.contains("reused 0/2"), "{log}");
    let module = module_profile(&log);
    assert_eq!(module["source_lines"], 3);
    assert!(module["positive_ms"].is_u64());
    assert_eq!(module["negative_runs"], 2);
    assert_eq!(module["negative_rejections"], 2);
    assert!(module["negative_ms"].is_u64());
    let (warm, log) = run(&["--timings"], true);
    assert_eq!(warm, serial);
    assert!(log.contains("reused 2/2"), "{log}");
    let module = module_profile(&log);
    assert_eq!(module["negative_runs"], 0);
    assert_eq!(module["negative_rejections"], 0);
    assert_eq!(module["negative_ms"], 0);
    let (rebuilt, log) = run(&["--refresh"], true);
    assert_eq!(rebuilt, serial);
    assert!(log.contains("reused 0/2"), "{log}");
    let (bypass, log) = run(&["--no-memoize"], true);
    assert_eq!(bypass, serial);
    assert!(!log.contains("reused"));
    assert!(run(&["--no-memoize", "--refresh"], false)
        .1
        .contains("conflicts"));
    let file = fs::read_dir(&cache)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    fs::write(file, "broken").unwrap();
    let (repaired, log) = run(&[], true);
    assert_eq!(repaired, serial);
    assert!(log.contains("reused 1/2"), "{log}");

    fs::write(&path, MANIFEST.replace("ok 11", "ok 12")).unwrap();
    let (modified, log) = run(&[], true);
    assert_ne!(modified, serial);
    assert!(log.contains("reused 1/2"), "{log}");
    fs::write(&path, MANIFEST).unwrap();

    let (skipped, log) = run(&["--no-negatives"], true);
    assert!(!log.contains("reused"));
    let receipt: brain_verify::VerificationReceipt = serde_json::from_slice(&skipped).unwrap();
    assert_eq!(
        (
            receipt.negatives_declared,
            receipt.negatives_checked,
            receipt.negatives_passed
        ),
        (2, 0, 0)
    );

    // Both CLI formats must preserve the incomplete-control verdict.
    let file = home.path().join("prior.json");
    let gate = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_braind"))
            .env("BRAIND_HOME", home.path())
            .env("BRAIND_COORD_DIR", coord.path())
            .current_dir(repo.path())
            .args(["verify", "freshness", "--receipt"])
            .arg(&file)
            .args(args)
            .output()
            .unwrap()
    };
    fs::write(&file, &skipped).unwrap();
    assert!(gate(&[]).status.success());
    let wrapped = serde_json::json!({"receipt": receipt, "profile": {"reused_receipt":true}});
    fs::write(&file, wrapped.to_string()).unwrap();
    let stale = gate(&["--require-fresh"]);
    assert_eq!(stale.status.code(), Some(1));
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&stale.stdout).unwrap()["fresh"],
        false
    );

    fs::write(&path, MANIFEST.replace("is false", "wrong diagnostic")).unwrap();
    let (_, log) = run(&[], false);
    assert!(
        log.contains("first") && log.contains("wrong diagnostic"),
        "{log}"
    );
    fs::write(&path, MANIFEST).unwrap();
    fs::write(
        repo.path().join("Check.lean"),
        proof.replace("n < 10", "n < 11"),
    )
    .unwrap();
    let (_, log) = run(&[], false);
    assert!(log.contains("first") && log.contains("survived"), "{log}");

    // A large proof prompts review without changing the receipt or its verdict.
    let long = format!("{proof}{}", "-- padding\n".repeat(997));
    fs::write(repo.path().join("Check.lean"), long).unwrap();
    let (reported, log) = run(&[], true);
    assert!(log.contains("Consider splitting independent proof families in Check"));
    let (timed, log) = run(&["--timings"], true);
    assert_eq!(reported, timed);
    assert_eq!(module_profile(&log)["review_split"], true);
}

#[test]
fn quoted_failure_and_linter_do_not_credit_a_successful_proof() {
    for (source, find, replace, diagnostic) in [
        (
            "/--\nerror: Tactic `decide` proved that the proposition\n  0 = 1\nis false\n-/\n#guard_msgs in\nexample : 0 = 1 := by decide\n",
            "0 = 1 :=",
            "0 = 0 :=",
            "Docstring on `#guard_msgs`",
        ),
        (
            "def f («No goals to be solved» : Nat) := «No goals to be solved»\ntheorem t : f 0 = 0 := rfl\n",
            ":= «No goals to be solved»",
            ":= 0",
            "is not explicitly referenced",
        ),
    ] {
        let repo = tempfile::tempdir().unwrap();
        let path = repo.path();
        fs::write(
            path.join("prove-rs.toml"),
            format!("trusted_repo_roots = [{path:?}]\n"),
        )
        .unwrap();
        fs::write(path.join("lean-toolchain"), "leanprover/lean4:v4.36.0\n").unwrap();
        fs::write(path.join("Check.lean"), source).unwrap();
        let header = MANIFEST.split_once("[[negatives]]").unwrap().0;
        fs::write(
            path.join("verify.toml"),
            format!("{header}[[negatives]]\nname = \"false-credit\"\nfile = \"Check.lean\"\nfind = {find:?}\nreplace = {replace:?}\n"),
        )
        .unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_braind"))
            .env("BRAIND_HOME", path)
            .env("BRAIND_COORD_DIR", path)
            .current_dir(path)
            .args(["verify", "replay", "verify.toml"])
            .output()
            .unwrap();
        let log = String::from_utf8(out.stderr).unwrap();
        assert!(!out.status.success());
        assert!(log.contains("unrecognized error diagnostic") && log.contains(diagnostic), "{log}");
        let cache = path.join("negative-cache-v1");
        assert!(!cache.exists() || fs::read_dir(cache).unwrap().next().is_none());
    }
}

#[cfg(unix)]
#[test]
fn rust_mutants_require_both_translation_trace_and_valid_rejection() {
    let repo = tempfile::tempdir().unwrap();
    let path = repo.path();
    fs::write(
        path.join("prove-rs.toml"),
        format!("trusted_repo_roots = [{path:?}]\n"),
    )
    .unwrap();
    fs::write(path.join("lean-toolchain"), "leanprover/lean4:v4.36.0\n").unwrap();
    fs::write(
        path.join("flags.rs"),
        "pub fn approved() -> bool { true }\n",
    )
    .unwrap();
    fs::write(
        path.join("Check.lean"),
        "import Flags\nexample : flags.approved = Aeneas.Std.Result.ok true := by rfl\n",
    )
    .unwrap();
    fs::write(
        path.join("verify.toml"),
        r#"schema = "brain-verify/manifest@2"
name = "trace-test"
copy_sources = ["flags.rs", "Check.lean"]
[rust_extract]
entry = "flags.rs"
edition = "2021"
[[lean_modules]]
name = "Flags"
[[lean_modules]]
name = "Check"
[[negatives]]
file = "flags.rs"
name = "not-approved"
find = "true"
replace = "false"
"#,
    )
    .unwrap();
    let run = |args: &[&str], expected: &str| {
        let out = Command::new(env!("CARGO_BIN_EXE_braind"))
            .env("BRAIND_HOME", path)
            .env("BRAIND_COORD_DIR", path)
            .current_dir(path)
            .args(["verify", "replay", "verify.toml"])
            .args(args)
            .output()
            .unwrap();
        let log = String::from_utf8(out.stderr).unwrap();
        assert!(out.status.success() && log.contains(expected), "{log}");
        out.stdout
    };
    let cold = run(&["--refresh"], "reused 0/1");
    assert!(!path.join("audited-receipts-v1").exists());
    assert_eq!(run(&[], "including 1 Aeneas"), cold);
    let cache = path.join("negative-cache-v1");
    let corrupt = |trace: bool| {
        let file = fs::read_dir(&cache)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|file| {
                file.file_name()
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .starts_with("aeneas-")
                    == trace
            })
            .unwrap();
        fs::write(file, "corrupt").unwrap();
    };
    corrupt(true);
    assert_eq!(
        run(
            &[],
            "reused 1/1 negative-control diagnostics, including 0 Aeneas"
        ),
        cold
    );
    corrupt(false);
    assert_eq!(run(&[], "reused 0/1"), cold);
    fs::write(
        path.join("flags.rs"),
        "// new input\npub fn approved() -> bool { true }\n",
    )
    .unwrap();
    assert_ne!(run(&[], "reused 0/1"), cold);
}

#[test]
fn replay_without_controls_prints_no_evidence_refs() {
    let repo = tempfile::tempdir().unwrap();
    let path = repo.path();
    let write = |name: &str, body: &str| fs::write(path.join(name), body).unwrap();
    write(
        "prove-rs.toml",
        &format!("trusted_repo_roots = [{path:?}]\n"),
    );
    write("lean-toolchain", "leanprover/lean4:v4.36.0\n");
    write(
        "Check.lean",
        "abbrev p : Prop := 5 < 10\ntheorem t : p := by decide\n",
    );
    write("Audit.lean", "import Check\n");
    write(
        "index.json",
        r#"{"lean": "4.36.0", "claims": [{"theorem": "t", "statement": "p", "axioms": [], "directSelectedDependencies": []}]}"#,
    );
    write(
        "verify.toml",
        r#"schema = "brain-verify/manifest@2"
name = "evidence"
copy_sources = ["Check.lean", "Audit.lean"]
proof_index_helper = true
[[lean_modules]]
name = "Check"
[audit]
module = "Audit"
expected_index = "index.json"
[[obligations]]
id = "t"
obligation_kind = "lean_spec"
expected_prop_module = "Check"
expected_prop_name = "p"
submitted_theorem = "t"
[[negatives]]
name = "false-bound"
file = "Check.lean"
find = "5 < 10"
replace = "11 < 10"
expect_substring = "is false"
"#,
    );
    let replay = |args: &[&str]| -> serde_json::Value {
        let out = Command::new(env!("CARGO_BIN_EXE_braind"))
            .env("BRAIND_HOME", path)
            .env("BRAIND_COORD_DIR", path)
            .current_dir(path)
            .args(["verify", "replay", "verify.toml", "--no-memoize"])
            .args(args)
            .output()
            .unwrap();
        let log = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{args:?}: {log}");
        serde_json::from_slice(&out.stdout).unwrap()
    };

    let partial = replay(&["--no-negatives"]);
    assert_eq!(partial["verdict"], "proved");
    assert_eq!(
        partial["proof_evidence_refs"],
        serde_json::json!([]),
        "{partial}"
    );
    let reason = partial["proof_evidence_withheld"].as_str().unwrap();
    assert!(reason.contains("0 of 1 negative controls"), "{reason}");

    let complete = replay(&[]);
    assert_eq!(complete["proof_evidence_refs"].as_array().unwrap().len(), 1);
    assert!(complete.get("proof_evidence_withheld").is_none());
}
