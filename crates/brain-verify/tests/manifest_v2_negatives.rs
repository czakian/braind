use std::fs;
use std::path::Path;

use brain_verify::{
    check_receipt_freshness_on_disk, compute_spec_sha256, derive_verified_precond_coverage,
    inspect_rust_ir, replay_manifest, CheckEvidence, CheckKindCounts, CompileConfig, CoverageState,
    DomainSpec, LlvmSymbolState, LoopFacts, Obs, PanicKind, PanicPolicy, PrecondCoverage,
    ProofGoalSpec, ProveRsConfig, ReplayOptions, RustIrOptions, RustIrReport, TargetGuarantees,
    VerifyError, VerifyManifest, DEFAULT_AENEAS_PIN,
};
use serde_json::json;

fn trusted_cfg(root: &Path) -> ProveRsConfig {
    ProveRsConfig {
        trusted_repo_roots: vec![root.canonicalize().unwrap()],
        ..Default::default()
    }
}

fn write_file(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, content).unwrap();
}

fn two_fn_repo() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    write_file(
        &dir.path().join("lean-toolchain"),
        "leanprover/lean4:v4.36.0\n",
    );
    write_file(
        &dir.path().join("pair.rs"),
        "pub fn fn_a(x: u32) -> bool { x <= 10 }\npub fn fn_b(x: u32) -> bool { x < 20 }\n",
    );
    write_file(
        &dir.path().join("PairProof.lean"),
        concat!(
            "import Pair\n",
            "open Aeneas Aeneas.Std\n\n",
            "abbrev a_prop : Prop := ∀ (x : U32), pair.fn_a x = Result.ok true ↔ x.val ≤ 10\n",
            "abbrev weak_a_prop : Prop := ∀ (x : U32), pair.fn_a x = Result.ok true → x.val ≤ 10\n",
            "abbrev b_prop : Prop := ∀ (x : U32), pair.fn_b x = Result.ok true ↔ x.val < 20\n",
            "abbrev true_prop : Prop := True\n",
            "theorem a_thm : a_prop := by intro x; simp [pair.fn_a]\n",
            "theorem weak_a_thm : weak_a_prop := by intro x h; exact (a_thm x).mp h\n",
            "theorem b_thm : b_prop := by intro x; simp [pair.fn_b]\n",
            "theorem true_thm : true_prop := trivial\n",
        ),
    );
    write_file(&dir.path().join("Audit.lean"), "import PairProof\n");
    write_file(
        &dir.path().join("index.json"),
        &serde_json::to_string_pretty(&json!({
            "lean": "4.36.0",
            "claims": [{
                "theorem": "a_thm",
                "statement": "a_prop",
                "axioms": ["propext", "Classical.choice", "Quot.sound"],
                "directSelectedDependencies": []
            }]
        }))
        .unwrap(),
    );
    dir
}

fn partition_repo() -> tempfile::TempDir {
    let repo = two_fn_repo();
    let root = repo.path();
    // Put the audited target in an independent group. Changing its body
    // must also rebuild the root even though the root's bytes are identical.
    let mut rust = String::new();
    for i in 0..28 {
        rust.push_str(&format!(
            "#[derive(Debug, Clone, Copy, PartialEq, Eq)] pub enum E{i} {{ A, B, C, D }}\n"
        ));
    }
    rust.push_str(
        "pub mod k { pub fn countdown(mut n: u32) -> u32 { while n > 0 { n -= 1; } n }\n",
    );
    for i in 0..180 {
        if i == 110 {
            rust.push_str(&fs::read_to_string(root.join("pair.rs")).unwrap());
        }
        rust.push_str(&format!("pub fn identity{i}(x: u32) -> u32 {{ x }}\n"));
    }
    rust.push_str("}\n");
    write_file(&root.join("pair.rs"), &rust);
    repo
}

#[test]
fn partitioned_extraction_preserves_whole_replay_and_detects_survivors() {
    use std::sync::atomic::Ordering::Relaxed;
    let repo = partition_repo();
    let root = repo.path();
    write_file(
        &root.join("PairProof.lean"),
        r#"import Pair
open Aeneas Aeneas.Std
abbrev a_prop : Prop := ∀ (x : U32), pair.k.fn_a x = Result.ok true ↔ x.val ≤ 10
theorem a_thm : a_prop := by intro x; simp [pair.k.fn_a]
"#,
    );
    let manifest = r#"
schema = "brain-verify/manifest@2"
name = "partition"
copy_sources = ["pair.rs", "PairProof.lean", "Audit.lean"]
proof_index_helper = true
[rust_extract]
entry = "pair.rs"
edition = "2021"
[[lean_modules]]
name = "Pair"
[[lean_modules]]
name = "PairProof"
[audit]
module = "Audit"
expected_index = "index.json"
[[obligations]]
id = "bound"
obligation_kind = "rust_impl"
target_symbol = "pair.k.fn_a"
expected_prop_module = "PairProof"
expected_prop_name = "a_prop"
submitted_theorem = "a_thm"
[[negatives]]
name = "wrong-bound"
file = "pair.rs"
find = "x <= 10"
replace = "x <= 9"
"#;
    let path = root.join("verify.toml");
    let unnamed = manifest.replace(
        "entry = \"pair.rs\"",
        "entry = \"pair.rs\"\nlean_root_imports = []",
    );
    assert!(matches!(
        VerifyManifest::parse_and_validate(&unnamed, root),
        Err(VerifyError::InvalidManifest(msg)) if msg.contains("requires named lean_partitions")
    ));
    write_file(&path, manifest);
    let config = trusted_cfg(root);
    let coord = tempfile::tempdir().unwrap();
    let local = brain_verify::LocalReplay {
        config: &config,
        config_path: &path,
        coord: coord.path(),
        jobs: None,
        memoize: false,
        refresh: false,
    };
    let run = |partition_generated| {
        let opts = ReplayOptions {
            partition_generated,
            ..Default::default()
        };
        local.run(&path, root, &opts, false)
    };
    let (receipt, split) = run(true).unwrap();
    assert_eq!(receipt.negatives_passed, 1);
    let common = &split.modules["__BVGenerated0"];
    assert_eq!(common.negative_reuses.load(Relaxed), 1);
    assert_eq!(common.negative_runs.load(Relaxed), 0);
    assert_eq!(
        split.modules["__BVGenerated1"].negative_runs.load(Relaxed),
        1
    );
    assert_eq!(split.modules["Pair"].negative_runs.load(Relaxed), 1);
    let (reference, whole) = run(false).unwrap();
    assert!(whole.modules["Pair"].generated_imports.is_none());
    assert_eq!(receipt, reference);

    write_file(
        &path,
        &manifest
            .replace("x <= 10", "x < 20")
            .replace("x <= 9", "x < 19"),
    );
    assert!(matches!(
        run(true),
        Err(VerifyError::NegativeSurvived { .. })
    ));
}

#[test]
fn named_imports_reuse_only_isolated_unchanged_proof_prerequisites() {
    use std::sync::atomic::Ordering::Relaxed;
    let repo = partition_repo();
    let root = repo.path();
    let rust = fs::read_to_string(root.join("pair.rs")).unwrap();
    write_file(
        &root.join("pair.rs"),
        &rust.replace(
            "pub fn fn_b",
            "pub fn compose(x: u32) -> bool { fn_a(x) }\npub fn fn_b",
        ),
    );
    write_file(
        &root.join("Support.lean"),
        r#"import PairTypes
run_cmd do
  for other in ["pair.rs", "Pair.lean", "Pair.olean", "PairProof.lean", "Logic.olean", "Sibling.olean"] do
    if ← System.FilePath.pathExists other then throwError "unrelated file visible"
theorem supported : True := trivial
"#,
    );
    write_file(
        &root.join("Sibling.lean"),
        r#"import PairTypes
run_cmd do
  if ← System.FilePath.pathExists "Support.olean" then throwError "sibling visible"
theorem sibling : True := trivial
"#,
    );
    write_file(
        &root.join("Helper.lean"),
        "import Support\nimport Sibling\ntheorem also_supported : True ∧ True := ⟨supported, sibling⟩\n",
    );
    write_file(
        &root.join("Definition.lean"),
        r#"import Helper
import Bridge
open Aeneas Aeneas.Std
abbrev a_prop : Prop := ∀ (x : U32), pair.k.fn_a x = Result.ok true ↔ x.val ≤ 10
"#,
    );
    write_file(
        &root.join("PairProof.lean"),
        r#"import Definition
import Pair
theorem a_thm : a_prop := by intro x; simp [pair.k.fn_a]
open Lean in
run_cmd Elab.Command.liftTermElabM do
  for ax in ← collectAxioms `a_thm do
    unless #[`propext, `Classical.choice, `Quot.sound].contains ax do
      logError m!"unapproved axiom {ax} in a_thm"
"#,
    );
    let manifest = r#"
