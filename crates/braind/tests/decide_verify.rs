//! Regression tests confirming `decide`/`verify` are removed from `brains`
//! MCP (redirected to standalone `braind-decide` and `braind-prove-rs`) while
//! local `braind decide` and `braind verify` CLI subcommands work with V2 and
//! host-user coordination.

use std::process::Command;
use std::sync::Arc;

use brain_embed::hash_embed::HashEmbedder;
use brain_store::BraindHome;
use brain_verify::{
    CheckEvidence, CheckKindCounts, CompileConfig, CoverageState, LlvmSymbolState, LoopFacts, Obs,
    RustIrReport, DEFAULT_AENEAS_PIN,
};
use braind::config::Config;
use braind::state::AppState;
use braind::tools::{dispatch, MCP_SERVER_INSTRUCTIONS};
use serde_json::{json, Value};

fn test_state() -> (tempfile::TempDir, Arc<AppState>) {
    let dir = tempfile::tempdir().unwrap();
    let embedder = Arc::new(HashEmbedder::new(64));
    let mut cfg = Config::default();
    cfg.origin.user = Some("tester".into());
    cfg.origin.host = Some("testhost".into());
    let state = AppState::open(BraindHome::new(dir.path()), cfg, embedder.clone(), embedder).unwrap();
    (dir, state)
}

