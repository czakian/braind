use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;

use brain_verify::{
    check_llbc, check_receipt_freshness, check_receipt_freshness_on_disk, replay_manifest,
    toolchain_status, ReplayOptions, VerificationReceipt, VerifyError, VerifyManifest,
    MANIFEST_SCHEMA, PROOF_RECEIPT_SCHEMA, STANDARD_AXIOMS,
};
use serde_json::json;

fn write_file(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, content).unwrap();
}

fn minimal_repo() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    write_file(
        &dir.path().join("lean-toolchain"),
        "leanprover/lean4:v4.36.0\n",
    );
    write_file(
        &dir.path().join("bound.rs"),
        "pub fn within(actual: u32, limit: u32) -> bool {\n    actual <= limit\n}\n",
    );
    write_file(
        &dir.path().join("BoundProof.lean"),
        concat!(
            "import Bound\n",
            "open Aeneas Aeneas.Std\n\n",
            "theorem within_spec (x y : U32) :\n",
            "    bound.within x y = Result.ok true ↔ x.val ≤ y.val := by\n",
            "  simp only [bound.within, Result.ok.injEq, decide_eq_true_eq]\n",
            "  rfl\n",
        ),
    );
    write_file(
        &dir.path().join("Audit.lean"),
        concat!(
            "import ProofIndex\n",
            "import BoundProof\n\n",
            "run_cmd Lean.Elab.Command.liftTermElabM do\n",
            "  printProofIndex #[`within_spec]\n",
        ),
    );
    write_file(
        &dir.path().join("index.json"),
        &serde_json::to_string_pretty(&json!({
            "lean": "4.36.0",
            "claims": [{
                "theorem": "within_spec",
                "statement": "∀ (x y : Aeneas.Std.U32), bound.within x y = Aeneas.Std.Result.ok true ↔ ↑x ≤ ↑y",
                "axioms": ["propext", "Classical.choice", "Quot.sound"],
                "directSelectedDependencies": []
            }]
        }))
        .unwrap(),
    );
    dir
}

#[test]
fn freshness_kernel_enforces_all_guards() {
    assert_eq!(
        check_receipt_freshness(0, true, true, true, true, true),
        Err(1)
    );
    assert_eq!(
        check_receipt_freshness(0, false, false, false, false, false),
        Err(1)
    );
    assert_eq!(
        check_receipt_freshness(1, true, true, true, true, true),
        Ok(true)
    );
    for case in 0..5 {
        let mut flags = [true; 5];
        flags[case] = false;
        assert_eq!(
            check_receipt_freshness(3, flags[0], flags[1], flags[2], flags[3], flags[4]),
            Ok(false),
            "flag {case} = false must report stale"
        );
    }
}

#[test]
fn check_llbc_rejects_truncated_wrong_crate_and_errors() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bound.llbc");

    let mut bytes = br#"{"translated":{"crate_name":"bound","data":""#.to_vec();
    bytes.resize(4096, b'x');
    fs::write(&path, &bytes).unwrap();
    let err = check_llbc(&path).unwrap_err().to_string();
    assert!(err.contains("4096 bytes") && err.contains("TMPDIR"));

    bytes.extend_from_slice(br#""},"has_errors":false}"#);
    fs::write(&path, &bytes).unwrap();
    check_llbc(&path).unwrap();

    let wrong = dir.path().join("other.llbc");
    fs::copy(&path, &wrong).unwrap();
    assert!(matches!(check_llbc(&wrong), Err(VerifyError::Llbc(_))));

    fs::write(
        &path,
        br#"{"translated":{"crate_name":"bound"},"has_errors":true}"#,
    )
    .unwrap();
    assert!(matches!(check_llbc(&path), Err(VerifyError::Llbc(_))));
}