schema = "brain-verify/manifest@2"
name = "named"
copy_sources = ["pair.rs", "Support.lean", "Sibling.lean", "Helper.lean", "Definition.lean", "PairProof.lean", "Audit.lean"]
proof_index_helper = true
[rust_extract]
entry = "pair.rs"
edition = "2021"
lean_partitions = [
    {module="PairTypes"},
    {module="Logic", through="k.fn_a"},
    {module="Bridge", through="k.compose", imports=["Logic"]},
]
[[lean_modules]]
name = "Pair"
[[lean_modules]]
name = "Support"
[[lean_modules]]
name = "Sibling"
[[lean_modules]]
name = "Helper"
[[lean_modules]]
name = "Definition"
[[lean_modules]]
name = "PairProof"
[audit]
module = "Audit"
expected_index = "index.json"
[[obligations]]
id = "bound"
obligation_kind = "rust_impl"
target_symbol = "pair.k.fn_a"
expected_prop_module = "Definition"
expected_prop_name = "a_prop"
submitted_theorem = "a_thm"
[[negatives]]
name = "wrong-bound"
file = "pair.rs"
find = "x <= 10"
replace = "x <= 9"
expect_substring = "unapproved axiom sorryAx in a_thm"
"#;
    let path = root.join("verify.toml");
    let coord = tempfile::tempdir().unwrap();
    let cfg = trusted_cfg(root);
    let local = brain_verify::LocalReplay {
        config: &cfg,
        config_path: &path,
        coord: coord.path(),
        jobs: None,
        memoize: false,
        refresh: false,
    };
    write_file(
        &coord.path().join("coord.toml"),
        "max_concurrent_replays = 2\n",
    );
    let run = |reuse_proofs: bool| {
        let runner = brain_verify::LocalReplay {
            jobs: std::num::NonZeroUsize::new(if reuse_proofs { 2 } else { 1 }),
            ..local
        };
        runner.run(
            &path,
            root,
            &ReplayOptions {
                reuse_proofs,
                ..Default::default()
            },
            false,
        )
    };
    for invalid in [
        r#""PairTypes""#,
        r#""Logic","Logic""#,
        r#""Bridge""#,
        r#""Pair""#,
        r#""Missing""#,
    ] {
        let bad = manifest.replace(r#"imports=["Logic"]"#, &format!("imports=[{invalid}]"));
        assert!(matches!(
            VerifyManifest::parse_and_validate(&bad, root),
            Err(VerifyError::InvalidManifest(msg)) if msg.contains("lean_partitions import")
        ));
        let bad_root = manifest.replace(
            "lean_partitions = [",
            &format!("lean_root_imports = [{invalid}]\nlean_partitions = ["),
        );
        // Bridge is a valid earlier group for the root, unlike a self edge.
        assert_eq!(
            VerifyManifest::parse_and_validate(&bad_root, root).is_ok(),
            invalid == r#""Bridge""#
        );
    }
    write_file(&path, manifest);
    let (receipt, profile) = run(true).unwrap();
    assert_eq!(receipt.negatives_passed, 1);
    let bridge = &profile.modules["Bridge"];
    assert_eq!(profile.modules["Pair"].negative_runs.load(Relaxed), 1);
    assert_eq!(
        bridge.generated_imports.as_ref().unwrap(),
        &["PairTypes", "Logic"]
    );
    assert_eq!(bridge.negative_runs.load(Relaxed), 1);
    assert_eq!(bridge.negative_reuses.load(Relaxed), 0);
    for name in ["Support", "Sibling", "Helper"] {
        assert_eq!(profile.modules[name].negative_reuses.load(Relaxed), 1);
        assert_eq!(profile.modules[name].negative_runs.load(Relaxed), 0);
    }
    for name in ["Definition", "PairProof"] {
        assert_eq!(profile.modules[name].negative_runs.load(Relaxed), 1);
        assert_eq!(profile.modules[name].negative_reuses.load(Relaxed), 0);
    }
    let (other, rebuilt) = run(false).unwrap();
    assert_eq!(receipt, other);
    assert_eq!(rebuilt.modules["Helper"].negative_runs.load(Relaxed), 1);
    write_file(
        &path,
        &manifest
            .replace("x <= 10", "x < 20")
            .replace("x <= 9", "x < 19"),
    );
    assert!(matches!(
        run(true),
        Err(VerifyError::NegativeSurvived { .. })
    ));
}

#[test]
fn narrow_root_reuses_only_checked_artifacts_and_rejects_broken_extraction() {
    use std::sync::atomic::Ordering::Relaxed;
    let repo = partition_repo();
    let root = repo.path();
    // PairProof depends on Logic. Only fn_b and independent identities
    // remain in Pair. The unpartitioned reference uses Pair via Logic.
    write_file(
        &root.join("PairProof.lean"),
        r#"import Logic
open Aeneas Aeneas.Std
abbrev a_prop : Prop := ∀ (x : U32), pair.k.fn_a x = Result.ok true ↔ x.val ≤ 10
theorem a_thm : a_prop := by intro x; simp [pair.k.fn_a]
open Lean in
run_cmd Elab.Command.liftTermElabM do
  for ax in ← collectAxioms `a_thm do
    unless #[`propext, `Classical.choice, `Quot.sound].contains ax do
      logError m!"unapproved axiom {ax} in a_thm"
"#,
    );
    let narrow = r#"
schema = "brain-verify/manifest@2"
name = "narrow"
copy_sources = ["pair.rs", "PairProof.lean", "Audit.lean"]
proof_index_helper = true
[rust_extract]
entry = "pair.rs"
lean_partitions = [{module="PairTypes"}, {module="Logic", through="k.fn_a"}]
lean_root_imports = []
[[lean_modules]]
name = "Pair"
[[lean_modules]]
name = "PairProof"
[audit]
module = "Audit"
expected_index = "index.json"
[[obligations]]
id = "bound"
obligation_kind = "rust_impl"
target_symbol = "pair.k.fn_a"
expected_prop_module = "PairProof"
expected_prop_name = "a_prop"
submitted_theorem = "a_thm"
[[negatives]]
name = "wrong-bound"
file = "pair.rs"
find = "x <= 10"
replace = "x <= 9"
expect_substring = "unapproved axiom sorryAx in a_thm"
"#;
    let path = root.join("verify.toml");
    let coord = tempfile::tempdir().unwrap();
    let cfg = trusted_cfg(root);
    let local = brain_verify::LocalReplay {
        config: &cfg,
        config_path: &path,
        coord: coord.path(),
        jobs: None,
        memoize: false,
        refresh: false,
    };
    let run = |partition_generated| {
        local.run(
            &path,
            root,
            &ReplayOptions {
                partition_generated,
                reuse_proofs: partition_generated,
                ..Default::default()
            },
            false,
        )
    };
    write_file(&path, narrow);
    let (receipt, profile) = run(true).unwrap();
    let tail = &profile.modules["Pair"];
    assert_eq!(tail.generated_imports.as_ref().unwrap(), &["PairTypes"]);
    assert_eq!(tail.negative_runs.load(Relaxed), 0);
    assert_eq!(tail.negative_reuses.load(Relaxed), 1);
    assert_eq!(profile.modules["Logic"].negative_runs.load(Relaxed), 1);
    assert_eq!(
        profile.modules["PairProof"]
            .negative_rejections
            .load(Relaxed),
        1
    );
    let (whole, _) = run(false).unwrap();
    assert_eq!(receipt, whole);

    // The same wrong bound also introduces an undeclared root dependency.
    // A proof-only shortcut would erroneously count this as a rejection.
    let rust = fs::read_to_string(root.join("pair.rs")).unwrap();
    let start = rust.find("x <= 10").unwrap();
    let fragment = &rust[start..rust.find("x < 20").unwrap() + "x < 20".len()];
    let replacement = fragment
        .replace("x <= 10", "x <= 9")
        .replace("x < 20", "fn_a(x)");
    let invalid = narrow
        .replace(r#"find = "x <= 10""#, &format!("find = {fragment:?}"))
        .replace(
            r#"replace = "x <= 9""#,
            &format!("replace = {replacement:?}"),
        );
    write_file(&path, &invalid);
    assert!(matches!(
        run(true),
        Err(VerifyError::NegativeMismatch { detail, .. })
            if detail.contains("generated module failed before proof checking")
                && detail.contains("generated Pair")
    ));
}

// The selected theorem has no selected dependencies, lives outside the
// proposition's module and imports a helper. Only the actual import graph
// identifies both prerequisites and the independent sibling to defer.
#[test]
fn exact_control_uses_theorem_imports_and_still_rejects_survivors() {
    use std::sync::atomic::Ordering::Relaxed;
    let repo = two_fn_repo();
    let root = repo.path();
    write_file(
        &root.join("PairProof.lean"),
        r#"import Pair
open Aeneas Aeneas.Std
abbrev a_prop : Prop := ∀ (x : U32), pair.fn_a x = Result.ok true ↔ x.val ≤ 10
"#,
    );
    write_file(
        &root.join("Sibling.lean"),
        "import Pair\ntheorem unrelated : True := trivial\n",
    );
    write_file(&root.join("Helper.lean"), "import PairProof\n");
    write_file(
        &root.join("Owner.lean"),
        r#"import Helper
theorem a_thm : a_prop := by intro x; simp [pair.fn_a]
open Lean in
run_cmd Elab.Command.liftTermElabM do
  for ax in ← collectAxioms `a_thm do
    unless #[`propext, `Classical.choice, `Quot.sound].contains ax do
      logError m!"unapproved axiom {ax} in a_thm"
"#,
    );
    write_file(&root.join("Audit.lean"), "import Owner\nimport Sibling\n");
    let manifest = r#"
schema = "brain-verify/manifest@2"
name = "scheduling"
copy_sources = ["pair.rs", "PairProof.lean", "Sibling.lean", "Helper.lean", "Owner.lean", "Audit.lean"]
proof_index_helper = true
[rust_extract]
entry = "pair.rs"
edition = "2021"
[[lean_modules]]
name = "Pair"
[[lean_modules]]
name = "PairProof"
[[lean_modules]]
name = "Sibling"
[[lean_modules]]
name = "Helper"
[[lean_modules]]
name = "Owner"
[audit]
module = "Audit"
expected_index = "index.json"
[[obligations]]
id = "named"
obligation_kind = "rust_impl"
target_symbol = "pair.fn_a"
expected_prop_module = "PairProof"
expected_prop_name = "a_prop"
submitted_theorem = "a_thm"
[[negatives]]
name = "wrong-bound"
file = "pair.rs"
find = "x <= 10"
replace = "x <= 9"
expect_substring = "unapproved axiom sorryAx in a_thm"
"#;
    let path = root.join("verify.toml");
    let coord = tempfile::tempdir().unwrap();
    let config = trusted_cfg(root);
    let local = brain_verify::LocalReplay {
        config: &config,
        config_path: &path,
        coord: coord.path(),
        jobs: None,
        memoize: true,
        refresh: false,
    };
    let run = || local.run(&path, root, &ReplayOptions::default(), false);
    write_file(&path, manifest);
    let (receipt, profile) = run().unwrap();
    assert_eq!(receipt.negatives_passed, 1);
    assert_eq!(profile.deferred_module_builds, 1);
    assert!(profile.modules["Sibling"].positive_ms > 0);
    assert_eq!(profile.modules["Sibling"].negative_runs.load(Relaxed), 0);
    for module in ["Pair", "PairProof", "Helper", "Owner"] {
        assert_eq!(profile.modules[module].negative_runs.load(Relaxed), 1);
    }
    let (again, warm) = run().unwrap();
    assert_eq!(again.receipt_sha256, receipt.receipt_sha256);
    assert_eq!(warm.diagnostic_hits, 1);
    assert_eq!(warm.deferred_module_builds, 0);

    // A mutation in the other function survives both the scheduled prefix
    // and the full engine audit. Neither the plan nor prior evidence suffices.
    write_file(
        &path,
        &manifest
            .replace("x <= 10", "x < 20")
            .replace("x <= 9", "x < 19"),
    );
    assert!(matches!(run(), Err(VerifyError::NegativeSurvived { .. })));
}