fn sample_ir() -> RustIrReport {
    RustIrReport {
        schema: "brain-verify/rust-ir@1".into(),
        repo_root: "/tmp/sample".into(),
        package: "sample".into(),
        symbol: "sample::add".into(),
        compile_config: CompileConfig {
            profile: "dev".into(),
            target_triple: None,
            features: vec![],
            overflow_checks: true,
            opt_level_mir: "0".into(),
            opt_level_llvm: "2".into(),
            codegen_units: 1,
            rustc_version: Some("rustc 1.100.1".into()),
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
        fan_in_obs: Obs::Complete(2),
        checks: CheckEvidence {
            known_mir_and_attributed: CheckKindCounts::default(),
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
        pretty_llbc: "fn add(a: u32, b: u32) -> u32".into(),
        pretty_llbc_truncated: false,
        raw_llbc_bytes: 64,
        kani_harnesses: vec![],
        target_source_excerpt: None,
        crate_name: None,
        resolved_symbol: None,
        target_source_file: None,
        target_source_sha256: None,
        target_impl_digest: None,
    }
}

#[tokio::test]
async fn brains_mcp_refuses_removed_decide_and_verify_verbs_and_points_to_standalone_servers() {
    let (_dir, state) = test_state();
    assert!(MCP_SERVER_INSTRUCTIONS.contains("braind-decide"));
    assert!(MCP_SERVER_INSTRUCTIONS.contains("braind-prove-rs"));
    assert!(MCP_SERVER_INSTRUCTIONS.contains("VERIFY_RUBRIC_V2"));
    assert!(MCP_SERVER_INSTRUCTIONS.contains("profile.refactor_hint"));
    assert!(MCP_SERVER_INSTRUCTIONS.contains("receipt.proof_evidence_refs"));
    assert!(MCP_SERVER_INSTRUCTIONS.contains("lean4"));

    for removed in ["decide", "verify"] {
        let err = dispatch(&state, "s1", removed, json!({}))
            .await
            .expect_err("removed verb must refuse loudly");
        assert!(err.to_string().contains("unknown tool"), "{removed}: {err}");
    }
}

#[test]
fn braind_cli_decide_and_verify_v2_work_with_coord_and_fail_closed_trust_root() {
    let home = tempfile::tempdir().unwrap();
    let coord = tempfile::tempdir().unwrap();
    let untrusted = tempfile::tempdir().unwrap();
    let req_path = home.path().join("decide.json");
    let bundle_path = home.path().join("bundle.json");

    std::fs::write(
        &req_path,
        serde_json::to_string(&json!({
            "blocks": [{ "kind": "prose", "text": "check" }],
            "questions": {
                "q1": { "type": "boolean", "instructions": "Is this safe?" }
            }
        }))
        .unwrap(),
    )
    .unwrap();

    std::fs::write(
        &bundle_path,
        serde_json::to_string(&json!({
            "spec": {
                "intent": "Add two u32 values within u32::MAX without panicking.",
                "domain": { "kind": "restricted", "requires": ["a + b <= u32::MAX"] },
                "ensures": ["result == a + b"],
                "panic_policy": { "kind": "no_panic" },
                "intended_payoffs": [],
                "guarantees": { "totality_no_panic": true }
            },
            "ir": sample_ir(),
            "caller_context_present": false,
            "mut_rec_contract": false,
            "agent_questions": {}
        }))
        .unwrap(),
    )
    .unwrap();

    let bin = env!("CARGO_BIN_EXE_braind");

    // 1. braind decide --profile fixture
    let out = Command::new(bin)
        .env("BRAIND_HOME", home.path())
        .env("BRAIND_COORD_DIR", coord.path())
        .args(["decide", "--request", req_path.to_str().unwrap(), "--profile", "fixture"])
        .output()
        .unwrap();
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(v["answers"]["q1"].is_object());

    // 2. braind verify triage --profile fixture (V2)
    let out = Command::new(bin)
        .env("BRAIND_HOME", home.path())
        .env("BRAIND_COORD_DIR", coord.path())
        .args(["verify", "triage", "--bundle", bundle_path.to_str().unwrap(), "--profile", "fixture"])
        .output()
        .unwrap();
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["rubric_version"], "verify-rubric@2");
    assert_eq!(v["schema"], "brain-verify/triage-receipt@2");

    // 3. braind verify status
    let out = Command::new(bin)
        .env("BRAIND_HOME", home.path())
        .env("BRAIND_COORD_DIR", coord.path())
        .args(["verify", "status"])
        .output()
        .unwrap();
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let st: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(st["pin"].is_string());

    // 4. braind verify replay refuses untrusted repo_root pre-exec
    let out = Command::new(bin)
        .env("BRAIND_HOME", home.path())
        .env("BRAIND_COORD_DIR", coord.path())
        .args([
            "verify",
            "replay",
            "verify.toml",
            "--repo-root",
            untrusted.path().to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("trusted_repo_roots"), "{stderr}");

    // 5. CLI triage refuses caller-asserted precond_coverage (deny_unknown_fields on TriageInputV2)
    let bad_bundle = home.path().join("bad_bundle.json");
    std::fs::write(
        &bad_bundle,
        serde_json::to_string(&json!({
            "spec": {
                "intent": "Add two u32 values within u32::MAX without panicking.",
                "domain": { "kind": "restricted", "requires": ["a + b <= u32::MAX"] },
                "ensures": ["result == a + b"],
                "panic_policy": { "kind": "no_panic" },
                "intended_payoffs": [],
                "guarantees": { "totality_no_panic": true }
            },
            "ir": sample_ir(),
            "precond_coverage": { "div_by_zero": "all_sites_verified" },
            "caller_context_present": false,
            "mut_rec_contract": false,
            "agent_questions": {}
        }))
        .unwrap(),
    )
    .unwrap();
    let out = Command::new(bin)
        .env("BRAIND_HOME", home.path())
        .env("BRAIND_COORD_DIR", coord.path())
        .args([
            "verify",
            "triage",
            "--bundle",
            bad_bundle.to_str().unwrap(),
            "--profile",
            "fixture",
        ])
        .output()
        .unwrap();
    assert!(!out.status.success(), "CLI must refuse caller-asserted precond_coverage");
    let bad_stderr = String::from_utf8_lossy(&out.stderr);
    assert!(bad_stderr.contains("unknown field"), "{bad_stderr}");
}