#[test]
fn manifest_validation_rejects_unsafe_and_invalid_specs() {
    let repo = minimal_repo();
    let outside = tempfile::tempdir().unwrap();
    let outside_file = outside.path().join("secret.rs");
    write_file(&outside_file, "pub fn secret() -> u8 { 1 }\n");
    symlink(&outside_file, repo.path().join("escape.rs")).unwrap();

    write_file(&repo.path().join("bad.llbc"), "{}");
    write_file(&repo.path().join("bad.olean"), "");
    write_file(&repo.path().join("ProofIndex.lean"), "import Lean\n");

    let bad_manifests = [
        (
            "invalid schema",
            r#"
schema = "wrong@0"
name = "t"
copy_sources = ["bound.rs"]
"#,
        ),
        (
            "absolute path",
            r#"
schema = "brain-verify/manifest@1"
name = "t"
copy_sources = ["/etc/passwd"]
"#,
        ),
        (
            "parent traversal",
            r#"
schema = "brain-verify/manifest@1"
name = "t"
copy_sources = ["../secret.rs"]
"#,
        ),
        (
            "dot segment",
            r#"
schema = "brain-verify/manifest@1"
name = "t"
copy_sources = ["./bound.rs"]
"#,
        ),
        (
            "llbc input",
            r#"
schema = "brain-verify/manifest@1"
name = "t"
copy_sources = ["bad.llbc"]
"#,
        ),
        (
            "olean input",
            r#"
schema = "brain-verify/manifest@1"
name = "t"
copy_sources = ["bad.olean"]
"#,
        ),
        (
            "duplicate source",
            r#"
schema = "brain-verify/manifest@1"
name = "t"
copy_sources = ["bound.rs", "bound.rs"]
"#,
        ),
        (
            "symlink escape",
            r#"
schema = "brain-verify/manifest@1"
name = "t"
copy_sources = ["escape.rs"]
"#,
        ),
        (
            "empty find in negative",
            r#"
schema = "brain-verify/manifest@1"
name = "t"
copy_sources = ["bound.rs"]
[rust_extract]
entry = "bound.rs"
[[negatives]]
name = "empty"
file = "bound.rs"
find = ""
replace = "x"
"#,
        ),
        (
            "non-standard allowed axiom",
            r#"
schema = "brain-verify/manifest@1"
name = "t"
copy_sources = ["bound.rs", "BoundProof.lean", "Audit.lean"]
[audit]
module = "Audit"
expected_index = "index.json"
allowed_axioms = ["propext", "sorryAx"]
"#,
        ),
        (
            "proof_index_helper collision",
            r#"
schema = "brain-verify/manifest@1"
name = "t"
copy_sources = ["bound.rs", "ProofIndex.lean"]
proof_index_helper = true
"#,
        ),
        (
            "audit module duplicated in lean_modules",
            r#"
schema = "brain-verify/manifest@1"
name = "t"
copy_sources = ["bound.rs", "BoundProof.lean", "Audit.lean"]
[[lean_modules]]
name = "Audit"
[audit]
module = "Audit"
expected_index = "index.json"
"#,
        ),
        (
            "unknown field rejected",
            r#"
schema = "brain-verify/manifest@1"
name = "t"
copy_sources = ["bound.rs"]
extra_field = 123
"#,
        ),
    ];

    for (label, toml_src) in bad_manifests {
        let res = VerifyManifest::parse_and_validate(toml_src, repo.path());
        assert!(res.is_err(), "expected rejection for case: {label}");
    }

    // Valid manifest parses cleanly.
    let ok = format!(
        r#"
schema = "{MANIFEST_SCHEMA}"
name = "bound-check"
copy_sources = ["bound.rs", "BoundProof.lean", "Audit.lean"]
proof_index_helper = true
[rust_extract]
entry = "bound.rs"
edition = "2024"
[[lean_modules]]
name = "Bound"
[[lean_modules]]
name = "BoundProof"
[audit]
module = "Audit"
expected_index = "index.json"
[[negatives]]
name = "flip_le"
file = "bound.rs"
find = "actual <= limit"
replace = "actual < limit"
"#
    );
    let parsed = VerifyManifest::parse_and_validate(&ok, repo.path()).unwrap();
    assert_eq!(parsed.effective_crate_name().as_deref(), Some("bound"));
    assert_eq!(
        parsed.audit.as_ref().unwrap().allowed_axioms,
        STANDARD_AXIOMS.iter().map(|s| s.to_string()).collect::<Vec<_>>()
    );
}