#[test]
fn manifest_v2_rejects_all_six_binding_and_freshness_attacks() {
    let repo = two_fn_repo();
    let cfg = trusted_cfg(repo.path());

    let write_idx = |name: &str, thm: &str| {
        write_file(
            &repo.path().join(name),
            &serde_json::to_string_pretty(&json!({
                "lean": "4.36.0",
                "claims": [{
                    "theorem": thm,
                    "statement": "placeholder",
                    "axioms": ["propext", "Classical.choice", "Quot.sound"],
                    "directSelectedDependencies": []
                }]
            }))
            .unwrap(),
        );
    };

    // 1. Valid `True` theorem submitted against real expected prop `a_prop`.
    write_idx("idx_true.json", "true_thm");
    let m1 = r#"
schema = "brain-verify/manifest@2"
name = "neg1"
copy_sources = ["pair.rs", "PairProof.lean", "Audit.lean"]
proof_index_helper = true
[rust_extract]
entry = "pair.rs"
edition = "2021"
[[lean_modules]]
name = "Pair"
[[lean_modules]]
name = "PairProof"
[audit]
module = "Audit"
expected_index = "idx_true.json"
[[obligations]]
id = "ob1"
obligation_kind = "rust_impl"
target_symbol = "pair.fn_a"
expected_prop_module = "PairProof"
expected_prop_name = "a_prop"
submitted_theorem = "true_thm"
"#;
    write_file(&repo.path().join("m1.toml"), m1);
    let e1 = replay_manifest(&repo.path().join("m1.toml"), repo.path(), &ReplayOptions::default(), &cfg)
        .unwrap_err()
        .to_string();
    assert!(e1.contains("type mismatch") || e1.contains("Type mismatch"), "e1={e1}");

    // 2. Valid theorem over extracted B claimed for target_symbol = A.
    write_idx("idx_b.json", "b_thm");
    let m2 = r#"
schema = "brain-verify/manifest@2"
name = "neg2"
copy_sources = ["pair.rs", "PairProof.lean", "Audit.lean"]
proof_index_helper = true
[rust_extract]
entry = "pair.rs"
edition = "2021"
[[lean_modules]]
name = "Pair"
[[lean_modules]]
name = "PairProof"
[audit]
module = "Audit"
expected_index = "idx_b.json"
[[obligations]]
id = "ob2"
obligation_kind = "rust_impl"
target_symbol = "pair.fn_a"
expected_prop_module = "PairProof"
expected_prop_name = "b_prop"
submitted_theorem = "b_thm"
"#;
    write_file(&repo.path().join("m2.toml"), m2);
    let e2 = replay_manifest(&repo.path().join("m2.toml"), repo.path(), &ReplayOptions::default(), &cfg)
        .unwrap_err()
        .to_string();
    assert!(e2.contains("does not reference target_symbol"), "e2={e2}");

    // 3. Valid weaker theorem (`weak_a_thm`) rejected against `a_prop`.
    write_idx("idx_weak.json", "weak_a_thm");
    let m3 = r#"
schema = "brain-verify/manifest@2"
name = "neg3"
copy_sources = ["pair.rs", "PairProof.lean", "Audit.lean"]
proof_index_helper = true
[rust_extract]
entry = "pair.rs"
edition = "2021"
[[lean_modules]]
name = "Pair"
[[lean_modules]]
name = "PairProof"
[audit]
module = "Audit"
expected_index = "idx_weak.json"
[[obligations]]
id = "ob3"
obligation_kind = "rust_impl"
target_symbol = "pair.fn_a"
expected_prop_module = "PairProof"
expected_prop_name = "a_prop"
submitted_theorem = "weak_a_thm"
"#;
    write_file(&repo.path().join("m3.toml"), m3);
    let e3 = replay_manifest(&repo.path().join("m3.toml"), repo.path(), &ReplayOptions::default(), &cfg)
        .unwrap_err()
        .to_string();
    assert!(e3.contains("type mismatch") || e3.contains("Type mismatch"), "e3={e3}");

    // 4. Changing ONLY target_symbol from `pair.fn_a` to `pair.fn_b` while leaving prop+thm over A untouched!
    let m4 = r#"
schema = "brain-verify/manifest@2"
name = "neg4"
copy_sources = ["pair.rs", "PairProof.lean", "Audit.lean"]
proof_index_helper = true
[rust_extract]
entry = "pair.rs"
edition = "2021"
[[lean_modules]]
name = "Pair"
[[lean_modules]]
name = "PairProof"
[audit]
module = "Audit"
expected_index = "index.json"
[[obligations]]
id = "ob4"
obligation_kind = "rust_impl"
target_symbol = "pair.fn_b"
expected_prop_module = "PairProof"
expected_prop_name = "a_prop"
submitted_theorem = "a_thm"
"#;
    write_file(&repo.path().join("m4.toml"), m4);
    let e4 = replay_manifest(&repo.path().join("m4.toml"), repo.path(), &ReplayOptions::default(), &cfg)
        .unwrap_err()
        .to_string();
    assert!(e4.contains("does not reference target_symbol"), "e4={e4}");

    // 5. Lean-only manifest declaring `rust_impl` without `[rust_extract]` refused by validator.
    let m5 = r#"
schema = "brain-verify/manifest@2"
name = "neg5"
copy_sources = ["PairProof.lean", "Audit.lean"]
[[lean_modules]]
name = "PairProof"
[audit]
module = "Audit"
expected_index = "index.json"
[[obligations]]
id = "ob5"
obligation_kind = "rust_impl"
target_symbol = "pair.fn_a"
expected_prop_module = "PairProof"
expected_prop_name = "a_prop"
submitted_theorem = "a_thm"
"#;
    let e5 = VerifyManifest::parse_and_validate(m5, repo.path())
        .unwrap_err()
        .to_string();
    assert!(e5.contains("requires [rust_extract]"), "e5={e5}");

    // 6. Valid manifest replay with bound spec_path + spec_sha256, then edit spec JSON -> freshness detects drift!
    let spec_obj = ProofGoalSpec {
        intent: "Return true iff x <= 10".into(),
        domain: DomainSpec::Unrestricted,
        ensures: vec!["result == (x <= 10)".into()],
        panic_policy: PanicPolicy::NoPanic,
        intended_payoffs: vec![],
        guarantees: TargetGuarantees {
            totality_no_panic: true,
            ..Default::default()
        },
        model_wrapper: None,
    };
    let spec_a = compute_spec_sha256(&spec_obj);
    write_file(
        &repo.path().join("specs/fn_a.json"),
        &serde_json::to_string_pretty(&spec_obj).unwrap(),
    );
    let m6 = format!(
        r#"
schema = "brain-verify/manifest@2"
name = "pos6"
copy_sources = ["pair.rs", "PairProof.lean", "Audit.lean"]
proof_index_helper = true
[rust_extract]
entry = "pair.rs"
edition = "2021"
[[lean_modules]]
name = "Pair"
[[lean_modules]]
name = "PairProof"
[audit]
module = "Audit"
expected_index = "index.json"
[[obligations]]
id = "ob6"
obligation_kind = "rust_impl"
target_symbol = "pair.fn_a"
spec_path = "specs/fn_a.json"
spec_sha256 = "{spec_a}"
expected_prop_module = "PairProof"
expected_prop_name = "a_prop"
submitted_theorem = "a_thm"
"#
    );
    write_file(&repo.path().join("m6.toml"), &m6);
    let source = repo.path().join("PairProof.lean");
    let padded = fs::read_to_string(&source).unwrap() + &"-- module review\n".repeat(1_000);
    write_file(&source, &padded);
    let coord = tempfile::tempdir().unwrap();
    let config_path = coord.path().join("prove-rs.toml");
    let local = brain_verify::LocalReplay {
        config: &cfg,
        config_path: &config_path,
        coord: coord.path(),
        jobs: None,
        memoize: true,
        refresh: false,
    };
    let run = |check| {
        local.run(
            Path::new("m6.toml"),
            repo.path(),
            &ReplayOptions::default(),
            check,
        )
    };
    let (receipt, profile) = run(false).unwrap();
    assert!(!profile.reused_receipt);
    assert_eq!(profile.modules["Pair"].source_lines, None);
    let proof = &profile.modules["PairProof"];
    assert_eq!(proof.source_lines, Some(padded.lines().count()));
    assert!(proof.review_split);
    assert!(profile.refactor_hint.unwrap().contains("PairProof.lean"));
    assert_eq!(receipt.verdict, "proved");
    let fresh = check_receipt_freshness_on_disk(&receipt, repo.path()).unwrap();
    assert!(fresh.fresh);
    let output = fresh
        .with_impact(&receipt, repo.path(), Some("pair::fn_a"))
        .unwrap();
    assert_eq!(output["impact"]["direct"], json!(["a_thm"]));
    assert_eq!(output["impact"]["safe_to_skip_other_checks"], false);
    assert!(fresh
        .with_impact(&receipt, repo.path(), Some("fn_b"))
        .is_err());
    #[cfg(unix)]
    {
        assert_eq!(profile.cache, "replay");
        let (again, hit) = run(true).unwrap();
        assert!(hit.reused_receipt, "cache status: {}", hit.cache);
        assert!(!hit.phase_ms.contains_key("slot_wait"));
        assert!(hit.modules.is_empty());
        assert!(hit.refactor_hint.unwrap().contains(&format!(
            "PairProof.lean ({} lines, previous compile {} ms)",
            padded.lines().count(),
            proof.positive_ms
        )));
        assert_eq!(receipt, again);
        let proof = repo.path().join("PairProof.lean");
        let original = fs::read(&proof).unwrap();
        write_file(&proof, "import Pair\ntheorem a_thm : False := by trivial\n");
        assert!(
            run(true).is_err(),
            "changed Lean source must force a real proof"
        );
        fs::write(&proof, original).unwrap();
        let partial = ReplayOptions {
            run_negatives: false,
            ..ReplayOptions::default()
        };
        assert!(local
            .run(Path::new("m6.toml"), repo.path(), &partial, true)
            .is_err());
    }

    // Partial biconditional theorem MUST NOT yield AllSitesVerified for synthetic overflow.
    let ir_a = RustIrReport {
        schema: "brain-verify/rust-ir@1".into(),
        repo_root: repo.path().display().to_string(),
        package: "pair".into(),
        symbol: "fn_a".into(),
        compile_config: CompileConfig {
            profile: "dev".into(),
            target_triple: None,
            features: vec![],
            overflow_checks: true,
            opt_level_mir: "0".into(),
            opt_level_llvm: "2".into(),
            codegen_units: 1,
            rustc_version: None,
            charon_version: None,
            aeneas_version: None,
            aeneas_pin: DEFAULT_AENEAS_PIN.into(),
            monomorphized_instance: None,
            effective_features: vec![],
            effective_features_known: false,
        },
        coverage: CoverageState::SupportedConfirmed,
        coverage_reasons: vec![],
        reachable_opaques: vec![],
        has_unsafe_sig: false,
        has_unsafe_body: false,
        has_dyn_dispatch: false,
        has_interior_mut: false,
        loop_obs: Obs::Complete(LoopFacts {
            has_loops: false,
            is_recursive: false,
            in_mutual_rec_scc: false,
        }),
        fan_in_obs: Obs::Complete(0),
        checks: CheckEvidence {
            known_mir_and_attributed: CheckKindCounts {
                overflow: 1,
                ..Default::default()
            },
            surviving_opt_checks: CheckKindCounts::default(),
            unattributed_caller_panics: 0,
            mir_complete: true,
            opt_elision_complete: true,
            llvm_symbol_state: LlvmSymbolState::Emitted,
            incomplete_reasons: vec![],
        },
        has_safety_doc: false,
        safety_doc_excerpt: None,
        has_panics_doc: false,
        panics_doc_excerpt: None,
        has_io_or_async: false,
        clippy_hazards: vec![],
        pretty_llbc: String::new(),
        pretty_llbc_truncated: false,
        raw_llbc_bytes: 0,
        kani_harnesses: vec![],
        target_source_excerpt: None,
        crate_name: Some("pair".into()),
        resolved_symbol: Some("pair::fn_a".into()),
        target_source_file: Some("pair.rs".into()),
        target_source_sha256: receipt.source_shas.get("pair.rs").cloned(),
        target_impl_digest: None,
    };
    let cov_partial =
        derive_verified_precond_coverage(&spec_obj, &ir_a, Some(&receipt), Some(repo.path()));
    assert!(cov_partial.is_empty(), "partial iff theorem must NOT grant AllSitesVerified: {cov_partial:?}");
    let cov_none = derive_verified_precond_coverage(&spec_obj, &ir_a, None, Some(repo.path()));
    assert!(cov_none.is_empty());

    // Claiming proves_totality=true on partial iff theorem `a_thm` MUST be rejected by Lean kernel.
    let m6_fake_tot = format!(
        r#"
schema = "brain-verify/manifest@2"
name = "neg6-fake-tot"
copy_sources = ["pair.rs", "PairProof.lean", "Audit.lean"]
proof_index_helper = true
[rust_extract]
entry = "pair.rs"
edition = "2021"
[[lean_modules]]
name = "Pair"
[[lean_modules]]
name = "PairProof"
[audit]
module = "Audit"
expected_index = "index.json"
[[obligations]]
id = "ob6"
obligation_kind = "rust_impl"
target_symbol = "pair.fn_a"
spec_path = "specs/fn_a.json"
spec_sha256 = "{spec_a}"
proves_totality = true
expected_prop_module = "PairProof"
expected_prop_name = "a_prop"
submitted_theorem = "a_thm"
"#
    );
    write_file(&repo.path().join("m6_fake_tot.toml"), &m6_fake_tot);
    assert!(replay_manifest(
        &repo.path().join("m6_fake_tot.toml"),
        repo.path(),
        &ReplayOptions::default(),
        &cfg
    )
    .is_err());

    // Edit bound spec file -> freshness fails closed!
    let mut edited_spec = spec_obj.clone();
    edited_spec.intent = "Return true iff x < 99".into();
    write_file(
        &repo.path().join("specs/fn_a.json"),
        &serde_json::to_string_pretty(&edited_spec).unwrap(),
    );
    let drifted = check_receipt_freshness_on_disk(&receipt, repo.path()).unwrap();
    assert!(!drifted.fresh && !drifted.all_inputs_match);
    let cov_stale =
        derive_verified_precond_coverage(&edited_spec, &ir_a, Some(&receipt), Some(repo.path()));
    assert!(cov_stale.is_empty());
}

