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
            "abbrev within_prop : Prop :=\n",
            "  ∀ (x y : U32), bound.within x y = Result.ok true ↔ x.val ≤ y.val\n\n",
            "theorem within_spec : within_prop := by\n",
            "  intro x y\n",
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
                "statement": "within_prop",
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
    write_file(&repo.path().join("sub/bound.rs"), "pub fn f() {}\n");
    write_file(&repo.path().join("comp/config.json"), r#"{"challenge_module":"Challenge","solution_module":"Solution","theorem_names":["t"],"permitted_axioms":["propext"]}"#);
    write_file(&repo.path().join("comp/bad_config.json"), r#"{"challenge_module":"Challenge","solution_module":"Solution","theorem_names":["t"],"permitted_axioms":["propext","sorryAx"]}"#);
    write_file(&repo.path().join("comp/lakefile.toml"), "name = \"comp\"\n");
    write_file(&repo.path().join("comp/lake-manifest.json"), r#"{"version":"1.1.0","packagesDir":".lake/packages","packages":[],"lakeDir":".lake"}"#);
    write_file(&repo.path().join("pins/custom.tc"), "leanprover/lean4:v4.36.0\n");
    symlink(repo.path().join("bad.llbc"), repo.path().join("alias_llbc.rs")).unwrap();
    symlink(repo.path().join("bad.olean"), repo.path().join("alias_olean.lean")).unwrap();
    write_file(&repo.path().join("ProofIndex.lean"), "import Lean\n");

    let bad_manifests: [(&str, &str, &str); 21] = [
        (
            "invalid schema",
            r#"
schema = "wrong@0"
name = "t"
copy_sources = ["bound.rs"]
[rust_extract]
entry = "bound.rs"
"#,
            "unsupported schema",
        ),
        (
            "empty pipeline",
            r#"
schema = "brain-verify/manifest@2"
name = "t"
copy_sources = ["bound.rs"]
"#,
            "at least one verification step",
        ),
        (
            "absolute path",
            r#"
schema = "brain-verify/manifest@2"
name = "t"
copy_sources = ["/etc/passwd"]
[rust_extract]
entry = "bound.rs"
"#,
            "absolute path",
        ),
        (
            "parent traversal",
            r#"
schema = "brain-verify/manifest@2"
name = "t"
copy_sources = ["../secret.rs"]
[rust_extract]
entry = "bound.rs"
"#,
            "parent traversal",
        ),
        (
            "dot segment",
            r#"
schema = "brain-verify/manifest@2"
name = "t"
copy_sources = ["./bound.rs"]
[rust_extract]
entry = "bound.rs"
"#,
            "dot segment",
        ),
        (
            "interior dot segment",
            r#"
schema = "brain-verify/manifest@2"
name = "t"
copy_sources = ["sub/./bound.rs"]
[rust_extract]
entry = "sub/bound.rs"
"#,
            "dot segment",
        ),
        (
            "repeated separator",
            r#"
schema = "brain-verify/manifest@2"
name = "t"
copy_sources = ["sub//bound.rs"]
[rust_extract]
entry = "sub/bound.rs"
"#,
            "empty/repeated path separator",
        ),
        (
            "trailing separator",
            r#"
schema = "brain-verify/manifest@2"
name = "t"
copy_sources = ["bound.rs/"]
[rust_extract]
entry = "bound.rs"
"#,
            "trailing '/'",
        ),
        (
            "llbc input",
            r#"
schema = "brain-verify/manifest@2"
name = "t"
copy_sources = ["bound.rs", "bad.llbc"]
[rust_extract]
entry = "bound.rs"
"#,
            "generated artifact '.llbc'",
        ),
        (
            "olean input",
            r#"
schema = "brain-verify/manifest@2"
name = "t"
copy_sources = ["bound.rs", "bad.olean"]
[rust_extract]
entry = "bound.rs"
"#,
            "generated artifact '.olean'",
        ),
        (
            "contained symlink to llbc",
            r#"
schema = "brain-verify/manifest@2"
name = "t"
copy_sources = ["bound.rs", "alias_llbc.rs"]
[rust_extract]
entry = "bound.rs"
"#,
            "resolves to forbidden generated artifact '.llbc'",
        ),
        (
            "contained symlink to olean",
            r#"
schema = "brain-verify/manifest@2"
name = "t"
copy_sources = ["bound.rs", "alias_olean.lean"]
[rust_extract]
entry = "bound.rs"
"#,
            "resolves to forbidden generated artifact '.olean'",
        ),
        (
            "comparator config not in copy_sources",
            r#"
schema = "brain-verify/manifest@2"
name = "t"
copy_sources = ["bound.rs"]
[comparator]
config = "comp/config.json"
"#,
            "must be listed in copy_sources",
        ),
        (
            "comparator missing lakefile",
            r#"
schema = "brain-verify/manifest@2"
name = "t"
copy_sources = ["bound.rs", "comp/config.json"]
[comparator]
config = "comp/config.json"
"#,
            "lakefile.toml",
        ),
        (
            "comparator missing lake-manifest.json",
            r#"
schema = "brain-verify/manifest@2"
name = "t"
copy_sources = ["bound.rs", "comp/config.json", "comp/lakefile.toml"]
[comparator]
config = "comp/config.json"
"#,
            "lake-manifest.json",
        ),
        (
            "comparator non-standard permitted_axioms",
            r#"
schema = "brain-verify/manifest@2"
name = "t"
copy_sources = ["bound.rs", "comp/bad_config.json", "comp/lakefile.toml", "comp/lake-manifest.json"]
[comparator]
config = "comp/bad_config.json"
"#,
            "sorryAx",
        ),
        (
            "toolchain_file conflicts with copy_sources lean-toolchain",
            r#"
schema = "brain-verify/manifest@2"
name = "t"
toolchain_file = "pins/custom.tc"
copy_sources = ["bound.rs", "lean-toolchain"]
[rust_extract]
entry = "bound.rs"
"#,
            "conflicts with copy_sources entry",
        ),
        (
            "duplicate source",
            r#"
schema = "brain-verify/manifest@2"
name = "t"
copy_sources = ["bound.rs", "bound.rs"]
[rust_extract]
entry = "bound.rs"
"#,
            "duplicate entry",
        ),
        (
            "symlink escape",
            r#"
schema = "brain-verify/manifest@2"
name = "t"
copy_sources = ["escape.rs"]
[rust_extract]
entry = "escape.rs"
"#,
            "outside repo_root",
        ),
        (
            "empty find in negative",
            r#"
schema = "brain-verify/manifest@2"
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
            "must not be empty",
        ),
        (
            "non-standard allowed axiom",
            r#"
schema = "brain-verify/manifest@2"
name = "t"
copy_sources = ["bound.rs", "BoundProof.lean", "Audit.lean"]
[audit]
module = "Audit"
expected_index = "index.json"
allowed_axioms = ["propext", "sorryAx"]
"#,
            "sorryAx",
        ),
    ];

    for (label, toml_src, expected_sub) in bad_manifests {
        let err = VerifyManifest::parse_and_validate(toml_src, repo.path())
            .expect_err(&format!("expected rejection for case: {label}"))
            .to_string();
        assert!(
            err.contains(expected_sub),
            "case {label}: expected {expected_sub:?} in error {err:?}"
        );
    }

    let extra_bad = [
        (
            "proof_index_helper collision",
            r#"
schema = "brain-verify/manifest@2"
name = "t"
copy_sources = ["bound.rs", "ProofIndex.lean"]
proof_index_helper = true
[rust_extract]
entry = "bound.rs"
"#,
            "collides with copy_sources entry",
        ),
        (
            "audit module duplicated in lean_modules",
            r#"
schema = "brain-verify/manifest@2"
name = "t"
copy_sources = ["bound.rs", "BoundProof.lean", "Audit.lean"]
[[lean_modules]]
name = "Audit"
[audit]
module = "Audit"
expected_index = "index.json"
"#,
            "must not duplicate",
        ),
        (
            "unknown field rejected",
            r#"
schema = "brain-verify/manifest@2"
name = "t"
copy_sources = ["bound.rs"]
[rust_extract]
entry = "bound.rs"
extra_field = 123
"#,
            "unknown field",
        ),
        (
            "nested comparator toolchain conflict",
            r#"
schema = "brain-verify/manifest@2"
name = "t"
toolchain_file = "pins/custom.tc"
copy_sources = ["bound.rs", "comp/config.json", "comp/lakefile.toml", "comp/lake-manifest.json", "comp/lean-toolchain"]
[comparator]
config = "comp/config.json"
"#,
            "conflicts with comparator lean-toolchain",
        ),
    ];
    write_file(&repo.path().join("comp/lean-toolchain"), "leanprover/lean4:v4.35.0\n");
    for (label, toml_src, expected_sub) in extra_bad {
        let err = VerifyManifest::parse_and_validate(toml_src, repo.path())
            .expect_err(&format!("expected rejection for case: {label}"))
            .to_string();
        assert!(
            err.contains(expected_sub),
            "case {label}: expected {expected_sub:?} in error {err:?}"
        );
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
[[obligations]]
id = "within"
obligation_kind = "rust_impl"
target_symbol = "bound.within"
expected_prop_module = "BoundProof"
expected_prop_name = "within_prop"
submitted_theorem = "within_spec"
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
schema = "brain-verify/manifest@2"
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

[[obligations]]
id = "within"
obligation_kind = "rust_impl"
target_symbol = "bound.within"
expected_prop_module = "BoundProof"
expected_prop_name = "within_prop"
submitted_theorem = "within_spec"

[[negatives]]
name = "flip_rust_le"
file = "bound.rs"
find = "actual <= limit"
replace = "actual < limit"

[[negatives]]
name = "weaken_lean_spec"
file = "BoundProof.lean"
find = "theorem within_spec : within_prop := by"
replace = "theorem within_spec : ∀ (x y : U32), bound.within x y = Result.ok true → x.val ≤ y.val := by"
"#,
    );

    let opts = ReplayOptions::default();
    let cfg = brain_verify::ProveRsConfig {
        trusted_repo_roots: vec![repo.path().canonicalize().unwrap()],
        ..Default::default()
    };
    let receipt = replay_manifest(&repo.path().join("verify.toml"), repo.path(), &opts, &cfg).unwrap();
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
        &cfg,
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
schema = "brain-verify/manifest@2"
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

[[obligations]]
id = "within"
obligation_kind = "rust_impl"
target_symbol = "bound.within"
expected_prop_module = "BoundProof"
expected_prop_name = "within_prop"
submitted_theorem = "within_spec"

[[negatives]]
name = "noop_mutant"
file = "bound.rs"
find = "actual <= limit"
replace = "actual <= limit"
"#,
    );
    let cfg = brain_verify::ProveRsConfig {
        trusted_repo_roots: vec![repo.path().canonicalize().unwrap()],
        ..Default::default()
    };
    let err = replay_manifest(
        &repo.path().join("survive.toml"),
        repo.path(),
        &ReplayOptions::default(),
        &cfg,
    )
    .unwrap_err();
    assert!(matches!(err, VerifyError::NegativeSurvived { .. }));

    write_file(
        &repo.path().join("mismatch.toml"),
        r#"
schema = "brain-verify/manifest@2"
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

[[obligations]]
id = "within"
obligation_kind = "rust_impl"
target_symbol = "bound.within"
expected_prop_module = "BoundProof"
expected_prop_name = "within_prop"
submitted_theorem = "within_spec"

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
        &cfg,
    )
    .unwrap_err();
    assert!(matches!(err, VerifyError::NegativeMismatch { .. }));
}

fn recompute_receipt_digests(receipt: &mut VerificationReceipt) {
    use sha2::{Digest, Sha256};
    let hex = |bytes: &[u8]| {
        let mut h = Sha256::new();
        h.update(bytes);
        format!("{:x}", h.finalize())
    };
    let payload = json!({
        "replay_policy": "engine-driver@6",
        "manifest_sha256": receipt.manifest_sha256,
        "source_shas": receipt.source_shas,
        "claims": receipt.claims,
        "axioms_union": receipt.axioms_union,
        "proof_index_helper_sha256": receipt.proof_index_helper_sha256,
        "expected_index_sha256": receipt.expected_index_sha256,
        "extraction_snapshot_sha256": receipt.extraction_snapshot_sha256,
        "verified_obligations": receipt.verified_obligations,
        "comparator_config": receipt.comparator.as_ref().map(|c| (&c.config, c.paranoid)),
    });
    receipt.obligation_digest = hex(&serde_json::to_vec(&payload).unwrap());
    receipt.receipt_sha256.clear();
    receipt.receipt_sha256 = hex(&serde_json::to_vec(receipt).unwrap());
}

#[test]
fn non_proof_verdict_and_recomputed_tampered_receipts_and_crate_override() {
    // 1. Extraction-only manifest cannot earn verdict="proved" or fresh=true.
    let repo = minimal_repo();
    write_file(
        &repo.path().join("extract_only.toml"),
        r#"
schema = "brain-verify/manifest@2"
name = "extract-only"
copy_sources = ["bound.rs"]
[rust_extract]
entry = "bound.rs"
edition = "2024"
"#,
    );
    let cfg = brain_verify::ProveRsConfig {
        trusted_repo_roots: vec![repo.path().canonicalize().unwrap()],
        ..Default::default()
    };
    let ex_receipt = replay_manifest(
        &repo.path().join("extract_only.toml"),
        repo.path(),
        &ReplayOptions::default(),
        &cfg,
    )
    .unwrap();
    assert_eq!(ex_receipt.verdict, "extracted");
    let ex_report = check_receipt_freshness_on_disk(&ex_receipt, repo.path()).unwrap();
    assert!(!ex_report.fresh && !ex_report.verdict_proved);

    // 2. Missing pinned binaries must fail loudly (no PATH fallback).
    let err = replay_manifest(
        &repo.path().join("extract_only.toml"),
        repo.path(),
        &ReplayOptions {
            data_dir: Some(Path::new("/nonexistent/braind-lean4-pin").to_path_buf()),
            ..ReplayOptions::default()
        },
        &cfg,
    )
    .unwrap_err();
    assert!(matches!(err, VerifyError::Toolchain(_)));

    // 3. Explicit crate_name override + nested work_subdir + custom toolchain_file outside ancestors.
    let repo2 = tempfile::tempdir().unwrap();
    write_file(
        &repo2.path().join("pins/custom.tc"),
        "leanprover/lean4:v4.36.0\n",
    );
    write_file(
        &repo2.path().join("proof/bound.rs"),
        "pub fn within(actual: u32, limit: u32) -> bool {\n    actual <= limit\n}\n",
    );
    write_file(
        &repo2.path().join("proof/BoundProof.lean"),
        concat!(
            "import AltBound\n",
            "open Aeneas Aeneas.Std\n\n",
            "abbrev within_prop : Prop :=\n",
            "  ∀ (x y : U32), alt_bound.within x y = Result.ok true ↔ x.val ≤ y.val\n\n",
            "theorem within_spec : within_prop := by\n",
            "  intro x y\n",
            "  simp only [alt_bound.within, Result.ok.injEq, decide_eq_true_eq]\n",
            "  rfl\n",
        ),
    );
    write_file(
        &repo2.path().join("proof/Audit.lean"),
        concat!(
            "import ProofIndex\n",
            "import BoundProof\n\n",
            "run_cmd Lean.Elab.Command.liftTermElabM do\n",
            "  printProofIndex #[`within_spec]\n",
        ),
    );
    write_file(
        &repo2.path().join("proof/index.json"),
        &serde_json::to_string_pretty(&json!({
            "lean": "4.36.0",
            "claims": [{
                "theorem": "within_spec",
                "statement": "within_prop",
                "axioms": ["propext", "Classical.choice", "Quot.sound"],
                "directSelectedDependencies": []
            }]
        }))
        .unwrap(),
    );
    write_file(
        &repo2.path().join("verify.toml"),
        r#"
schema = "brain-verify/manifest@2"
name = "alt-crate"
toolchain_file = "pins/custom.tc"
work_subdir = "proof"
copy_sources = ["proof/bound.rs", "proof/BoundProof.lean", "proof/Audit.lean"]
proof_index_helper = true

[rust_extract]
entry = "bound.rs"
edition = "2024"
crate_name = "alt_bound"

[[lean_modules]]
name = "AltBound"

[[lean_modules]]
name = "BoundProof"

[audit]
module = "Audit"
expected_index = "proof/index.json"

[[obligations]]
id = "within"
obligation_kind = "rust_impl"
target_symbol = "alt_bound.within"
expected_prop_module = "BoundProof"
expected_prop_name = "within_prop"
submitted_theorem = "within_spec"

[[negatives]]
name = "flip_rust_le"
file = "proof/bound.rs"
find = "actual <= limit"
replace = "actual < limit"
"#,
    );
    let cfg2 = brain_verify::ProveRsConfig {
        trusted_repo_roots: vec![repo2.path().canonicalize().unwrap()],
        ..Default::default()
    };
    let receipt = replay_manifest(
        &repo2.path().join("verify.toml"),
        repo2.path(),
        &ReplayOptions::default(),
        &cfg2,
    )
    .unwrap();
    assert_eq!(receipt.verdict, "proved");
    assert!(check_receipt_freshness_on_disk(&receipt, repo2.path()).unwrap().fresh);

    // 4. Omitting an input and recomputing digests STILL fails freshness.
    let mut omitted = receipt.clone();
    omitted.source_shas.remove("proof/bound.rs");
    recompute_receipt_digests(&mut omitted);
    let r = check_receipt_freshness_on_disk(&omitted, repo2.path()).unwrap();
    assert!(!r.fresh && !r.all_inputs_match);
    assert!(r.missing_files.contains(&"proof/bound.rs".to_string()));

    // 5. Mutating a claim and recomputing digests STILL fails freshness against expected_index.
    let mut changed_claim = receipt.clone();
    changed_claim.claims[0].statement = "True".into();
    recompute_receipt_digests(&mut changed_claim);
    let r = check_receipt_freshness_on_disk(&changed_claim, repo2.path()).unwrap();
    assert!(!r.fresh && !r.obligation_matches);
}

#[test]
fn comparator_runs_in_scratch_snapshot_and_detects_solution_drift() {
    let repo = tempfile::tempdir().unwrap();
    write_file(
        &repo.path().join("lean-toolchain"),
        "leanprover/lean4:v4.36.0\n",
    );
    write_file(
        &repo.path().join("lakefile.toml"),
        concat!(
            "name = \"compdemo\"\n",
            "defaultTargets = [\"Challenge\", \"Solution\"]\n\n",
            "[[lean_lib]]\nname = \"Challenge\"\n\n",
            "[[lean_lib]]\nname = \"Solution\"\n",
        ),
    );
    write_file(
        &repo.path().join("lake-manifest.json"),
        r#"{"version":"1.1.0","packagesDir":".lake/packages","packages":[],"lakeDir":".lake"}"#,
    );
    write_file(
        &repo.path().join("Challenge.lean"),
        "theorem add_comm_demo (a b : Nat) : a + b = b + a := by sorry\n",
    );
    write_file(
        &repo.path().join("Solution.lean"),
        "theorem add_comm_demo (a b : Nat) : a + b = b + a := Nat.add_comm a b\n",
    );
    write_file(
        &repo.path().join("comparator.json"),
        &serde_json::to_string_pretty(&json!({
            "challenge_module": "Challenge",
            "solution_module": "Solution",
            "theorem_names": ["add_comm_demo"],
            "definition_names": [],
            "permitted_axioms": ["propext", "Quot.sound", "Classical.choice"]
        }))
        .unwrap(),
    );
    write_file(
        &repo.path().join("verify.toml"),
        r#"
schema = "brain-verify/manifest@2"
name = "comp-demo"
copy_sources = [
  "lakefile.toml",
  "lake-manifest.json",
  "Challenge.lean",
  "Solution.lean",
  "comparator.json",
]

[comparator]
config = "comparator.json"
paranoid = false
"#,
    );

    let comp_cfg = brain_verify::ProveRsConfig {
        trusted_repo_roots: vec![repo.path().canonicalize().unwrap()],
        ..Default::default()
    };
    let receipt = replay_manifest(
        &repo.path().join("verify.toml"),
        repo.path(),
        &ReplayOptions::default(),
        &comp_cfg,
    )
    .unwrap();
    assert_eq!(receipt.verdict, "proved");
    assert_eq!(receipt.comparator.as_ref().unwrap().exit_code, 0);
    assert!(check_receipt_freshness_on_disk(&receipt, repo.path()).unwrap().fresh);

    write_file(
        &repo.path().join("Solution.lean"),
        "theorem add_comm_demo (a b : Nat) : a + b = b + a := by exact Nat.add_comm a b\n",
    );
    let r = check_receipt_freshness_on_disk(&receipt, repo.path()).unwrap();
    assert!(!r.fresh);
    assert!(r.drifted_files.contains(&"Solution.lean".to_string()));
}

#[test]
fn forged_audit_stdout_rejected_and_combined_axiom_policies_stay_fresh() {
    // 1. A fake Audit.lean printing expected_index verbatim without proving the theorem MUST fail.
    let forge = tempfile::tempdir().unwrap();
    write_file(
        &forge.path().join("lean-toolchain"),
        "leanprover/lean4:v4.36.0\n",
    );
    let fake_index = serde_json::to_string_pretty(&json!({
        "lean": "4.36.0",
        "claims": [{
            "theorem": "ghost_theorem",
            "statement": "False",
            "axioms": [],
            "directSelectedDependencies": []
        }]
    }))
    .unwrap();
    write_file(&forge.path().join("index.json"), &fake_index);
    write_file(&forge.path().join("Empty.lean"), "def dummy : Nat := 0\n");
    write_file(
        &forge.path().join("Audit.lean"),
        &format!(
            "import Lean\n#eval IO.println {}\n",
            serde_json::to_string(&fake_index).unwrap()
        ),
    );
    write_file(
        &forge.path().join("verify.toml"),
        r#"
schema = "brain-verify/manifest@2"
name = "forge"
copy_sources = ["Empty.lean", "Audit.lean"]
[[lean_modules]]
name = "Empty"
[audit]
module = "Audit"
expected_index = "index.json"
[[obligations]]
id = "ghost"
obligation_kind = "lean_spec"
expected_prop_module = "Empty"
expected_prop_name = "dummy"
submitted_theorem = "ghost_theorem"
"#,
    );
    let forge_cfg = brain_verify::ProveRsConfig {
        trusted_repo_roots: vec![forge.path().canonicalize().unwrap()],
        ..Default::default()
    };
    let err = replay_manifest(
        &forge.path().join("verify.toml"),
        forge.path(),
        &ReplayOptions::default(),
        &forge_cfg,
    )
    .unwrap_err();
    assert!(
        matches!(err, VerifyError::CommandFailed { .. }),
        "expected engine audit driver failure for missing ghost_theorem, got {err:?}"
    );

    // 2. Combined audit (propext only) + comparator (all 3 standard axioms) stays fresh.
    let combo = tempfile::tempdir().unwrap();
    write_file(
        &combo.path().join("lean-toolchain"),
        "leanprover/lean4:v4.36.0\n",
    );
    write_file(
        &combo.path().join("PropOnly.lean"),
        "abbrev prop_eq_prop : Prop := ∀ (P Q : Prop), (P ↔ Q) → P = Q\ntheorem prop_eq : prop_eq_prop := fun _ _ h => propext h\n",
    );
    write_file(
        &combo.path().join("Audit.lean"),
        "import ProofIndex\nimport PropOnly\nrun_cmd Lean.Elab.Command.liftTermElabM do\n  printProofIndex #[`prop_eq]\n",
    );
    write_file(
        &combo.path().join("index.json"),
        &serde_json::to_string_pretty(&json!({
            "lean": "4.36.0",
            "claims": [{
                "theorem": "prop_eq",
                "statement": "prop_eq_prop",
                "axioms": ["propext"],
                "directSelectedDependencies": []
            }]
        }))
        .unwrap(),
    );
    write_file(
        &combo.path().join("comp/lakefile.toml"),
        concat!(
            "name = \"combo\"\n",
            "defaultTargets = [\"Challenge\", \"Solution\"]\n\n",
            "[[lean_lib]]\nname = \"Challenge\"\n\n",
            "[[lean_lib]]\nname = \"Solution\"\n",
        ),
    );
    write_file(
        &combo.path().join("comp/lake-manifest.json"),
        r#"{"version":"1.1.0","packagesDir":".lake/packages","packages":[],"lakeDir":".lake"}"#,
    );
    write_file(
        &combo.path().join("comp/Challenge.lean"),
        "theorem add_comm_demo (a b : Nat) : a + b = b + a := by sorry\n",
    );
    write_file(
        &combo.path().join("comp/Solution.lean"),
        "theorem add_comm_demo (a b : Nat) : a + b = b + a := Nat.add_comm a b\n",
    );
    write_file(
        &combo.path().join("comp/comparator.json"),
        &serde_json::to_string_pretty(&json!({
            "challenge_module": "Challenge",
            "solution_module": "Solution",
            "theorem_names": ["add_comm_demo"],
            "definition_names": [],
            "permitted_axioms": ["propext", "Quot.sound", "Classical.choice"]
        }))
        .unwrap(),
    );
    write_file(
        &combo.path().join("verify.toml"),
        r#"
schema = "brain-verify/manifest@2"
name = "combo-audit-comp"
copy_sources = [
  "PropOnly.lean",
  "Audit.lean",
  "comp/lakefile.toml",
  "comp/lake-manifest.json",
  "comp/Challenge.lean",
  "comp/Solution.lean",
  "comp/comparator.json",
]
proof_index_helper = true

[[lean_modules]]
name = "PropOnly"

[audit]
module = "Audit"
expected_index = "index.json"
allowed_axioms = ["propext"]

[[obligations]]
id = "prop-eq"
obligation_kind = "lean_spec"
expected_prop_module = "PropOnly"
expected_prop_name = "prop_eq_prop"
submitted_theorem = "prop_eq"

[comparator]
config = "comp/comparator.json"
paranoid = false
"#,
    );
    let combo_cfg = brain_verify::ProveRsConfig {
        trusted_repo_roots: vec![combo.path().canonicalize().unwrap()],
        ..Default::default()
    };
    let receipt = replay_manifest(
        &combo.path().join("verify.toml"),
        combo.path(),
        &ReplayOptions::default(),
        &combo_cfg,
    )
    .unwrap();
    assert_eq!(receipt.verdict, "proved");
    assert_eq!(
        receipt.axioms_union,
        vec!["Classical.choice", "Quot.sound", "propext"]
    );
    assert!(check_receipt_freshness_on_disk(&receipt, combo.path()).unwrap().fresh);

    // Tampering axioms_union (even with recomputed digests) MUST fail freshness.
    let mut bad_union = receipt.clone();
    bad_union.axioms_union = vec!["propext".into()];
    recompute_receipt_digests(&mut bad_union);
    let r = check_receipt_freshness_on_disk(&bad_union, combo.path()).unwrap();
    assert!(!r.fresh && !r.obligation_matches);
}

#[test]
fn replays_tracked_nonalpha_multi_theorem_example_with_helper_import_and_binds_helper() {
    // Copy clients/lean4/example (7 non-alphabetical theorems, Hierarchy.lean
    // imports ProofIndex directly) into a temp repo and test BOTH omitted and
    // explicit proof_index_helper = false bind proof_index_helper_sha256, and
    // verify a legacy obligation_digest (without replay_policy) fails freshness.
    let example_src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../clients/lean4/example");
    let repo = tempfile::tempdir().unwrap();
    for file in [
        "lean-toolchain",
        "ProofIndex.lean",
        "Hierarchy.lean",
        "index.json",
    ] {
        fs::copy(example_src.join(file), repo.path().join(file)).unwrap();
    }
    write_file(
        &repo.path().join("CompatAudit.lean"),
        concat!(
            "import Hierarchy\n",
            "abbrev c_prop : Prop := ∀ {α : Type} (x : α), x = x\n",
            "theorem c_thm : c_prop := fun _ => rfl\n",
        ),
    );
    write_file(
        &repo.path().join("Props.lean"),
        concat!(
            "import Hierarchy\n",
            "abbrev BusDemo_receiver_prop : Prop := ∀ (x : Nat), x ≤ 280 → x + 20 ≤ 300\n",
            "abbrev BusDemo_assembly_prop : Prop := ∀ (left right : Nat), left ≤ 280 → right ≤ 280 → left + 20 + (right + 20) ≤ 600\n",
            "abbrev BusDemo_panel_prop : Prop := ∀ (left right auxiliary : Nat), left ≤ 280 → right ≤ 280 → auxiliary ≤ 100 → left + 20 + (right + 20) + auxiliary ≤ 700\n",
            "abbrev BusDemo_project_prop : Prop := ∀ (left right auxiliary overhead total : Nat), left ≤ 280 → right ≤ 280 → auxiliary ≤ 100 → overhead ≤ 150 → left + 20 + (right + 20) + auxiliary + overhead = total → total ≤ 850\n",
            "abbrev ChangeDemo_reuse_prop : Prop := ∀ {Snapshot Key : Type} (inputs : Snapshot → Key) (property : Snapshot → Prop) (rule : Key → Prop), (∀ (s : Snapshot), property s ↔ rule (inputs s)) → ∀ (before after : Snapshot), inputs before = inputs after → property before → property after\n",
            "abbrev ChangeDemo_unchangedBudget_prop : Prop := ∀ (p q : ChangeDemo.Panel), p.current = q.current → ChangeDemo.budget p → ChangeDemo.budget q\n",
            "abbrev ChangeDemo_mountEdit_prop : Prop := ChangeDemo.budget { current := 700, clearance := 0 } ∧ ChangeDemo.clears { current := 700, clearance := 1 } ∧ ¬ChangeDemo.clears { current := 700, clearance := 0 }\n",
        ),
    );
    let ex_cfg = brain_verify::ProveRsConfig {
        trusted_repo_roots: vec![repo.path().canonicalize().unwrap()],
        ..Default::default()
    };
    for (name, extra_line) in [
        ("omitted_helper", ""),
        ("false_helper", "proof_index_helper = false\n"),
    ] {
        let manifest_path = repo.path().join(format!("{name}.toml"));
        write_file(
            &manifest_path,
            &format!(
                r#"
schema = "brain-verify/manifest@2"
name = "{name}"
copy_sources = ["ProofIndex.lean", "Hierarchy.lean", "CompatAudit.lean", "Props.lean"]
{extra_line}
[[lean_modules]]
name = "ProofIndex"

[[lean_modules]]
name = "Hierarchy"

[[lean_modules]]
name = "Props"

[audit]
module = "CompatAudit"
expected_index = "index.json"

[[obligations]]
id = "bus-receiver"
obligation_kind = "lean_spec"
expected_prop_module = "Props"
expected_prop_name = "BusDemo_receiver_prop"
submitted_theorem = "BusDemo.receiver"

[[obligations]]
id = "bus-assembly"
obligation_kind = "lean_spec"
expected_prop_module = "Props"
expected_prop_name = "BusDemo_assembly_prop"
submitted_theorem = "BusDemo.assembly"

[[obligations]]
id = "bus-panel"
obligation_kind = "lean_spec"
expected_prop_module = "Props"
expected_prop_name = "BusDemo_panel_prop"
submitted_theorem = "BusDemo.panel"

[[obligations]]
id = "bus-project"
obligation_kind = "lean_spec"
expected_prop_module = "Props"
expected_prop_name = "BusDemo_project_prop"
submitted_theorem = "BusDemo.project"

[[obligations]]
id = "change-reuse"
obligation_kind = "lean_spec"
expected_prop_module = "Props"
expected_prop_name = "ChangeDemo_reuse_prop"
submitted_theorem = "ChangeDemo.reuse"

[[obligations]]
id = "change-unchanged"
obligation_kind = "lean_spec"
expected_prop_module = "Props"
expected_prop_name = "ChangeDemo_unchangedBudget_prop"
submitted_theorem = "ChangeDemo.unchangedBudget"

[[obligations]]
id = "change-mount"
obligation_kind = "lean_spec"
expected_prop_module = "Props"
expected_prop_name = "ChangeDemo_mountEdit_prop"
submitted_theorem = "ChangeDemo.mountEdit"
"#
            ),
        );
        let receipt =
            replay_manifest(&manifest_path, repo.path(), &ReplayOptions::default(), &ex_cfg)
                .unwrap();
        assert_eq!(receipt.verdict, "proved");
        assert_eq!(receipt.claims.len(), 7);
        assert!(
            receipt.proof_index_helper_sha256.is_some(),
            "{name} must bind embedded PROOF_INDEX_LEAN even when proof_index_helper is omitted/false"
        );
        assert!(check_receipt_freshness_on_disk(&receipt, repo.path()).unwrap().fresh);

        // Legacy receipt (without replay_policy) MUST fail freshness even with matching receipt_sha256.
        let mut legacy = receipt.clone();
        use sha2::{Digest, Sha256};
        let hex = |bytes: &[u8]| {
            let mut h = Sha256::new();
            h.update(bytes);
            format!("{:x}", h.finalize())
        };
        let legacy_payload = json!({
            "manifest_sha256": legacy.manifest_sha256,
            "source_shas": legacy.source_shas,
            "claims": legacy.claims,
            "axioms_union": legacy.axioms_union,
            "proof_index_helper_sha256": legacy.proof_index_helper_sha256,
            "expected_index_sha256": legacy.expected_index_sha256,
            "comparator_config": legacy.comparator.as_ref().map(|c| (&c.config, c.paranoid)),
        });
        legacy.obligation_digest = hex(&serde_json::to_vec(&legacy_payload).unwrap());
        legacy.receipt_sha256.clear();
        legacy.receipt_sha256 = hex(&serde_json::to_vec(&legacy).unwrap());
        let rep = check_receipt_freshness_on_disk(&legacy, repo.path()).unwrap();
        assert!(!rep.fresh && !rep.obligation_matches);

        // Prior-policy receipt (engine-driver@3, predating the item-A
        // kernel-integrity acceptance rule) MUST fail freshness even with
        // unchanged inputs and an internally consistent receipt_sha256:
        // inputs the old policy accepted may be ones the new policy
        // rejects, so the policy change invalidates prior receipts.
        let mut prior = receipt.clone();
        let prior_payload = json!({
            "replay_policy": "engine-driver@3",
            "manifest_sha256": prior.manifest_sha256,
            "source_shas": prior.source_shas,
            "claims": prior.claims,
            "axioms_union": prior.axioms_union,
            "proof_index_helper_sha256": prior.proof_index_helper_sha256,
            "expected_index_sha256": prior.expected_index_sha256,
            "extraction_snapshot_sha256": prior.extraction_snapshot_sha256,
            "verified_obligations": prior.verified_obligations,
            "comparator_config": prior.comparator.as_ref().map(|c| (&c.config, c.paranoid)),
        });
        prior.obligation_digest = hex(&serde_json::to_vec(&prior_payload).unwrap());
        prior.receipt_sha256.clear();
        prior.receipt_sha256 = hex(&serde_json::to_vec(&prior).unwrap());
        let rep = check_receipt_freshness_on_disk(&prior, repo.path()).unwrap();
        assert!(!rep.fresh && !rep.obligation_matches);
    }
}
