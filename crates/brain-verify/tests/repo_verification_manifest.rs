use std::collections::BTreeSet;
use std::path::Path;

use brain_verify::{
    check_receipt_freshness_on_disk, LocalReplay, ReplayOptions, PROOF_RECEIPT_SCHEMA,
    STANDARD_AXIOMS,
};

#[test]
fn replay_repo_verification_manifest_end_to_end() {
    let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let repo_root = crate_dir.join("../..");
    let manifest_path = crate_dir.join("../../verification/verify.toml");

    let cfg = brain_verify::ProveRsConfig {
        trusted_repo_roots: vec![repo_root.canonicalize().unwrap()],
        ..Default::default()
    };
    let coord = brain_decide::resolve_coord_dir(None).unwrap();
    let (receipt, profile) = LocalReplay {
        config: &cfg,
        config_path: &manifest_path,
        coord: &coord,
        jobs: None,
        memoize: false,
        refresh: false,
    }
    .run(&manifest_path, &repo_root, &ReplayOptions::default(), true)
    .expect("verification/verify.toml must replay cleanly");
    assert!(!profile.reused_receipt);
    assert_eq!(profile.cache, "disabled");
    assert_eq!((profile.diagnostic_hits, profile.translation_hits), (0, 0));
    eprintln!("{}", serde_json::json!(profile));

    assert_eq!(receipt.schema, PROOF_RECEIPT_SCHEMA);
    assert_eq!(receipt.manifest_path, "verification/verify.toml");
    assert_eq!(receipt.verdict, "proved");
    assert_eq!(receipt.claims.len(), 37);
    assert_eq!(receipt.verified_obligations.len(), 37);
    assert_eq!(receipt.negatives_declared, 25);
    assert_eq!(receipt.negatives_checked, 25);
    assert_eq!(receipt.negatives_passed, 25);

    for ax in &receipt.axioms_union {
        assert!(
            STANDARD_AXIOMS.contains(&ax.as_str()),
            "unexpected non-standard axiom in receipt: {ax}"
        );
    }

    let theorem_names: BTreeSet<&str> = receipt.claims.iter().map(|c| c.theorem.as_str()).collect();
    for expected_thm in [
        "Decide.budgetAdmit",
        "Decide.booleanPairConsensus",
        "Verify.hasAnyCheckIff",
        "Verify.triageEvalV2",
        "Verify.aeneasFitBounds",
        "Verify.checkElisionBounds",
        "Verify.haltingBounds",
        "Verify.kaniFitPrecedence",
        "Verify.poolSignalPairSpec",
        "Verify.obligationPrecedesSpec",
        "Verify.freshnessAdmit",
        "Verify.containsToken",
        "Verify.countTrue",
        "Verify.bytesEqual",
        "Verify.matchesAny",
        "Verify.matchesAll",
        "Verify.markerTables",
        "Verify.affirmativeShape",
        "Verify.classifyError",
        "Verify.acceptRecords",
        "Verify.scheduledRejection",
        "Verify.processGate",
        "Verify.blindSpot",
        "Verify.baselineClean",
        "Verify.workerLimit",
        "Verify.contiguousCommit",
        "Verify.nextRevision",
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

    // The committed spec baseline must be clean against the live manifest:
    // review hardening (H2) binds baseline freshness to this suite so a
    // stale committed baseline fails here, not silently in production.
    let baseline =
        brain_verify::load_baseline_file(&manifest_path.with_file_name("spec_baseline.json"))
            .expect("verification/spec_baseline.json must load");
    let drift = brain_verify::check_manifest_baseline(&repo_root, &baseline)
        .expect("baseline check against the live manifest must run");
    assert!(drift.clean, "committed spec baseline drifted: {drift:?}");
}