#[test]
fn replay_enforces_trusted_root_audit_requirement_and_index_bijection() {
    let repo = two_fn_repo();
    let empty_cfg = ProveRsConfig::default();
    let cfg = trusted_cfg(repo.path());

    // 1. replay_manifest refuses untrusted root pre-exec.
    let err = replay_manifest(
        &repo.path().join("missing.toml"),
        repo.path(),
        &ReplayOptions::default(),
        &empty_cfg,
    )
    .unwrap_err();
    assert!(matches!(err, VerifyError::UntrustedRepoRoot(_)), "{err:?}");

    // 2. [[obligations]] without [audit] refused by validator (even with comparator).
    let no_audit = r#"
schema = "brain-verify/manifest@2"
name = "no-audit"
copy_sources = ["pair.rs", "PairProof.lean"]
[rust_extract]
entry = "pair.rs"
edition = "2021"
[[lean_modules]]
name = "Pair"
[[lean_modules]]
name = "PairProof"
[[obligations]]
id = "ob1"
obligation_kind = "rust_impl"
target_symbol = "pair.fn_a"
expected_prop_module = "PairProof"
expected_prop_name = "a_prop"
submitted_theorem = "ghost_thm"
"#;
    let e_na = VerifyManifest::parse_and_validate(no_audit, repo.path())
        .unwrap_err()
        .to_string();
    assert!(e_na.contains("requires an [audit] section"), "e_na={e_na}");

    // 3. Oversized source input (> MAX_SOURCE_INPUT_BYTES) refused before reading into memory.
    let big = vec![b'a'; brain_verify::MAX_SOURCE_INPUT_BYTES + 1];
    fs::write(repo.path().join("big.rs"), big).unwrap();
    let m_big = r#"
schema = "brain-verify/manifest@2"
name = "big"
copy_sources = ["big.rs"]
[rust_extract]
entry = "big.rs"
edition = "2021"
"#;
    write_file(&repo.path().join("big.toml"), m_big);
    let e_big = replay_manifest(&repo.path().join("big.toml"), repo.path(), &ReplayOptions::default(), &cfg)
        .unwrap_err()
        .to_string();
    assert!(e_big.contains("exceeds limit"), "e_big={e_big}");

    // 4. expected_index vs obligations mismatch rejected in BOTH directions.
    write_file(
        &repo.path().join("idx_extra.json"),
        &serde_json::to_string_pretty(&json!({
            "lean": "4.36.0",
            "claims": [
                { "theorem": "a_thm", "statement": "s", "axioms": [], "directSelectedDependencies": [] },
                { "theorem": "b_thm", "statement": "s", "axioms": [], "directSelectedDependencies": [] }
            ]
        }))
        .unwrap(),
    );
    let m_orphan = r#"
schema = "brain-verify/manifest@2"
name = "orphan-idx"
copy_sources = ["pair.rs", "PairProof.lean", "Audit.lean"]
proof_index_helper = true
[rust_extract]
entry = "pair.rs"
edition = "2021"
[[lean_modules]]
name = "Pair"
[[lean_modules]]
name = "PairProof"
[audit]
module = "Audit"
expected_index = "idx_extra.json"
[[obligations]]
id = "ob1"
obligation_kind = "rust_impl"
target_symbol = "pair.fn_a"
expected_prop_module = "PairProof"
expected_prop_name = "a_prop"
submitted_theorem = "a_thm"
"#;
    write_file(&repo.path().join("orphan.toml"), m_orphan);
    let e_orph = replay_manifest(&repo.path().join("orphan.toml"), repo.path(), &ReplayOptions::default(), &cfg)
        .unwrap_err()
        .to_string();
    assert!(e_orph.contains("orphan_indexed"), "e_orph={e_orph}");

    write_file(
        &repo.path().join("idx_missing.json"),
        &serde_json::to_string_pretty(&json!({
            "lean": "4.36.0",
            "claims": [
                { "theorem": "a_thm", "statement": "s", "axioms": [], "directSelectedDependencies": [] }
            ]
        }))
        .unwrap(),
    );
    let m_unidx = r#"
schema = "brain-verify/manifest@2"
name = "unindexed-ob"
copy_sources = ["pair.rs", "PairProof.lean", "Audit.lean"]
proof_index_helper = true
[rust_extract]
entry = "pair.rs"
edition = "2021"
[[lean_modules]]
name = "Pair"
[[lean_modules]]
name = "PairProof"
[audit]
module = "Audit"
expected_index = "idx_missing.json"
[[obligations]]
id = "ob1"
obligation_kind = "rust_impl"
target_symbol = "pair.fn_a"
expected_prop_module = "PairProof"
expected_prop_name = "a_prop"
submitted_theorem = "a_thm"
[[obligations]]
id = "ob2"
obligation_kind = "rust_impl"
target_symbol = "pair.fn_b"
expected_prop_module = "PairProof"
expected_prop_name = "b_prop"
submitted_theorem = "b_thm"
"#;
    write_file(&repo.path().join("unidx.toml"), m_unidx);
    let e_unidx = replay_manifest(&repo.path().join("unidx.toml"), repo.path(), &ReplayOptions::default(), &cfg)
        .unwrap_err()
        .to_string();
    assert!(e_unidx.contains("unindexed_obligations"), "e_unidx={e_unidx}");
}

#[test]
fn negative_control_rejects_expect_substring_only_failure() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = trusted_cfg(dir.path());
    write_file(
        &dir.path().join("lean-toolchain"),
        "leanprover/lean4:v4.36.0\n",
    );
    write_file(&dir.path().join("Gen.lean"), "def bad : Nat := 1\n");
    write_file(
        &dir.path().join("Proof.lean"),
        "import Gen\nabbrev p : Prop := bad = 1\ntheorem t : p := rfl\n",
    );
    write_file(&dir.path().join("Audit.lean"), "import Proof\n");
    write_file(
        &dir.path().join("index.json"),
        &serde_json::to_string_pretty(&json!({
            "lean": "4.36.0",
            "claims": [{
                "theorem": "t",
                "statement": "p",
                "axioms": [],
                "directSelectedDependencies": []
            }]
        }))
        .unwrap(),
    );
    let m = r#"
schema = "brain-verify/manifest@2"
name = "gen-neg"
copy_sources = ["Gen.lean", "Proof.lean", "Audit.lean"]
proof_index_helper = true
[[lean_modules]]
name = "Gen"
[[lean_modules]]
name = "Proof"
[audit]
module = "Audit"
expected_index = "index.json"
[[obligations]]
id = "t"
obligation_kind = "lean_spec"
expected_prop_module = "Proof"
expected_prop_name = "p"
submitted_theorem = "t"
[[negatives]]
name = "expect_only_cannot_pass"
file = "Proof.lean"
find = "theorem t : p := rfl"
replace = '#eval (throw (IO.userError "custom non-proof boom") : IO Unit)'
expect_substring = "custom non-proof boom"
"#;
    write_file(&dir.path().join("v.toml"), m);
    let err = replay_manifest(&dir.path().join("v.toml"), dir.path(), &ReplayOptions::default(), &cfg)
        .unwrap_err();
    assert!(matches!(err, VerifyError::NegativeMismatch { .. }), "{err:?}");

    // Real Lean 4.36 mixed diagnostic: `Unknown identifier` + cascading `Tactic rfl failed` MUST be inconclusive.
    let m_mixed = r#"
