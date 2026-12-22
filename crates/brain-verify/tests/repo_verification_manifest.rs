use std::collections::BTreeSet;
use std::path::Path;

use brain_verify::{
    check_receipt_freshness_on_disk, replay_manifest, ReplayOptions, PROOF_RECEIPT_SCHEMA,
    STANDARD_AXIOMS,
};

#[test]
fn replay_repo_verification_manifest_end_to_end() {
    let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let repo_root = crate_dir.join("../..");
    let manifest_path = crate_dir.join("../../verification/verify.toml");

    let receipt = replay_manifest(&manifest_path, &repo_root, &ReplayOptions::default())
        .expect("verification/verify.toml must replay cleanly");

    assert_eq!(receipt.schema, PROOF_RECEIPT_SCHEMA);
    assert_eq!(receipt.manifest_path, "verification/verify.toml");
    assert_eq!(receipt.verdict, "proved");
    assert_eq!(receipt.claims.len(), 16);
    assert_eq!(receipt.negatives_declared, 4);
    assert_eq!(receipt.negatives_checked, 4);
    assert_eq!(receipt.negatives_passed, 4);

    for ax in &receipt.axioms_union {
        assert!(
            STANDARD_AXIOMS.contains(&ax.as_str()),
            "unexpected non-standard axiom in receipt: {ax}"
        );
    }

    let theorem_names: BTreeSet<&str> = receipt
        .claims
        .iter()
        .map(|c| c.theorem.as_str())
        .collect();
    for expected_thm in [
        "Decide.budgetAdmit",
        "Decide.booleanPairConsensus",
        "Verify.triageClassify",
        "Verify.lowConfidenceFailsClosed",
        "Verify.triagePairFailClosed",
        "Verify.freshnessAdmit",
    ] {
        assert!(
            theorem_names.contains(expected_thm),
            "missing expected theorem {expected_thm} in receipt claims"
        );
    }

    let freshness = check_receipt_freshness_on_disk(&receipt, &repo_root)
        .expect("freshness check against live repository must succeed");
    assert!(
        freshness.fresh,
        "freshly replayed receipt must be fresh on disk: {freshness:?}"
    );
    assert!(freshness.manifest_matches);
    assert!(freshness.verdict_proved);
    assert!(freshness.standard_axioms_only);
    assert!(freshness.negatives_passed);
    assert!(freshness.obligation_matches);
    assert!(freshness.all_inputs_match);
    assert!(freshness.drifted_files.is_empty());
    assert!(freshness.missing_files.is_empty());
}