#[test]
fn toolchain_status_handles_missing_dir_without_error() {
    let status = toolchain_status(Some(Path::new("/nonexistent/braind-lean4-dir")));
    assert_eq!(status.pin, "b89ab1e");
    assert!(!status.aeneas_lean_backend);
}

#[test]
fn freshness_on_disk_detects_drift_deletion_manifest_edit_and_tamper() {
    let repo = minimal_repo();
    write_file(
        &repo.path().join("verify.toml"),
        r#"
schema = "brain-verify/manifest@1"
name = "bound-e2e"
copy_sources = ["bound.rs", "BoundProof.lean", "Audit.lean"]
proof_index_helper = true

[rust_extract]
entry = "bound.rs"
edition = "2024"

[[lean_modules]]
name = "Bound"

[[lean_modules]]
name = "BoundProof"

[audit]
module = "Audit"
expected_index = "index.json"

[[negatives]]
name = "flip_rust_le"
file = "bound.rs"
find = "actual <= limit"
replace = "actual < limit"

[[negatives]]
name = "weaken_lean_spec"
file = "BoundProof.lean"
find = "x.val ≤ y.val"
replace = "x.val < y.val"
"#,
    );

    let opts = ReplayOptions::default();
    let receipt = replay_manifest(&repo.path().join("verify.toml"), repo.path(), &opts).unwrap();
    assert_eq!(receipt.schema, PROOF_RECEIPT_SCHEMA);
    assert_eq!(receipt.verdict, "proved");
    assert_eq!(receipt.claims.len(), 1);
    assert_eq!(receipt.claims[0].theorem, "within_spec");
    assert_eq!(
        receipt.axioms_union,
        vec!["Classical.choice", "Quot.sound", "propext"]
    );
    assert_eq!(receipt.negatives_declared, 2);
    assert_eq!(receipt.negatives_checked, 2);
    assert_eq!(receipt.negatives_passed, 2);
    assert_eq!(receipt.receipt_sha256.len(), 64);

    // Skipping declared negatives must not yield a fresh receipt.
    let skipped = replay_manifest(
        &repo.path().join("verify.toml"),
        repo.path(),
        &ReplayOptions {
            run_negatives: false,
            ..ReplayOptions::default()
        },
    )
    .unwrap();
    assert_eq!(skipped.negatives_declared, 2);
    assert_eq!(skipped.negatives_checked, 0);
    assert_eq!(skipped.negatives_passed, 0);
    let skipped_report = check_receipt_freshness_on_disk(&skipped, repo.path()).unwrap();
    assert!(!skipped_report.fresh && !skipped_report.negatives_passed);

    // Fresh right after replay.
    let report = check_receipt_freshness_on_disk(&receipt, repo.path()).unwrap();
    assert!(report.fresh);
    assert!(report.manifest_matches);
    assert!(report.all_inputs_match);
    assert!(report.obligation_matches);
    assert!(report.drifted_files.is_empty());
    assert!(report.missing_files.is_empty());

    // Tamper receipt: non-standard axiom, failed negative, bad verdict, bad digest, empty inputs.
    let mut bad = receipt.clone();
    bad.axioms_union.push("sorryAx".into());
    assert!(!check_receipt_freshness_on_disk(&bad, repo.path()).unwrap().fresh);

    let mut bad = receipt.clone();
    bad.negatives_passed = 1;
    assert!(!check_receipt_freshness_on_disk(&bad, repo.path()).unwrap().fresh);

    let mut bad = receipt.clone();
    bad.negatives_declared = 0;
    bad.negatives_checked = 0;
    bad.negatives_passed = 0;
    assert!(!check_receipt_freshness_on_disk(&bad, repo.path()).unwrap().fresh);

    let mut bad = receipt.clone();
    bad.verdict = "failed".into();
    assert!(!check_receipt_freshness_on_disk(&bad, repo.path()).unwrap().fresh);

    let mut bad = receipt.clone();
    bad.obligation_digest = "00".repeat(32);
    let r = check_receipt_freshness_on_disk(&bad, repo.path()).unwrap();
    assert!(!r.fresh && !r.obligation_matches);

    let mut bad = receipt.clone();
    bad.source_shas = BTreeMap::new();
    assert!(matches!(
        check_receipt_freshness_on_disk(&bad, repo.path()),
        Err(VerifyError::InvalidReceipt(_))
    ));

    let mut bad: VerificationReceipt = receipt.clone();
    bad.manifest_path = "../outside.toml".into();
    assert!(matches!(
        check_receipt_freshness_on_disk(&bad, repo.path()),
        Err(VerifyError::PathViolation(_))
    ));

    // Edit source file -> drifted.
    write_file(
        &repo.path().join("bound.rs"),
        "pub fn within(actual: u32, limit: u32) -> bool {\n    actual < limit\n}\n",
    );
    let r = check_receipt_freshness_on_disk(&receipt, repo.path()).unwrap();
    assert!(!r.fresh);
    assert_eq!(r.drifted_files, vec!["bound.rs"]);

    // Restore bound.rs, edit manifest -> manifest drift.
    write_file(
        &repo.path().join("bound.rs"),
        "pub fn within(actual: u32, limit: u32) -> bool {\n    actual <= limit\n}\n",
    );
    let orig_manifest = fs::read_to_string(repo.path().join("verify.toml")).unwrap();
    write_file(
        &repo.path().join("verify.toml"),
        &format!("{orig_manifest}\n# edited\n"),
    );
    let r = check_receipt_freshness_on_disk(&receipt, repo.path()).unwrap();
    assert!(!r.fresh && !r.manifest_matches);
    assert!(r.drifted_files.contains(&"verify.toml".to_string()));

    // Restore manifest, delete source file -> missing.
    write_file(&repo.path().join("verify.toml"), &orig_manifest);
    fs::remove_file(repo.path().join("BoundProof.lean")).unwrap();
    let r = check_receipt_freshness_on_disk(&receipt, repo.path()).unwrap();
    assert!(!r.fresh);
    assert_eq!(r.missing_files, vec!["BoundProof.lean"]);
}