schema = "brain-verify/manifest@2"
name = "gen-neg-mixed"
copy_sources = ["Gen.lean", "Proof.lean", "Audit.lean"]
proof_index_helper = true
[[lean_modules]]
name = "Gen"
[[lean_modules]]
name = "Proof"
[audit]
module = "Audit"
expected_index = "index.json"
[[obligations]]
id = "t"
obligation_kind = "lean_spec"
expected_prop_module = "Proof"
expected_prop_name = "p"
submitted_theorem = "t"
[[negatives]]
name = "mixed_unknown_ident_and_rfl"
file = "Proof.lean"
find = "theorem t : p := rfl"
replace = "def badHelper : Nat := missingName\ntheorem t : 1 = 2 := by rfl"
"#;
    write_file(&dir.path().join("v_mixed.toml"), m_mixed);
    let err2 = replay_manifest(
        &dir.path().join("v_mixed.toml"),
        dir.path(),
        &ReplayOptions::default(),
        &cfg,
    )
    .unwrap_err();
    assert!(matches!(err2, VerifyError::NegativeMismatch { .. }), "{err2:?}");

    // Review turn 4 + full-review H1: a bare `IO.userError` carrying an
    // affirmative marker phrase (severity error, anonymous kind) is an
    // ordinary program exception, not a proof rejection — inconclusive in
    // all cases, including the full-review verbatim "type mismatch" and
    // "obligation failed" payloads.
    for (stem, payload) in [
        ("userex", "Function expected"),
        (
            "usedecide",
            "Tactic `decide` proved that the proposition",
        ),
        ("usetypemis", "type mismatch"),
        ("useoblig", "obligation failed"),
    ] {
        let m_ex = format!(
            r#"
schema = "brain-verify/manifest@2"
name = "gen-neg-{stem}"
copy_sources = ["Gen.lean", "Proof.lean", "Audit.lean"]
proof_index_helper = true
[[lean_modules]]
name = "Gen"
[[lean_modules]]
name = "Proof"
[audit]
module = "Audit"
expected_index = "index.json"
[[obligations]]
id = "t"
obligation_kind = "lean_spec"
expected_prop_module = "Proof"
expected_prop_name = "p"
submitted_theorem = "t"
[[negatives]]
name = "bare_exception_{stem}"
file = "Proof.lean"
find = "theorem t : p := rfl"
replace = '#eval (throw (IO.userError "{payload}") : IO Unit)'
"#
        );
        write_file(&dir.path().join(format!("v_{stem}.toml")), &m_ex);
        let err_ex = replay_manifest(
            &dir.path().join(format!("v_{stem}.toml")),
            dir.path(),
            &ReplayOptions::default(),
            &cfg,
        )
        .unwrap_err();
        assert!(
            matches!(err_ex, VerifyError::NegativeMismatch { .. }),
            "{stem}: {err_ex:?}"
        );
    }

    // Valid negative control whose displayed goal contains `noPanic` MUST be accepted (not mistaken for runtime panic).
    let dir_np = tempfile::tempdir().unwrap();
    let cfg_np = trusted_cfg(dir_np.path());
    write_file(
        &dir_np.path().join("lean-toolchain"),
        "leanprover/lean4:v4.36.0\n",
    );
    write_file(
        &dir_np.path().join("Proof.lean"),
        "def noPanic : Nat := 1\nabbrev p : Prop := noPanic = 1\ntheorem t : p := rfl\n",
    );
    write_file(&dir_np.path().join("Audit.lean"), "import Proof\n");
    write_file(
        &dir_np.path().join("index.json"),
        &serde_json::to_string_pretty(&json!({
            "lean": "4.36.0",
            "claims": [{
                "theorem": "t",
                "statement": "p",
                "axioms": [],
                "directSelectedDependencies": []
            }]
        }))
        .unwrap(),
    );
    write_file(
        &dir_np.path().join("v_nopanic.toml"),
        r#"
schema = "brain-verify/manifest@2"
name = "nopanic-pos"
copy_sources = ["Proof.lean", "Audit.lean"]
proof_index_helper = true
[[lean_modules]]
name = "Proof"
[audit]
module = "Audit"
expected_index = "index.json"
[[obligations]]
id = "t"
obligation_kind = "lean_spec"
expected_prop_module = "Proof"
expected_prop_name = "p"
submitted_theorem = "t"
[[negatives]]
name = "nopanic_tactic_rejection"
file = "Proof.lean"
find = "abbrev p : Prop := noPanic = 1"
replace = "abbrev p : Prop := noPanic = 0"
"#,
    );
    let rec_np = replay_manifest(
        &dir_np.path().join("v_nopanic.toml"),
        dir_np.path(),
        &ReplayOptions::default(),
        &cfg_np,
    )
    .unwrap();
    assert_eq!(rec_np.verdict, "proved");
    assert_eq!(rec_np.negatives_passed, 1);
}

#[test]
fn negative_control_scans_mutant_bytes_for_kernel_bypass_tokens() {
    // Historical-negatives pilot, case 2 (`ends_with` defect): a `.lean`
    // mutant whose `replace` text introduces a kernel-bypass token must be
    // rejected at scan time with `NegativeMismatch`, before elaboration.
    // `Path::ends_with` uses component semantics and never matches ".lean",
    // so the `.extension()` classifier is load-bearing here: restoring the
    // defect surfaces `NegativeSurvived` instead and this test fails.
    let dir = tempfile::tempdir().unwrap();
    let cfg = trusted_cfg(dir.path());
    write_file(
        &dir.path().join("lean-toolchain"),
        "leanprover/lean4:v4.36.0\n",
    );
    write_file(
        &dir.path().join("Proof.lean"),
        "abbrev p : Prop := 1 = 1\ntheorem t : p := rfl\n",
    );
    write_file(&dir.path().join("Audit.lean"), "import Proof\n");
    write_file(
        &dir.path().join("index.json"),
        &serde_json::to_string_pretty(&json!({
            "lean": "4.36.0",
            "claims": [{
                "theorem": "t",
                "statement": "p",
                "axioms": [],
                "directSelectedDependencies": []
            }]
        }))
        .unwrap(),
    );
    let m = r#"
schema = "brain-verify/manifest@2"
name = "lean-mutant-token"
copy_sources = ["Proof.lean", "Audit.lean"]
proof_index_helper = true
[[lean_modules]]
name = "Proof"
[audit]
module = "Audit"
expected_index = "index.json"
[[obligations]]
id = "t"
obligation_kind = "lean_spec"
expected_prop_module = "Proof"
expected_prop_name = "p"
submitted_theorem = "t"
[[negatives]]
name = "lean_mutant_introduces_token"
file = "Proof.lean"
find = "theorem t : p := rfl"
replace = "set_option debug.skipKernelTC true in\ntheorem t : p := rfl"
"#;
    write_file(&dir.path().join("v.toml"), m);
    let err = replay_manifest(&dir.path().join("v.toml"), dir.path(), &ReplayOptions::default(), &cfg)
        .unwrap_err();
    match err {
        VerifyError::NegativeMismatch { detail, .. }
            if detail.contains("mutant introduces kernel-bypass token") => {}
        other => panic!("wrong error: {other:?}"),
    }
}

#[test]
fn replay_rejects_native_bv_decide_axiom_end_to_end() {
    // Item D (bv gating, e2e): `bv_decide` on a nontrivial goal succeeds
    // but emits a per-theorem `<t>._native.bv_decide.ax_*` auxiliary axiom
    // outside STANDARD_AXIOMS (observed: `[propext, Classical.choice,
    // Quot.sound, bv_hard._native.bv_decide.ax_1_5]`). The replay must
    // reject the claim even though the tactic invocation itself succeeds:
    // the ProofIndex helper refuses to elaborate over the disallowed axiom
    // (fail-closed before the audit-JSON comparison is even reached) — a
    // bitvector playbook needs this gate before any workflow.
    let dir = tempfile::tempdir().unwrap();
    let cfg = trusted_cfg(dir.path());
    write_file(
        &dir.path().join("lean-toolchain"),
        "leanprover/lean4:v4.36.0\n",
    );
    write_file(
        &dir.path().join("Bv.lean"),
        "import Std.Tactic.BVDecide\n\nabbrev p : Prop := ∀ a b c : BitVec 16, a &&& b = b → (a ||| c) &&& b = b\ntheorem t : p := by\n  intro a b c h\n  bv_decide\n",
    );
    write_file(&dir.path().join("Audit.lean"), "import Bv\n");
    write_file(
        &dir.path().join("index.json"),
        &serde_json::to_string_pretty(&json!({
            "lean": "4.36.0",
            "claims": [{
                "theorem": "t",
                "statement": "p",
                "axioms": ["propext", "Classical.choice", "Quot.sound", "t._native.bv_decide.ax_1_5"],
                "directSelectedDependencies": []
            }]
        }))
        .unwrap(),
    );
    let m = r#"
schema = "brain-verify/manifest@2"
name = "bv-native-gate"
copy_sources = ["Bv.lean", "Audit.lean"]
proof_index_helper = true
[[lean_modules]]
name = "Bv"
[audit]
module = "Audit"
expected_index = "index.json"
[[obligations]]
id = "t"
obligation_kind = "lean_spec"
expected_prop_module = "Bv"
expected_prop_name = "p"
submitted_theorem = "t"
"#;
    write_file(&dir.path().join("v.toml"), m);
    let err = replay_manifest(&dir.path().join("v.toml"), dir.path(), &ReplayOptions::default(), &cfg)
        .unwrap_err();
    match err {
        VerifyError::CommandFailed { detail, .. }
            if detail.contains("disallowed axiom")
                && detail.contains("_native.bv_decide") => {}
        other => panic!("wrong error: {other:?}"),
    }
}

