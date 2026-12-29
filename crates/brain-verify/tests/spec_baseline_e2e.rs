use std::fs;
use std::path::Path;

use brain_verify::{
    check_manifest_baseline, freeze_manifest_baseline, replay_manifest, ProveRsConfig,
    ReplayOptions, VerifyError,
};

fn trusted_cfg(root: &Path) -> ProveRsConfig {
    ProveRsConfig {
        trusted_repo_roots: vec![root.canonicalize().unwrap()],
        ..Default::default()
    }
}

const SPEC_PRISTINE: &str = "abbrev ok (n : Nat) : Prop := n < 10\ntheorem t : ok 5 := by decide\n";
// The referenced predicate is weakened (10 -> 100) while the theorem name,
// statement, and proof bytes are untouched: a fresh replay certifies the
// changed proposition, which is exactly the threat the baseline guards.
const SPEC_WEAKENED: &str = "abbrev ok (n : Nat) : Prop := n < 100\ntheorem t : ok 5 := by decide\n";
const SPEC_SORRY: &str = "abbrev ok (n : Nat) : Prop := n < 10\ntheorem t : ok 5 := by sorry\n";
const MINI_MANIFEST: &str = r#"schema = "brain-verify/manifest@2"
name = "spec-e2e"
copy_sources = ["spec.lean"]

[[lean_modules]]
name = "spec"
emit_olean = false
"#;

fn fixture_repo() -> tempfile::TempDir {
    let repo = tempfile::tempdir().unwrap();
    fs::write(repo.path().join("lean-toolchain"), "leanprover/lean4:v4.36.0\n").unwrap();
    fs::write(repo.path().join("spec.lean"), SPEC_PRISTINE).unwrap();
    fs::write(repo.path().join("spec.toml"), MINI_MANIFEST).unwrap();
    repo
}

#[test]
fn predicate_weakening_is_flagged_by_baseline_but_certified_by_replay() {
    // Item E end to end on one fixture: freeze a baseline, weaken the
    // referenced predicate without touching the theorem, REVIEW the drift
    // the baseline names — then show replay of that same weakened tree
    // still succeeds (certifying the changed proposition), which is why
    // the baseline review step is load-bearing rather than advisory.
    let repo = fixture_repo();
    let cfg = trusted_cfg(repo.path());

    let baseline =
        freeze_manifest_baseline(&repo.path().join("spec.toml"), repo.path()).unwrap();
    assert_eq!(baseline.manifest, "spec.toml");
    let report = check_manifest_baseline(repo.path(), &baseline).unwrap();
    assert!(report.clean, "{report:?}");

    fs::write(repo.path().join("spec.lean"), SPEC_WEAKENED).unwrap();
    let report = check_manifest_baseline(repo.path(), &baseline).unwrap();
    assert!(!report.clean);
    let changed: Vec<(&str, &str)> = report
        .changed
        .iter()
        .map(|r| (r.module.as_str(), r.decl.as_str()))
        .collect();
    assert_eq!(changed, vec![("spec.lean", "abbrev ok")]);

    // The weakened tree still replays: `by decide` proves `ok 5` under the
    // weaker predicate too, so replay alone cannot see the threat.
    let receipt = replay_manifest(
        &repo.path().join("spec.toml"),
        repo.path(),
        &ReplayOptions::default(),
        &cfg,
    )
    .unwrap();
    assert_eq!(receipt.verdict, "typechecked");

    // Restore: baseline and replay agree the tree is pristine again.
    fs::write(repo.path().join("spec.lean"), SPEC_PRISTINE).unwrap();
    let report = check_manifest_baseline(repo.path(), &baseline).unwrap();
    assert!(report.clean, "{report:?}");
}

#[test]
fn proof_edit_to_sorry_is_flagged_and_rejected() {
    // Companion coverage: a proof edit (same statement, `sorry` body) is
    // flagged at declaration granularity and rejected at replay by
    // warnings-as-errors.
    let repo = fixture_repo();
    let cfg = trusted_cfg(repo.path());

    let baseline =
        freeze_manifest_baseline(&repo.path().join("spec.toml"), repo.path()).unwrap();

    fs::write(repo.path().join("spec.lean"), SPEC_SORRY).unwrap();
    let report = check_manifest_baseline(repo.path(), &baseline).unwrap();
    assert!(!report.clean);
    let changed: Vec<(&str, &str)> = report
        .changed
        .iter()
        .map(|r| (r.module.as_str(), r.decl.as_str()))
        .collect();
    assert_eq!(changed, vec![("spec.lean", "theorem t")]);

    let err = replay_manifest(
        &repo.path().join("spec.toml"),
        repo.path(),
        &ReplayOptions::default(),
        &cfg,
    )
    .unwrap_err();
    assert!(
        matches!(err, VerifyError::CommandFailed { .. }),
        "weakened replay must fail at Lean compile, got: {err}"
    );
}