#[test]
fn replay_fails_when_negative_mutant_survives_or_substring_misses() {
    let repo = minimal_repo();
    write_file(
        &repo.path().join("survive.toml"),
        r#"
schema = "brain-verify/manifest@1"
name = "survive"
copy_sources = ["bound.rs", "BoundProof.lean", "Audit.lean"]
proof_index_helper = true

[rust_extract]
entry = "bound.rs"
edition = "2024"

[[lean_modules]]
name = "Bound"

[[lean_modules]]
name = "BoundProof"

[audit]
module = "Audit"
expected_index = "index.json"

[[negatives]]
name = "noop_mutant"
file = "bound.rs"
find = "actual <= limit"
replace = "actual <= limit"
"#,
    );
    let err = replay_manifest(
        &repo.path().join("survive.toml"),
        repo.path(),
        &ReplayOptions::default(),
    )
    .unwrap_err();
    assert!(matches!(err, VerifyError::NegativeSurvived { .. }));

    write_file(
        &repo.path().join("mismatch.toml"),
        r#"
schema = "brain-verify/manifest@1"
name = "mismatch"
copy_sources = ["bound.rs", "BoundProof.lean", "Audit.lean"]
proof_index_helper = true

[rust_extract]
entry = "bound.rs"
edition = "2024"

[[lean_modules]]
name = "Bound"

[[lean_modules]]
name = "BoundProof"

[audit]
module = "Audit"
expected_index = "index.json"

[[negatives]]
name = "wrong_expect"
file = "bound.rs"
find = "actual <= limit"
replace = "actual < limit"
expect_substring = "THIS_STRING_WILL_NEVER_APPEAR"
"#,
    );
    let err = replay_manifest(
        &repo.path().join("mismatch.toml"),
        repo.path(),
        &ReplayOptions::default(),
    )
    .unwrap_err();
    assert!(matches!(err, VerifyError::NegativeMismatch { .. }));
}