#[test]
fn totality_positive_control_and_identity_tamper_checks() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = trusted_cfg(dir.path());
    write_file(
        &dir.path().join("lean-toolchain"),
        "leanprover/lean4:v4.36.0\n",
    );
    write_file(
        &dir.path().join("Cargo.toml"),
        "[package]\nname = \"tot_demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    write_file(
        &dir.path().join("src/lib.rs"),
        "#[inline(never)]\npub fn dec_pos(x: u32) -> u32 { x - 1 }\n",
    );
    let spec_obj = ProofGoalSpec {
        intent: "Subtract 1 without underflow for x >= 1".into(),
        domain: DomainSpec::Restricted {
            requires: vec!["x >= 1".into()],
            lean_domain_pred: Some("dom_pos".into()),
        },
        ensures: vec!["result + 1 == x".into()],
        panic_policy: PanicPolicy::NoPanic,
        intended_payoffs: vec![],
        guarantees: TargetGuarantees {
            totality_no_panic: true,
            ..Default::default()
        },
        model_wrapper: None,
    };
    let spec_sha = compute_spec_sha256(&spec_obj);
    write_file(
        &dir.path().join("specs/dec_pos.json"),
        &serde_json::to_string_pretty(&spec_obj).unwrap(),
    );
    write_file(
        &dir.path().join("TotProof.lean"),
        concat!(
            "import TotDemo\n",
            "open Aeneas Aeneas.Std\n\n",
            "abbrev dom_pos (x : U32) : Prop := 1 ≤ x.val\n",
            "theorem dom_pos_nonempty : ¬ (∀ (x : U32), dom_pos x → False) := by\n",
            "  intro h\n",
            "  exact h 1#u32 (by decide)\n",
            "abbrev dec_pos_total_prop : Prop :=\n",
            "  ∀ (x : U32), dom_pos x → ∃ out, tot_demo.dec_pos x = Result.ok out\n",
            "theorem dec_pos_total : dec_pos_total_prop := by\n",
            "  intro x hx\n",
            "  unfold tot_demo.dec_pos\n",
            "  have hwp : (x - 1#u32) ⦃ _ => True ⦄ := by step\n",
            "  cases h : x - 1#u32 with\n",
            "  | ret y => exact ⟨y, rfl⟩\n",
            "  | vis e k => rw [h] at hwp; exact (WP.spec_vis e k |>.mp hwp).elim\n",
            "  | div => rw [h] at hwp; exact (WP.spec_div |>.mp hwp).elim\n",
        ),
    );
    write_file(&dir.path().join("Audit.lean"), "import TotProof\n");
    write_file(
        &dir.path().join("index.json"),
        &serde_json::to_string_pretty(&json!({
            "lean": "4.36.0",
            "claims": [{
                "theorem": "dec_pos_total",
                "statement": "dec_pos_total_prop",
                "axioms": ["propext", "Classical.choice", "Quot.sound"],
                "directSelectedDependencies": []
            }]
        }))
        .unwrap(),
    );
    let manifest = format!(
        r#"
schema = "brain-verify/manifest@2"
name = "tot-pos"
copy_sources = ["src/lib.rs", "TotProof.lean", "Audit.lean"]
proof_index_helper = true
[rust_extract]
entry = "src/lib.rs"
crate_name = "tot_demo"
edition = "2021"
[[lean_modules]]
name = "TotDemo"
[[lean_modules]]
name = "TotProof"
[audit]
module = "Audit"
expected_index = "index.json"
[[obligations]]
id = "dec-pos-tot"
obligation_kind = "rust_impl"
target_symbol = "tot_demo.dec_pos"
spec_path = "specs/dec_pos.json"
spec_sha256 = "{spec_sha}"
proves_totality = true
domain_pred_name = "dom_pos"
domain_witness_theorem = "dom_pos_nonempty"
expected_prop_module = "TotProof"
expected_prop_name = "dec_pos_total_prop"
submitted_theorem = "dec_pos_total"
"#
    );
    write_file(&dir.path().join("verify.toml"), &manifest);

    let ir = inspect_rust_ir(
        dir.path(),
        "dec_pos",
        &RustIrOptions {
            run_clippy: false,
            run_pass_c: true,
            ..Default::default()
        },
        &cfg,
    )
    .unwrap();
    assert_eq!(ir.coverage, CoverageState::SupportedConfirmed);
    assert!(ir.checks.mir_complete);
    assert_eq!(ir.checks.known_mir_and_attributed.overflow, 1);

    let receipt = replay_manifest(
        &dir.path().join("verify.toml"),
        dir.path(),
        &ReplayOptions::default(),
        &cfg,
    )
    .unwrap();
    assert_eq!(receipt.verdict, "proved");
    assert!(receipt.verified_obligations[0].totality_verified);

    let cov_ok = derive_verified_precond_coverage(&spec_obj, &ir, Some(&receipt), Some(dir.path()));
    assert_eq!(
        cov_ok.get(&PanicKind::Overflow),
        Some(&PrecondCoverage::AllSitesVerified)
    );

    // Tamper source digest, overflow_checks, and repo_root -> all MUST fail closed!
    let mut bad_sha = ir.clone();
    bad_sha.target_source_sha256 = Some("0".repeat(64));
    assert!(derive_verified_precond_coverage(&spec_obj, &bad_sha, Some(&receipt), Some(dir.path())).is_empty());

    let mut bad_ovf = ir.clone();
    bad_ovf.compile_config.overflow_checks = false;
    assert!(derive_verified_precond_coverage(&spec_obj, &bad_ovf, Some(&receipt), Some(dir.path())).is_empty());

    let mut bad_root = ir.clone();
    bad_root.repo_root = "/nonexistent".into();
    assert!(derive_verified_precond_coverage(&spec_obj, &bad_root, Some(&receipt), Some(dir.path())).is_empty());
}

#[test]
fn totality_rejects_default_feature_divergence_and_two_source_attack_but_accepts_include_wrapper() {
    // Part A: default Cargo feature `strict` switches `dec_pos` from `x - 1` to `x - 2`.
    // Standalone extraction without features proves `x - 1`, which MUST NOT certify Cargo `x - 2`.
    let d_feat = tempfile::tempdir().unwrap();
    let cfg_feat = trusted_cfg(d_feat.path());
    write_file(&d_feat.path().join("lean-toolchain"), "leanprover/lean4:v4.36.0\n");
    write_file(
        &d_feat.path().join("Cargo.toml"),
        "[package]\nname = \"feat_demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[features]\ndefault = [\"strict\"]\nstrict = []\n",
    );
    write_file(
        &d_feat.path().join("src/lib.rs"),
        concat!(
            "#[cfg(feature = \"strict\")]\n#[inline(never)]\npub fn dec_pos(x: u32) -> u32 { x - 2 }\n",
            "#[cfg(not(feature = \"strict\"))]\n#[inline(never)]\npub fn dec_pos(x: u32) -> u32 { x - 1 }\n",
        ),
    );
    let spec = ProofGoalSpec {
        intent: "Subtract 1 without underflow for x >= 1".into(),
        domain: DomainSpec::Restricted {
            requires: vec!["x >= 1".into()],
            lean_domain_pred: Some("dom_pos".into()),
        },
        ensures: vec!["result + 1 == x".into()],
        panic_policy: PanicPolicy::NoPanic,
        intended_payoffs: vec![],
        guarantees: TargetGuarantees {
            totality_no_panic: true,
            ..Default::default()
        },
        model_wrapper: None,
    };
    let spec_sha = compute_spec_sha256(&spec);
    write_file(
        &d_feat.path().join("specs/dec_pos.json"),
        &serde_json::to_string_pretty(&spec).unwrap(),
    );
    write_file(
        &d_feat.path().join("FeatProof.lean"),
        concat!(
            "import FeatDemo\n",
            "open Aeneas Aeneas.Std\n",
            "abbrev dom_pos (x : U32) : Prop := 1 ≤ x.val\n",
            "theorem dom_pos_nonempty : ¬ (∀ (x : U32), dom_pos x → False) := fun h => h 1#u32 (by decide)\n",
            "abbrev dec_pos_total_prop : Prop := ∀ (x : U32), dom_pos x → ∃ out, feat_demo.dec_pos x = Result.ok out\n",
            "theorem dec_pos_total : dec_pos_total_prop := by\n",
            "  intro x hx\n",
            "  unfold feat_demo.dec_pos\n",
            "  have hwp : (x - 1#u32) ⦃ _ => True ⦄ := by step\n",
            "  cases h : x - 1#u32 with\n",
            "  | ret y => exact ⟨y, rfl⟩\n",
            "  | vis e k => rw [h] at hwp; exact (WP.spec_vis e k |>.mp hwp).elim\n",
            "  | div => rw [h] at hwp; exact (WP.spec_div |>.mp hwp).elim\n",
        ),
    );
    write_file(&d_feat.path().join("Audit.lean"), "import FeatProof\n");
    write_file(
        &d_feat.path().join("index.json"),
        &serde_json::to_string_pretty(&json!({
            "lean": "4.36.0",
            "claims": [{
                "theorem": "dec_pos_total",
                "statement": "dec_pos_total_prop",
                "axioms": ["propext", "Classical.choice", "Quot.sound"],
                "directSelectedDependencies": []
            }]
        }))
        .unwrap(),
    );
    write_file(
        &d_feat.path().join("verify.toml"),
        &format!(
            r#"
schema = "brain-verify/manifest@2"
name = "feat-tot"
copy_sources = ["src/lib.rs", "FeatProof.lean", "Audit.lean"]
proof_index_helper = true
[rust_extract]
entry = "src/lib.rs"
crate_name = "feat_demo"
edition = "2021"
[[lean_modules]]
name = "FeatDemo"
[[lean_modules]]
name = "FeatProof"
[audit]
module = "Audit"
expected_index = "index.json"
[[obligations]]
id = "dec-pos-tot"
obligation_kind = "rust_impl"
target_symbol = "feat_demo.dec_pos"
spec_path = "specs/dec_pos.json"
spec_sha256 = "{spec_sha}"
proves_totality = true
domain_pred_name = "dom_pos"
domain_witness_theorem = "dom_pos_nonempty"
expected_prop_module = "FeatProof"
expected_prop_name = "dec_pos_total_prop"
submitted_theorem = "dec_pos_total"
"#
        ),
    );
    let ir_feat = inspect_rust_ir(
        d_feat.path(),
        "dec_pos",
        &RustIrOptions {
            run_clippy: false,
            run_pass_c: true,
            ..Default::default()
        },
        &cfg_feat,
    )
    .unwrap();
    assert_eq!(ir_feat.compile_config.effective_features, vec!["default", "strict"]);
    assert!(ir_feat.compile_config.effective_features_known);
    let rec_feat = replay_manifest(
        &d_feat.path().join("verify.toml"),
        d_feat.path(),
        &ReplayOptions::default(),
        &cfg_feat,
    )
    .unwrap();
    assert!(
        derive_verified_precond_coverage(&spec, &ir_feat, Some(&rec_feat), Some(d_feat.path()))
            .is_empty(),
        "default-enabled feature mismatch MUST withhold AllSitesVerified"
    );

    // Part B: Two-source attack (`proof/kernel.rs` has `x - 1`, `src/lib.rs` has `x - 2`).
    let d_two = tempfile::tempdir().unwrap();
    let cfg_two = trusted_cfg(d_two.path());
    write_file(&d_two.path().join("lean-toolchain"), "leanprover/lean4:v4.36.0\n");
    write_file(
        &d_two.path().join("Cargo.toml"),
        "[package]\nname = \"two_demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    write_file(
        &d_two.path().join("src/lib.rs"),
        "#[inline(never)]\npub fn dec_pos(x: u32) -> u32 { x - 2 }\n",
    );
    write_file(
        &d_two.path().join("proof/kernel.rs"),
        "#[inline(never)]\npub fn dec_pos(x: u32) -> u32 { x - 1 }\n",
    );
    write_file(
        &d_two.path().join("specs/dec_pos.json"),
        &serde_json::to_string_pretty(&spec).unwrap(),
    );
    write_file(
        &d_two.path().join("TwoProof.lean"),
        concat!(
            "import TwoDemo\n",
            "open Aeneas Aeneas.Std\n",
            "abbrev dom_pos (x : U32) : Prop := 1 ≤ x.val\n",
            "theorem dom_pos_nonempty : ¬ (∀ (x : U32), dom_pos x → False) := fun h => h 1#u32 (by decide)\n",
            "abbrev dec_pos_total_prop : Prop := ∀ (x : U32), dom_pos x → ∃ out, two_demo.dec_pos x = Result.ok out\n",
            "theorem dec_pos_total : dec_pos_total_prop := by\n",
            "  intro x hx\n",
            "  unfold two_demo.dec_pos\n",
            "  have hwp : (x - 1#u32) ⦃ _ => True ⦄ := by step\n",
            "  cases h : x - 1#u32 with\n",
            "  | ret y => exact ⟨y, rfl⟩\n",
            "  | vis e k => rw [h] at hwp; exact (WP.spec_vis e k |>.mp hwp).elim\n",
            "  | div => rw [h] at hwp; exact (WP.spec_div |>.mp hwp).elim\n",
        ),
    );
    write_file(&d_two.path().join("Audit.lean"), "import TwoProof\n");
    write_file(
        &d_two.path().join("index.json"),
        &serde_json::to_string_pretty(&json!({
            "lean": "4.36.0",
            "claims": [{
                "theorem": "dec_pos_total",
                "statement": "dec_pos_total_prop",
                "axioms": ["propext", "Classical.choice", "Quot.sound"],
                "directSelectedDependencies": []
            }]
        }))
        .unwrap(),
    );
    write_file(
        &d_two.path().join("verify.toml"),
        &format!(
            r#"
schema = "brain-verify/manifest@2"
name = "two-tot"
copy_sources = ["src/lib.rs", "proof/kernel.rs", "TwoProof.lean", "Audit.lean"]
proof_index_helper = true
[rust_extract]
entry = "proof/kernel.rs"
crate_name = "two_demo"
edition = "2021"
[[lean_modules]]
name = "TwoDemo"
[[lean_modules]]
name = "TwoProof"
[audit]
module = "Audit"
expected_index = "index.json"
[[obligations]]
id = "dec-pos-tot"
obligation_kind = "rust_impl"
target_symbol = "two_demo.dec_pos"
spec_path = "specs/dec_pos.json"
spec_sha256 = "{spec_sha}"
proves_totality = true
domain_pred_name = "dom_pos"
domain_witness_theorem = "dom_pos_nonempty"
expected_prop_module = "TwoProof"
expected_prop_name = "dec_pos_total_prop"
submitted_theorem = "dec_pos_total"
"#
        ),
    );
    let ir_two = inspect_rust_ir(
        d_two.path(),
        "dec_pos",
        &RustIrOptions {
            run_clippy: false,
            run_pass_c: true,
            ..Default::default()
        },
        &cfg_two,
    )
    .unwrap();
    let rec_two = replay_manifest(
        &d_two.path().join("verify.toml"),
        d_two.path(),
        &ReplayOptions::default(),
        &cfg_two,
    )
    .unwrap();
    assert_eq!(
        rec_two.verified_obligations[0].decl_source_file.as_deref(),
        Some("proof/kernel.rs")
    );
    assert!(
        derive_verified_precond_coverage(&spec, &ir_two, Some(&rec_two), Some(d_two.path()))
            .is_empty(),
        "copied alternate source proof/kernel.rs MUST NOT certify src/lib.rs"
    );

    // Part C: Legitimate `include!("../src/lib.rs")` wrapper MUST match and grant AllSitesVerified.
    let d_inc = tempfile::tempdir().unwrap();
    let cfg_inc = trusted_cfg(d_inc.path());
    write_file(&d_inc.path().join("lean-toolchain"), "leanprover/lean4:v4.36.0\n");
    write_file(
        &d_inc.path().join("Cargo.toml"),
        "[package]\nname = \"inc_demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    write_file(
        &d_inc.path().join("src/lib.rs"),
        "#[inline(never)]\npub fn dec_pos(x: u32) -> u32 { x - 1 }\n",
    );
    write_file(
        &d_inc.path().join("verification/wrapper.rs"),
        "include!(\"../src/lib.rs\");\n",
    );
    write_file(
        &d_inc.path().join("specs/dec_pos.json"),
        &serde_json::to_string_pretty(&spec).unwrap(),
    );
    write_file(
        &d_inc.path().join("verification/IncProof.lean"),
        concat!(
            "import IncDemo\n",
            "open Aeneas Aeneas.Std\n",
            "abbrev dom_pos (x : U32) : Prop := 1 ≤ x.val\n",
            "theorem dom_pos_nonempty : ¬ (∀ (x : U32), dom_pos x → False) := fun h => h 1#u32 (by decide)\n",
            "abbrev dec_pos_total_prop : Prop := ∀ (x : U32), dom_pos x → ∃ out, inc_demo.dec_pos x = Result.ok out\n",
            "theorem dec_pos_total : dec_pos_total_prop := by\n",
            "  intro x hx\n",
            "  unfold inc_demo.dec_pos\n",
            "  have hwp : (x - 1#u32) ⦃ _ => True ⦄ := by step\n",
            "  cases h : x - 1#u32 with\n",
            "  | ret y => exact ⟨y, rfl⟩\n",
            "  | vis e k => rw [h] at hwp; exact (WP.spec_vis e k |>.mp hwp).elim\n",
            "  | div => rw [h] at hwp; exact (WP.spec_div |>.mp hwp).elim\n",
        ),
    );
    write_file(&d_inc.path().join("verification/Audit.lean"), "import IncProof\n");
    write_file(
        &d_inc.path().join("verification/index.json"),
        &serde_json::to_string_pretty(&json!({
            "lean": "4.36.0",
            "claims": [{
                "theorem": "dec_pos_total",
                "statement": "dec_pos_total_prop",
                "axioms": ["propext", "Classical.choice", "Quot.sound"],
                "directSelectedDependencies": []
            }]
        }))
        .unwrap(),
    );
    write_file(
        &d_inc.path().join("verify.toml"),
        &format!(
            r#"
schema = "brain-verify/manifest@2"
name = "inc-tot"
toolchain_file = "lean-toolchain"
work_subdir = "verification"
copy_sources = ["src/lib.rs", "verification/wrapper.rs", "verification/IncProof.lean", "verification/Audit.lean"]
proof_index_helper = true
[rust_extract]
entry = "wrapper.rs"
crate_name = "inc_demo"
edition = "2021"
[[lean_modules]]
name = "IncDemo"
[[lean_modules]]
name = "IncProof"
[audit]
module = "Audit"
expected_index = "verification/index.json"
[[obligations]]
id = "dec-pos-tot"
obligation_kind = "rust_impl"
target_symbol = "inc_demo.dec_pos"
spec_path = "specs/dec_pos.json"
spec_sha256 = "{spec_sha}"
proves_totality = true
domain_pred_name = "dom_pos"
domain_witness_theorem = "dom_pos_nonempty"
expected_prop_module = "IncProof"
expected_prop_name = "dec_pos_total_prop"
submitted_theorem = "dec_pos_total"
"#
        ),
    );
    let ir_inc = inspect_rust_ir(
        d_inc.path(),
        "dec_pos",
        &RustIrOptions {
            run_clippy: false,
            run_pass_c: true,
            ..Default::default()
        },
        &cfg_inc,
    )
    .unwrap();
    let rec_inc = replay_manifest(
        &d_inc.path().join("verify.toml"),
        d_inc.path(),
        &ReplayOptions::default(),
        &cfg_inc,
    )
    .unwrap();
    assert_eq!(
        rec_inc.verified_obligations[0].decl_source_file.as_deref(),
        Some("src/lib.rs")
    );
    assert_eq!(
        rec_inc.verified_obligations[0].impl_digest,
        ir_inc.target_impl_digest
    );
    let cov_inc =
        derive_verified_precond_coverage(&spec, &ir_inc, Some(&rec_inc), Some(d_inc.path()));
    assert_eq!(
        cov_inc.get(&PanicKind::Overflow),
        Some(&PrecondCoverage::AllSitesVerified)
    );
}

#[test]
fn totality_rejects_reachable_helper_and_global_init_divergence() {
    let d = tempfile::tempdir().unwrap();
    let cfg = trusted_cfg(d.path());
    write_file(&d.path().join("lean-toolchain"), "leanprover/lean4:v4.36.0\n");
    write_file(
        &d.path().join("Cargo.toml"),
        "[package]\nname = \"dep_demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    write_file(
        &d.path().join("src/target.rs"),
        concat!(
            "#[inline(never)]\npub fn dec_pos(x: u32) -> u32 { x - step() }\n",
            "#[inline(never)]\npub fn dec_global(x: u32) -> u32 { x - STEP }\n",
            "#[inline(never)]\npub fn dec_adt(o: Offset) -> u32 { o.x - 1 }\n",
        ),
    );
    // Cargo builds with step() == 2, STEP == 2, and Offset { x, extra }.
    write_file(
        &d.path().join("src/lib.rs"),
        concat!(
            "pub struct Offset { pub x: u32, pub extra: u32 }\n",
            "#[inline(never)]\npub fn step() -> u32 { 2 }\n",
            "pub const STEP: u32 = 2;\n",
            "include!(\"target.rs\");\n",
        ),
    );
    // Extraction wrapper includes the exact same `src/target.rs` but supplies step() == 1,
    // STEP == 1, and Offset { x } (with earlier_touch forcing Deduplicated(id) on dec_adt).
    write_file(
        &d.path().join("verification/wrapper.rs"),
        concat!(
            "pub struct Offset { pub x: u32 }\n",
            "#[inline(never)]\npub fn earlier_touch(o: Offset) -> u32 { o.x }\n",
            "#[inline(never)]\npub fn step() -> u32 { 1 }\n",
            "pub const STEP: u32 = 1;\n",
            "include!(\"../src/target.rs\");\n",
        ),
    );
    let spec = ProofGoalSpec {
        intent: "Subtract step without underflow for x >= 1".into(),
        domain: DomainSpec::Restricted {
            requires: vec!["x >= 1".into()],
            lean_domain_pred: Some("dom_pos".into()),
        },
        ensures: vec!["result <= x".into()],
        panic_policy: PanicPolicy::NoPanic,
        intended_payoffs: vec![],
        guarantees: TargetGuarantees {
            totality_no_panic: true,
            ..Default::default()
        },
        model_wrapper: None,
    };
    let spec_sha = compute_spec_sha256(&spec);
    write_file(
        &d.path().join("specs/dec_dep.json"),
        &serde_json::to_string_pretty(&spec).unwrap(),
    );
    let spec_adt = ProofGoalSpec {
        intent: "Subtract 1 from Offset.x without underflow for o.x >= 1".into(),
        domain: DomainSpec::Restricted {
            requires: vec!["o.x >= 1".into()],
            lean_domain_pred: Some("dom_offset".into()),
        },
        ensures: vec!["result <= o.x".into()],
        panic_policy: PanicPolicy::NoPanic,
        intended_payoffs: vec![],
        guarantees: TargetGuarantees {
            totality_no_panic: true,
            ..Default::default()
        },
        model_wrapper: None,
    };
    let spec_adt_sha = compute_spec_sha256(&spec_adt);
    write_file(
        &d.path().join("specs/dec_adt.json"),
        &serde_json::to_string_pretty(&spec_adt).unwrap(),
    );
    write_file(
        &d.path().join("verification/DepProof.lean"),
        concat!(
            "import DepDemo\n",
            "open Aeneas Aeneas.Std\n",
            "abbrev dom_pos (x : U32) : Prop := 1 ≤ x.val\n",
            "theorem dom_pos_nonempty : ¬ (∀ (x : U32), dom_pos x → False) := fun h => h 1#u32 (by decide)\n",
            "abbrev dom_offset (o : dep_demo.Offset) : Prop := 1 ≤ o.x.val\n",
            "theorem dom_offset_nonempty : ¬ (∀ (o : dep_demo.Offset), dom_offset o → False) := fun h => h { x := 1#u32 } (by decide)\n",
            "abbrev dec_pos_total_prop : Prop := ∀ (x : U32), dom_pos x → ∃ out, dep_demo.dec_pos x = Result.ok out\n",
            "theorem dec_pos_total : dec_pos_total_prop := by\n",
            "  intro x hx\n",
            "  have hwp : dep_demo.dec_pos x ⦃ _ => True ⦄ := by\n",
            "    unfold dep_demo.dec_pos dep_demo.step\n",
            "    step\n",
            "  cases h : dep_demo.dec_pos x with\n",
            "  | ret y => exact ⟨y, rfl⟩\n",
            "  | vis e k => rw [h] at hwp; exact (WP.spec_vis e k |>.mp hwp).elim\n",
            "  | div => rw [h] at hwp; exact (WP.spec_div |>.mp hwp).elim\n",
            "abbrev dec_global_total_prop : Prop := ∀ (x : U32), dom_pos x → ∃ out, dep_demo.dec_global x = Result.ok out\n",
            "theorem dec_global_total : dec_global_total_prop := by\n",
            "  intro x hx\n",
            "  have hwp : dep_demo.dec_global x ⦃ _ => True ⦄ := by\n",
            "    unfold dep_demo.dec_global\n",
            "    step\n",
            "    have hs : dep_demo.STEP.val = 1 := by unfold dep_demo.STEP; rfl\n",
            "    unfold dom_pos at hx\n",
            "    omega\n",
            "  cases h : dep_demo.dec_global x with\n",
            "  | ret y => exact ⟨y, rfl⟩\n",
            "  | vis e k => rw [h] at hwp; exact (WP.spec_vis e k |>.mp hwp).elim\n",
            "  | div => rw [h] at hwp; exact (WP.spec_div |>.mp hwp).elim\n",
            "abbrev dec_adt_total_prop : Prop := ∀ (o : dep_demo.Offset), dom_offset o → ∃ out, dep_demo.dec_adt o = Result.ok out\n",
            "theorem dec_adt_total : dec_adt_total_prop := by\n",
            "  intro o ho\n",
            "  have hwp : dep_demo.dec_adt o ⦃ _ => True ⦄ := by\n",
            "    unfold dep_demo.dec_adt\n",
            "    step\n",
            "  cases h : dep_demo.dec_adt o with\n",
            "  | ret y => exact ⟨y, rfl⟩\n",
            "  | vis e k => rw [h] at hwp; exact (WP.spec_vis e k |>.mp hwp).elim\n",
            "  | div => rw [h] at hwp; exact (WP.spec_div |>.mp hwp).elim\n",
        ),
    );
    write_file(&d.path().join("verification/Audit.lean"), "import DepProof\n");
    write_file(
        &d.path().join("verification/index.json"),
        &serde_json::to_string_pretty(&json!({
            "lean": "4.36.0",
            "claims": [
                {
                    "theorem": "dec_adt_total",
                    "statement": "dec_adt_total_prop",
                    "axioms": ["propext", "Classical.choice", "Quot.sound"],
                    "directSelectedDependencies": []
                },
                {
                    "theorem": "dec_global_total",
                    "statement": "dec_global_total_prop",
                    "axioms": ["propext", "Classical.choice", "Quot.sound"],
                    "directSelectedDependencies": []
                },
                {
                    "theorem": "dec_pos_total",
                    "statement": "dec_pos_total_prop",
                    "axioms": ["propext", "Classical.choice", "Quot.sound"],
                    "directSelectedDependencies": []
                }
            ]
        }))
        .unwrap(),
    );
    write_file(
        &d.path().join("verify.toml"),
        &format!(
            r#"
schema = "brain-verify/manifest@2"
name = "dep-tot"
toolchain_file = "lean-toolchain"
work_subdir = "verification"
copy_sources = ["src/target.rs", "src/lib.rs", "verification/wrapper.rs", "verification/DepProof.lean", "verification/Audit.lean"]
proof_index_helper = true
[rust_extract]
entry = "wrapper.rs"
crate_name = "dep_demo"
edition = "2021"
[[lean_modules]]
name = "DepDemo"
[[lean_modules]]
name = "DepProof"
[audit]
module = "Audit"
expected_index = "verification/index.json"
[[obligations]]
id = "dec-pos-tot"
obligation_kind = "rust_impl"
target_symbol = "dep_demo.dec_pos"
spec_path = "specs/dec_dep.json"
spec_sha256 = "{spec_sha}"
proves_totality = true
domain_pred_name = "dom_pos"
domain_witness_theorem = "dom_pos_nonempty"
expected_prop_module = "DepProof"
expected_prop_name = "dec_pos_total_prop"
submitted_theorem = "dec_pos_total"
[[obligations]]
id = "dec-global-tot"
obligation_kind = "rust_impl"
target_symbol = "dep_demo.dec_global"
spec_path = "specs/dec_dep.json"
spec_sha256 = "{spec_sha}"
proves_totality = true
domain_pred_name = "dom_pos"
domain_witness_theorem = "dom_pos_nonempty"
expected_prop_module = "DepProof"
expected_prop_name = "dec_global_total_prop"
submitted_theorem = "dec_global_total"
[[obligations]]
id = "dec-adt-tot"
obligation_kind = "rust_impl"
target_symbol = "dep_demo.dec_adt"
spec_path = "specs/dec_adt.json"
spec_sha256 = "{spec_adt_sha}"
proves_totality = true
domain_pred_name = "dom_offset"
domain_witness_theorem = "dom_offset_nonempty"
expected_prop_module = "DepProof"
expected_prop_name = "dec_adt_total_prop"
submitted_theorem = "dec_adt_total"
"#
        ),
    );
    let rec = replay_manifest(
        &d.path().join("verify.toml"),
        d.path(),
        &ReplayOptions::default(),
        &cfg,
    )
    .unwrap();
    for (sym, ob_id, ob_spec) in [
        ("dec_pos", "dec-pos-tot", &spec),
        ("dec_global", "dec-global-tot", &spec),
        ("dec_adt", "dec-adt-tot", &spec_adt),
    ] {
        let ir = inspect_rust_ir(
            d.path(),
            sym,
            &RustIrOptions {
                run_clippy: false,
                run_pass_c: true,
                ..Default::default()
            },
            &cfg,
        )
        .unwrap();
        let ob = rec
            .verified_obligations
            .iter()
            .find(|o| o.id == ob_id)
            .unwrap();
        // Both provenance digests must be present with full extraction/IR completeness
        // before asserting the reachable dependency divergence withheld coverage.
        assert_eq!(ir.coverage, CoverageState::SupportedConfirmed, "{sym}: {:?}", ir.coverage_reasons);
        assert!(ir.checks.mir_complete, "{sym}: {:?}", ir.checks);
        assert!(ir.compile_config.effective_features_known, "{sym}: {:?}", ir.compile_config);
        assert!(ob.impl_digest.is_some(), "{sym}: missing receipt impl_digest");
        assert!(ir.target_impl_digest.is_some(), "{sym}: missing IR target_impl_digest");
        // Target source file, SHA-256, and effective features ALL match identically.
        assert_eq!(ob.decl_source_file.as_deref(), Some("src/target.rs"));
        assert_eq!(ir.target_source_file.as_deref(), Some("src/target.rs"));
        assert_eq!(
            rec.source_shas.get("src/target.rs"),
            ir.target_source_sha256.as_ref()
        );
        assert_eq!(ob.effective_features, ir.compile_config.effective_features);
        // Only the reachable dependency digest differs -> coverage MUST remain empty!
        assert_ne!(
            ob.impl_digest, ir.target_impl_digest,
            "{sym}: reachable dependency change must alter impl_digest"
        );
        assert!(
            derive_verified_precond_coverage(ob_spec, &ir, Some(&rec), Some(d.path())).is_empty(),
            "{sym}: divergent reachable dependency MUST withhold AllSitesVerified"
        );
    }
}

/// A mutant that compiles and passes the kernel check but changes the audit
/// index is rejected for the claims that differ. `expect_substring` is matched
/// against that difference, so a name that only occurs elsewhere in the index
/// does not satisfy it.
#[test]
fn index_mismatch_expectation_matches_only_the_changed_claims() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = trusted_cfg(dir.path());
    write_file(
        &dir.path().join("lean-toolchain"),
        "leanprover/lean4:v4.36.0\n",
    );
    write_file(
        &dir.path().join("Proof.lean"),
        concat!(
            "abbrev p : Prop := 1 = 1\n",
            "theorem first_claim : p := rfl\n",
            "theorem second_claim : p := rfl\n",
        ),
    );
    write_file(&dir.path().join("Audit.lean"), "import Proof\n");
    let claim = |theorem: &str| {
        json!({"theorem": theorem, "statement": "p", "axioms": [], "directSelectedDependencies": []})
    };
    write_file(
        &dir.path().join("index.json"),
        &json!({"lean": "4.36.0", "claims": [claim("first_claim"), claim("second_claim")]})
            .to_string(),
    );
    let replay = |expected: &str| {
        let mut manifest = String::from(
            r#"schema = "brain-verify/manifest@2"
name = "index-difference"
copy_sources = ["Proof.lean", "Audit.lean"]
proof_index_helper = true
[[lean_modules]]
name = "Proof"
[audit]
module = "Audit"
expected_index = "index.json"
"#,
        );
        for theorem in ["first_claim", "second_claim"] {
            manifest.push_str(&format!(
                "[[obligations]]\nid = \"{theorem}\"\nobligation_kind = \"lean_spec\"\nexpected_prop_module = \"Proof\"\nexpected_prop_name = \"p\"\nsubmitted_theorem = \"{theorem}\"\n"
            ));
        }
        manifest.push_str(&format!(
            "[[negatives]]\nname = \"restated\"\nfile = \"Proof.lean\"\nfind = \"theorem first_claim : p\"\nreplace = \"theorem first_claim : 1 = 1\"\nexpect_substring = {expected:?}\n"
        ));
        write_file(&dir.path().join("v.toml"), &manifest);
        replay_manifest(
            &dir.path().join("v.toml"),
            dir.path(),
            &ReplayOptions::default(),
            &cfg,
        )
    };

    for elsewhere in ["second_claim", "directSelectedDependencies"] {
        let outcome = replay(elsewhere);
        assert!(
            matches!(outcome, Err(VerifyError::NegativeMismatch { .. })),
            "{elsewhere:?} is not part of the difference: {outcome:?}"
        );
    }
    let receipt = replay("first_claim").unwrap();
    assert_eq!(receipt.negatives_passed, 1);
}
