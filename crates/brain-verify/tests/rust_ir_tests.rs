use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::Arc;

use brain_decide::{DecisionAnswer, DecisionQuestion, FixtureProvider};
use brain_verify::{
    build_rubric_v2_request, classify_contract_status, compute_llbc_target_provenance,
    discover_kani_harnesses_checked, ContractStatus,
    execute_trusted_repo_tool, has_any_check, inspect_rust_ir, resolve_contained_cargo_package,
    resolve_user_tool, triage_v2, CoverageState, DomainSpec, IncompleteReason, LlvmSymbolState,
    Obs, ObligationOrigin, PanicKind, PanicPolicy, ProofGoalSpec, ProveRsConfig, RustIrOptions,
    TargetGuarantees, TriageBundleV2, VerifyError,
};
use tempfile::tempdir;

fn make_fixture_crate(root: &Path, lib_rs: &str) {
    fs::write(
        root.join("Cargo.toml"),
        r#"[package]
name = "ir_fixture"
version = "0.1.0"
edition = "2021"
"#,
    )
    .unwrap();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/lib.rs"), lib_rs).unwrap();
}

#[test]
fn untrusted_repo_refused_pre_exec_and_secret_env_scrubbed() {
    let untrusted = tempdir().unwrap();
    let trusted = tempdir().unwrap();
    let cfg = ProveRsConfig {
        trusted_repo_roots: vec![trusted.path().to_path_buf()],
        ..Default::default()
    };
    let err = execute_trusted_repo_tool(
        untrusted.path(),
        &cfg,
        Path::new("sh"),
        &["-c".into(), "touch SHOULD_NOT_EXIST".into()],
        untrusted.path(),
        &[],
        5,
        4096,
        "test-untrusted",
    )
    .unwrap_err();
    assert!(matches!(err, VerifyError::UntrustedRepoRoot(_)));
    assert!(!untrusted.path().join("SHOULD_NOT_EXIST").exists());

    std::env::set_var("GEMINI_API_KEY", "dummy-never-leak-gem");
    std::env::set_var("OPENAI_API_KEY", "dummy-never-leak-oai");
    std::env::set_var("BRAIND_TOKEN", "dummy-never-leak-tok");
    let out = execute_trusted_repo_tool(
        trusted.path(),
        &cfg,
        Path::new("env"),
        &[],
        trusted.path(),
        &[],
        5,
        65536,
        "test-env-scrub",
    )
    .unwrap();
    assert!(out.success);
    assert!(!out.stdout.contains("GEMINI_API_KEY"));
    assert!(!out.stdout.contains("OPENAI_API_KEY"));
    assert!(!out.stdout.contains("BRAIND_TOKEN"));
}

#[test]
fn rust_ir_distinguishes_supported_blocked_countdown_avg_prefix_and_skipped_pass_c() {
    let dir = tempdir().unwrap();
    let lib_rs = r#"
#[inline(never)]
pub fn elided_div(x: u32) -> u32 {
    x / 2
}

#[inline(never)]
pub fn surviving_div(x: u32, y: u32) -> u32 {
    x / y
}

#[inline(never)]
pub fn unrelated_caller() {
    panic!("caller panic should not be attributed to target");
}

pub fn avg_prefix(xs: &[u32]) -> u32 {
    if xs.is_empty() { return 0; }
    let mut sum = 0u32;
    let mut i = 0usize;
    while i < xs.len() {
        sum += xs[i];
        i += 1;
    }
    sum / (xs.len() as u32)
}

#[inline(never)]
pub fn countdown(mut n: u32) -> u32 {
    while n > 0 {
        n -= 1;
    }
    n
}

pub fn safe_wrapper_around_unsafe(s: &[u32]) -> u32 {
    unsafe { *s.get_unchecked(0) }
}
"#;
    make_fixture_crate(dir.path(), lib_rs);
    let cfg = ProveRsConfig {
        trusted_repo_roots: vec![dir.path().to_path_buf()],
        default_ir_timeout_secs: 90,
        ..Default::default()
    };

    // 1. Safe wrapper calling get_unchecked MUST be Blocked (catching aeneas -borrow-check trap!).
    let unsafe_rep = inspect_rust_ir(
        dir.path(),
        "safe_wrapper_around_unsafe",
        &RustIrOptions {
            run_clippy: false,
            run_pass_c: false,
            ..Default::default()
        },
        &cfg,
    )
    .unwrap();
    assert_eq!(unsafe_rep.coverage, CoverageState::Blocked, "reasons: {:?}", unsafe_rep.coverage_reasons);
    assert!(!unsafe_rep.checks.opt_elision_complete);
    assert!(unsafe_rep.checks.incomplete_reasons.contains(&IncompleteReason::PassCSkipped));

    // 2. surviving_div: SupportedConfirmed, MIR + surviving LLVM div check, unrelated caller panic separate.
    let surv_rep = inspect_rust_ir(
        dir.path(),
        "surviving_div",
        &RustIrOptions {
            run_clippy: false,
            run_pass_c: true,
            ..Default::default()
        },
        &cfg,
    )
    .unwrap();
    assert_eq!(surv_rep.coverage, CoverageState::SupportedConfirmed, "reasons: {:?}", surv_rep.coverage_reasons);
    assert!(surv_rep.checks.mir_complete);
    assert!(surv_rep.checks.known_mir_and_attributed.div_by_zero >= 1);
    assert!(surv_rep.checks.opt_elision_complete);
    assert!(surv_rep.checks.surviving_opt_checks.div_by_zero >= 1);
    assert!(surv_rep.checks.unattributed_caller_panics >= 1);
    assert!(surv_rep.pretty_llbc.len() <= brain_verify::MAX_PRETTY_LLBC_BYTES);

    // 3. countdown: retains MIR overflow assert while emitted -O2 LLVM has 0 surviving panic calls!
    let cd_rep = inspect_rust_ir(
        dir.path(),
        "countdown",
        &RustIrOptions {
            run_clippy: false,
            run_pass_c: true,
            ..Default::default()
        },
        &cfg,
    )
    .unwrap();
    assert_eq!(cd_rep.coverage, CoverageState::SupportedConfirmed, "reasons: {:?}", cd_rep.coverage_reasons);
    assert!(cd_rep.checks.mir_complete);
    assert!(cd_rep.checks.known_mir_and_attributed.overflow >= 1);
    assert_eq!(cd_rep.checks.llvm_symbol_state, LlvmSymbolState::Emitted);
    assert!(cd_rep.checks.opt_elision_complete);
    assert!(!has_any_check(&cd_rep.checks.surviving_opt_checks));

    // 4. elided_div: constant divisor 2 elided at -O2.
    let el_rep = inspect_rust_ir(
        dir.path(),
        "elided_div",
        &RustIrOptions {
            run_clippy: false,
            run_pass_c: true,
            ..Default::default()
        },
        &cfg,
    )
    .unwrap();
    assert_eq!(el_rep.coverage, CoverageState::SupportedConfirmed, "reasons: {:?}", el_rep.coverage_reasons);
    assert_eq!(el_rep.checks.surviving_opt_checks.div_by_zero, 0);

    // 5. avg_prefix: preserves MIR asserts even if standalone LLVM define vanished / inlined.
    let avg_rep = inspect_rust_ir(
        dir.path(),
        "avg_prefix",
        &RustIrOptions {
            run_clippy: false,
            run_pass_c: true,
            ..Default::default()
        },
        &cfg,
    )
    .unwrap();
    assert!(avg_rep.checks.mir_complete);
    assert!(has_any_check(&avg_rep.checks.known_mir_and_attributed));
}

#[test]
fn mir_parses_unwrap_expect_panic_fmt_and_signed_remainder_overflow() {
    let dir = tempdir().unwrap();
    let lib_rs = r#"
#[inline(never)]
pub fn f_unwrap(x: Option<u32>, r: Result<u32, u8>) -> u32 {
    x.unwrap().saturating_add(r.expect("bad"))
}

#[inline(never)]
pub fn f_panic(x: u32) -> u32 {
    if x == 0 { panic!("oops"); }
    x
}

#[inline(never)]
pub fn f_rem(a: i32, b: i32) -> i32 {
    a % b
}
"#;
    make_fixture_crate(dir.path(), lib_rs);
    let cfg = ProveRsConfig {
        trusted_repo_roots: vec![dir.path().to_path_buf()],
        default_ir_timeout_secs: 90,
        ..Default::default()
    };

    let rep_u = inspect_rust_ir(
        dir.path(),
        "f_unwrap",
        &RustIrOptions {
            run_clippy: false,
            run_pass_c: true,
            ..Default::default()
        },
        &cfg,
    )
    .unwrap();
    assert!(rep_u.checks.mir_complete);
    assert!(
        rep_u.checks.known_mir_and_attributed.unwrap_or_expect >= 2,
        "expected unwrap+expect counts >= 2, got {:?}",
        rep_u.checks.known_mir_and_attributed
    );

    let rep_p = inspect_rust_ir(
        dir.path(),
        "f_panic",
        &RustIrOptions {
            run_clippy: false,
            run_pass_c: true,
            ..Default::default()
        },
        &cfg,
    )
    .unwrap();
    assert!(rep_p.checks.mir_complete);
    assert!(
        rep_p.checks.known_mir_and_attributed.explicit_panic >= 1,
        "expected explicit_panic >= 1, got {:?}",
        rep_p.checks.known_mir_and_attributed
    );

    let rep_r = inspect_rust_ir(
        dir.path(),
        "f_rem",
        &RustIrOptions {
            run_clippy: false,
            run_pass_c: true,
            ..Default::default()
        },
        &cfg,
    )
    .unwrap();
    assert!(rep_r.checks.mir_complete);
    assert!(
        rep_r.checks.known_mir_and_attributed.div_by_zero >= 1
            && rep_r.checks.known_mir_and_attributed.overflow >= 1,
        "expected BOTH div_by_zero and overflow for signed rem, got {:?}",
        rep_r.checks.known_mir_and_attributed
    );
}

#[tokio::test]
async fn mir_structural_callee_classification_and_mixed_policy_obligations() {
    let dir = tempdir().unwrap();
    make_fixture_crate(
        dir.path(),
        r#"
pub struct Overflow;
#[inline(never)]
pub fn u_ovf(x: Option<Overflow>) -> Overflow {
    x.unwrap()
}
#[inline(never)]
pub fn a_ovf(overflow: bool) {
    assert!(!overflow);
}
#[inline(never)]
pub fn p_any(x: u32) {
    std::panic::panic_any(x);
}
#[inline(never)]
pub fn u_tuple(x: Option<(u32, u32)>) -> (u32, u32) {
    x.unwrap()
}
#[inline(never)]
pub fn e_unit(r: Result<(), u32>) {
    r.expect("unit err");
}
#[inline(never)]
pub fn u_fnptr(x: Option<fn(u32) -> u32>) -> fn(u32) -> u32 {
    x.unwrap()
}
#[inline(never)]
pub fn u_fnptr_tuple(x: Option<fn() -> (u32, u32)>) -> fn() -> (u32, u32) {
    x.unwrap()
}
#[inline(never)]
pub fn e_fnptr_unit(r: Result<fn() -> (), u32>) {
    r.expect("fnptr unit err");
}
"#,
    );
    let cfg = ProveRsConfig {
        trusted_repo_roots: vec![dir.path().to_path_buf()],
        default_ir_timeout_secs: 90,
        ..Default::default()
    };

    let rep_u = inspect_rust_ir(
        dir.path(),
        "u_ovf",
        &RustIrOptions {
            run_clippy: false,
            run_pass_c: true,
            ..Default::default()
        },
        &cfg,
    )
    .unwrap();
    assert!(rep_u.checks.mir_complete);
    assert_eq!(rep_u.checks.known_mir_and_attributed.unwrap_or_expect, 1);
    assert_eq!(rep_u.checks.known_mir_and_attributed.overflow, 0);

    let rep_a = inspect_rust_ir(
        dir.path(),
        "a_ovf",
        &RustIrOptions {
            run_clippy: false,
            run_pass_c: true,
            ..Default::default()
        },
        &cfg,
    )
    .unwrap();
    assert!(rep_a.checks.mir_complete);
    assert_eq!(rep_a.checks.known_mir_and_attributed.explicit_panic, 1);
    assert_eq!(rep_a.checks.known_mir_and_attributed.overflow, 0);

    let rep_p = inspect_rust_ir(
        dir.path(),
        "p_any",
        &RustIrOptions {
            run_clippy: false,
            run_pass_c: true,
            ..Default::default()
        },
        &cfg,
    )
    .unwrap();
    assert!(rep_p.checks.mir_complete);
    assert_eq!(rep_p.checks.known_mir_and_attributed.explicit_panic, 1);

    // Tuple, unit, and fn-pointer generic args (including `->` returning tuple/unit) contain `(` and `->` inside `<...>`;
    // all must classify as unwrap_or_expect.
    let mut generic_reports = Vec::new();
    for sym in ["u_tuple", "e_unit", "u_fnptr", "u_fnptr_tuple", "e_fnptr_unit"] {
        let r = inspect_rust_ir(
            dir.path(),
            sym,
            &RustIrOptions {
                run_clippy: false,
                run_pass_c: true,
                ..Default::default()
            },
            &cfg,
        )
        .unwrap();
        assert!(r.checks.mir_complete, "{sym}: {r:?}");
        assert_eq!(r.checks.known_mir_and_attributed.unwrap_or_expect, 1, "{sym}: {:?}", r.checks);
        generic_reports.push(r);
    }

    let spec = ProofGoalSpec {
        intent: "Allow arithmetic overflow only; forbid unwrap and explicit panic".into(),
        domain: DomainSpec::Unrestricted,
        ensures: vec!["no unwrap or explicit panic".into()],
        panic_policy: PanicPolicy::AllowedPanics(vec![PanicKind::Overflow]),
        intended_payoffs: vec![],
        guarantees: TargetGuarantees::default(),
        model_wrapper: None,
    };
    let mut cases = vec![(rep_u, "obl:check_unwrap"), (rep_a, "obl:check_panic")];
    for r in generic_reports {
        cases.push((r, "obl:check_unwrap"));
    }
    for (ir, want_ob_id) in cases {
        let bundle = TriageBundleV2 {
            spec: spec.clone(),
            ir,
            precond_coverage: BTreeMap::new(),
            caller_context_present: false,
            caller_context: None,
            mut_rec_contract: false,
            agent_questions: BTreeMap::new(),
        };
        let (req, _) = build_rubric_v2_request(&bundle).unwrap();
        let mut answers = BTreeMap::new();
        for (qid, q) in &req.questions {
            if matches!(q, DecisionQuestion::Boolean { .. }) {
                answers.insert(
                    qid.clone(),
                    DecisionAnswer::Boolean {
                        probability: 0.2,
                        answer: false,
                        confidence: 0.8,
                    },
                );
            }
        }
        let prov = FixtureProvider::new("gemini");
        let _ = prov.record_for_request(&req, answers);
        let rec = triage_v2(vec![Arc::new(prov)], &bundle).await.unwrap();
        assert!(
            rec.obligations
                .iter()
                .any(|o| o.id == want_ob_id && o.origin == ObligationOrigin::Mandatory),
            "expected mandatory {want_ob_id}, got {:?}",
            rec.obligations
        );
    }
}

#[test]
fn cargo_containment_blocks_nested_ancestor_sibling_and_symlink_escapes() {
    let ws = tempdir().unwrap();
    let outside = tempdir().unwrap();
    fs::write(
        ws.path().join("Cargo.toml"),
        "[workspace]\nmembers = [\"a\", \"b\"]\nresolver = \"2\"\n",
    )
    .unwrap();
    for m in ["a", "b"] {
        fs::create_dir_all(ws.path().join(m).join("src")).unwrap();
        fs::write(
            ws.path().join(m).join("Cargo.toml"),
            format!("[package]\nname = \"pkg_{m}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
        )
        .unwrap();
        fs::write(ws.path().join(m).join("src/lib.rs"), "pub fn f() -> u32 { 1 }\n").unwrap();
    }
    // Nested src/ dir without Cargo.toml must refuse before Cargo ancestor discovery.
    let cfg_a = ProveRsConfig {
        trusted_repo_roots: vec![ws.path().join("a").canonicalize().unwrap()],
        ..Default::default()
    };
    let e_nested = resolve_contained_cargo_package(
        &ws.path().join("a/src").canonicalize().unwrap(),
        &cfg_a,
        None,
        None,
        &[],
        30,
    )
    .unwrap_err();
    assert!(matches!(e_nested, VerifyError::UntrustedRepoRoot(_)), "{e_nested:?}");

    // Member `a` belongs to untrusted ancestor workspace `ws`.
    let e_anc = resolve_contained_cargo_package(
        &ws.path().join("a").canonicalize().unwrap(),
        &cfg_a,
        None,
        None,
        &[],
        30,
    )
    .unwrap_err();
    assert!(matches!(e_anc, VerifyError::UntrustedRepoRoot(_)), "{e_anc:?}");

    // Symlinked Cargo.toml escaping outside trusted root is rejected.
    fs::write(
        outside.path().join("Cargo.toml"),
        "[package]\nname = \"esc\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    let sym_dir = tempdir().unwrap();
    std::os::unix::fs::symlink(outside.path().join("Cargo.toml"), sym_dir.path().join("Cargo.toml"))
        .unwrap();
    let cfg_sym = ProveRsConfig {
        trusted_repo_roots: vec![sym_dir.path().canonicalize().unwrap()],
        ..Default::default()
    };
    let e_sym = resolve_contained_cargo_package(
        &sym_dir.path().canonicalize().unwrap(),
        &cfg_sym,
        None,
        None,
        &[],
        30,
    )
    .unwrap_err();
    assert!(matches!(e_sym, VerifyError::UntrustedRepoRoot(_)), "{e_sym:?}");
}

#[test]
fn disambiguates_modules_targets_and_reports_honest_fan_in() {
    let dir = tempdir().unwrap();
    make_fixture_crate(
        dir.path(),
        r#"
pub mod a {
    /// # Panics
    /// Panics if index is out of range.
    #[inline(never)]
    pub fn calc(x: u32) -> u32 {
        let arr = [1u32, 2u32];
        let idx = (x & 1) as usize;
        (x / 2) + arr[idx]
    }
}
pub mod b {
    /// # Safety
    /// Caller must ensure filesystem metadata access is permitted.
    #[inline(never)]
    pub fn calc(x: u32, y: u32) -> u32 {
        let _ = std::fs::metadata(".");
        x / y
    }
}
pub mod sub {
    #[inline(never)]
    pub fn unique_in_sub(x: u32) -> u32 { 100 / x }
}
#[inline(never)]
pub fn helper(x: u32) -> u32 { x.saturating_add(1) }
pub fn c1(x: u32) -> u32 { helper(x) }
pub fn c2(x: u32) -> u32 { helper(x.saturating_add(2)) }
pub fn c3(x: u32) -> u32 { helper(x.saturating_add(3)) }
"#,
    );
    fs::write(
        dir.path().join("src/main.rs"),
        "#[inline(never)]\npub fn only_in_bin(x: u32) -> u32 { x.saturating_add(7) }\nfn main() { let _ = only_in_bin(1); }\n",
    )
    .unwrap();
    let cfg = ProveRsConfig {
        trusted_repo_roots: vec![dir.path().to_path_buf()],
        default_ir_timeout_secs: 90,
        ..Default::default()
    };

    // Qualified a::calc vs b::calc are isolated across MIR, LLVM, source, docs, I/O, and Clippy.
    let rep_a = inspect_rust_ir(
        dir.path(),
        "a::calc",
        &RustIrOptions {
            run_clippy: true,
            run_pass_c: true,
            ..Default::default()
        },
        &cfg,
    )
    .unwrap();
    assert_eq!(rep_a.checks.known_mir_and_attributed.div_by_zero, 1);
    assert_eq!(rep_a.checks.surviving_opt_checks.div_by_zero, 0);
    assert!(rep_a.has_panics_doc);
    assert!(!rep_a.has_safety_doc);
    assert!(!rep_a.has_io_or_async);
    let exc_a = rep_a.target_source_excerpt.as_deref().unwrap_or("");
    assert!(exc_a.contains("# Panics") && !exc_a.contains("# Safety"), "{exc_a}");
    assert!(
        rep_a.clippy_hazards.iter().any(|h| h.lint == "clippy::indexing_slicing"),
        "expected indexing_slicing on a::calc, got {:?}",
        rep_a.clippy_hazards
    );
    assert_eq!(rep_a.target_source_file.as_deref(), Some("src/lib.rs"));
    assert!(rep_a.target_source_sha256.as_ref().is_some_and(|s| s.len() == 64));

    let rep_b = inspect_rust_ir(
        dir.path(),
        "b::calc",
        &RustIrOptions {
            run_clippy: true,
            run_pass_c: true,
            ..Default::default()
        },
        &cfg,
    )
    .unwrap();
    assert_eq!(rep_b.checks.known_mir_and_attributed.div_by_zero, 1);
    assert!(rep_b.checks.surviving_opt_checks.div_by_zero >= 1);
    assert!(rep_b.has_safety_doc);
    assert!(!rep_b.has_panics_doc);
    assert!(rep_b.has_io_or_async);
    let exc_b = rep_b.target_source_excerpt.as_deref().unwrap_or("");
    assert!(exc_b.contains("# Safety") && !exc_b.contains("# Panics"), "{exc_b}");
    assert!(
        !rep_b.clippy_hazards.iter().any(|h| h.lint == "clippy::indexing_slicing"),
        "b::calc must not inherit a::calc indexing hazard: {:?}",
        rep_b.clippy_hazards
    );

    // Trimmed free-function MIR header matches only when LLBC confirms the qualified symbol.
    let rep_trimmed = inspect_rust_ir(
        dir.path(),
        "sub::unique_in_sub",
        &RustIrOptions {
            run_clippy: false,
            run_pass_c: true,
            ..Default::default()
        },
        &cfg,
    )
    .unwrap();
    assert_eq!(rep_trimmed.coverage, CoverageState::SupportedConfirmed);
    assert!(rep_trimmed.checks.mir_complete);
    assert_eq!(rep_trimmed.checks.known_mir_and_attributed.div_by_zero, 1);
    assert!(rep_trimmed.checks.opt_elision_complete);

    let rep_wrong_mod = inspect_rust_ir(
        dir.path(),
        "b::unique_in_sub",
        &RustIrOptions {
            run_clippy: false,
            run_pass_c: true,
            ..Default::default()
        },
        &cfg,
    )
    .unwrap();
    assert_eq!(rep_wrong_mod.coverage, CoverageState::Unknown);
    assert!(!rep_wrong_mod.checks.mir_complete);

    // Explicit --bin target works consistently across Pass B and Pass C.
    let rep_bin = inspect_rust_ir(
        dir.path(),
        "only_in_bin",
        &RustIrOptions {
            run_clippy: false,
            run_pass_c: true,
            crate_lib_or_bin: Some("ir_fixture".into()),
            ..Default::default()
        },
        &cfg,
    )
    .unwrap();
    assert_eq!(rep_bin.coverage, CoverageState::SupportedConfirmed);
    assert!(rep_bin.checks.mir_complete);

    // Honest fan-in: Pass B alone returns Incomplete(TargetSliceOnly). Pass C counts
    // the three callers, as a lower bound because `helper` is public.
    let rep_slice = inspect_rust_ir(
        dir.path(),
        "helper",
        &RustIrOptions {
            run_clippy: false,
            run_pass_c: false,
            ..Default::default()
        },
        &cfg,
    )
    .unwrap();
    assert_eq!(
        rep_slice.fan_in_obs,
        Obs::Incomplete {
            reason: IncompleteReason::TargetSliceOnly
        }
    );
    let rep_full = inspect_rust_ir(
        dir.path(),
        "helper",
        &RustIrOptions {
            run_clippy: false,
            run_pass_c: true,
            ..Default::default()
        },
        &cfg,
    )
    .unwrap();
    assert_eq!(
        rep_full.fan_in_obs,
        Obs::Incomplete {
            reason: IncompleteReason::UncountedCallersPossible { lower_bound: 3 }
        }
    );
}

/// A test whose tool is missing fails, so it is never reported as passed
/// without having run; `BRAIND_ALLOW_MISSING_TEST_TOOLS=1` accepts the gap and
/// skips it instead.
fn require_tool(name: &str) -> bool {
    let found = resolve_user_tool(name).is_file();
    if !found {
        assert!(
            std::env::var_os("BRAIND_ALLOW_MISSING_TEST_TOOLS").is_some(),
            "this test needs {name}; set BRAIND_ALLOW_MISSING_TEST_TOOLS=1 to skip it"
        );
        eprintln!("SKIPPED: needs {name}");
    }
    found
}

#[test]
fn kani_list_discovers_known_harness_without_dirtying_crate() {
    if !require_tool("cargo-kani") {
        return;
    }
    let dir = tempdir().unwrap();
    make_fixture_crate(
        dir.path(),
        "pub fn add1(x: u8) -> u8 { x.saturating_add(1) }\n#[cfg(kani)]\n#[kani::proof]\nfn proof_demo() { let x: u8 = kani::any(); assert!(add1(x) >= x); }\n",
    );
    let canon = dir.path().canonicalize().unwrap();
    let cfg = ProveRsConfig {
        trusted_repo_roots: vec![canon.clone()],
        default_ir_timeout_secs: 90,
        ..Default::default()
    };
    let harnesses = discover_kani_harnesses_checked(&canon, &cfg, &canon, &[], 90).unwrap();
    assert_eq!(harnesses, vec!["proof_demo"]);
    assert!(
        !canon.join("kani-list.json").exists(),
        "kani list must not pollute repository directory"
    );
    assert!(
        !canon.join("target").exists(),
        "kani list must use scratch CARGO_TARGET_DIR"
    );
}

#[test]
fn qualified_and_unqualified_feature_selectors_resolve_identically() {
    let dir = tempdir().unwrap();
    fs::create_dir_all(dir.path().join("src")).unwrap();
    fs::write(
        dir.path().join("Cargo.toml"),
        "[package]\nname = \"feat_sel\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[features]\nextra = []\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("src/lib.rs"),
        "#[cfg(feature = \"extra\")]\n#[inline(never)]\npub fn f(x: u32) -> u32 { x.saturating_add(2) }\n#[cfg(not(feature = \"extra\"))]\n#[inline(never)]\npub fn f(x: u32) -> u32 { x.saturating_add(1) }\n",
    )
    .unwrap();
    let cfg = ProveRsConfig {
        trusted_repo_roots: vec![dir.path().to_path_buf()],
        default_ir_timeout_secs: 90,
        ..Default::default()
    };
    let r_plain = inspect_rust_ir(
        dir.path(),
        "f",
        &RustIrOptions {
            features: vec!["extra".into()],
            run_clippy: false,
            run_pass_c: false,
            ..Default::default()
        },
        &cfg,
    )
    .unwrap();
    let r_qual = inspect_rust_ir(
        dir.path(),
        "f",
        &RustIrOptions {
            features: vec!["feat_sel/extra".into()],
            run_clippy: false,
            run_pass_c: false,
            ..Default::default()
        },
        &cfg,
    )
    .unwrap();
    assert!(r_plain.compile_config.effective_features_known);
    assert!(r_qual.compile_config.effective_features_known);
    assert_eq!(r_plain.compile_config.effective_features, vec!["extra"]);
    assert_eq!(
        r_plain.compile_config.effective_features,
        r_qual.compile_config.effective_features
    );
}

#[test]
fn mir_strings_do_not_close_body_or_fabricate_callers() {
    let dir = tempdir().unwrap();
    make_fixture_crate(
        dir.path(),
        r#"
#[inline(never)]
pub fn probe(x: Option<u32>) -> u32 {
    let _s = "}";
    x.unwrap()
}
#[inline(never)]
pub fn fake_caller() -> &'static str {
    "probe("
}
#[inline(never)]
pub fn real_caller(x: Option<u32>) -> u32 {
    probe(x)
}
"#,
    );
    let cfg = ProveRsConfig {
        trusted_repo_roots: vec![dir.path().to_path_buf()],
        default_ir_timeout_secs: 90,
        ..Default::default()
    };
    let rep = inspect_rust_ir(
        dir.path(),
        "probe",
        &RustIrOptions {
            run_clippy: false,
            run_pass_c: true,
            ..Default::default()
        },
        &cfg,
    )
    .unwrap();
    assert!(rep.checks.mir_complete, "{rep:?}");
    assert_eq!(rep.checks.known_mir_and_attributed.unwrap_or_expect, 1);
    assert_eq!(
        rep.fan_in_obs,
        Obs::Incomplete {
            reason: IncompleteReason::UncountedCallersPossible { lower_bound: 1 }
        }
    );
}

#[test]
fn renamed_lib_and_differently_named_bin_use_target_crate_ident() {
    let dir = tempdir().unwrap();
    fs::create_dir_all(dir.path().join("src")).unwrap();
    fs::write(
        dir.path().join("Cargo.toml"),
        r#"[package]
name = "outer-pkg"
version = "0.1.0"
edition = "2021"

[lib]
name = "renamed_lib"
path = "src/lib.rs"

[[bin]]
name = "alt-tool"
path = "src/main.rs"
"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("src/lib.rs"),
        "pub mod inner {\n    #[inline(never)]\n    pub fn lib_fn(x: u32) -> u32 { x.saturating_add(3) }\n}\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("src/main.rs"),
        "#[inline(never)]\npub fn bin_fn(x: u32) -> u32 { x.saturating_add(9) }\nfn main() { let _ = std::hint::black_box(bin_fn(std::hint::black_box(1))); }\n",
    )
    .unwrap();
    let cfg = ProveRsConfig {
        trusted_repo_roots: vec![dir.path().to_path_buf()],
        default_ir_timeout_secs: 90,
        ..Default::default()
    };
    let rep_lib = inspect_rust_ir(
        dir.path(),
        "inner::lib_fn",
        &RustIrOptions {
            run_clippy: false,
            run_pass_c: true,
            crate_lib_or_bin: Some("lib".into()),
            ..Default::default()
        },
        &cfg,
    )
    .unwrap();
    assert_eq!(rep_lib.coverage, CoverageState::SupportedConfirmed);
    assert_eq!(rep_lib.crate_name.as_deref(), Some("renamed_lib"));
    assert_eq!(rep_lib.resolved_symbol.as_deref(), Some("renamed_lib::inner::lib_fn"));
    assert!(rep_lib.checks.mir_complete);
    assert!(rep_lib.checks.opt_elision_complete);

    let rep_bin = inspect_rust_ir(
        dir.path(),
        "bin_fn",
        &RustIrOptions {
            run_clippy: false,
            run_pass_c: true,
            crate_lib_or_bin: Some("alt-tool".into()),
            ..Default::default()
        },
        &cfg,
    )
    .unwrap();
    assert_eq!(rep_bin.coverage, CoverageState::SupportedConfirmed);
    assert_eq!(rep_bin.crate_name.as_deref(), Some("alt_tool"));
    assert_eq!(rep_bin.resolved_symbol.as_deref(), Some("alt_tool::bin_fn"));
    assert!(rep_bin.checks.mir_complete);
    assert!(rep_bin.checks.opt_elision_complete);
}

#[test]
fn llbc_provenance_matches_across_deduplicated_adt_order() {
    let dir = tempdir().unwrap();
    make_fixture_crate(
        dir.path(),
        r#"
pub struct MyStruct { pub x: u32 }
#[inline(never)]
pub fn first_fn(o: MyStruct) -> u32 { o.x }
#[inline(never)]
pub fn second_fn(o: MyStruct) -> u32 { o.x.saturating_add(1) }
"#,
    );
    let canon = dir.path().canonicalize().unwrap();
    let cfg = ProveRsConfig {
        trusted_repo_roots: vec![canon.clone()],
        default_ir_timeout_secs: 90,
        ..Default::default()
    };
    let ir = inspect_rust_ir(
        &canon,
        "second_fn",
        &RustIrOptions {
            run_clippy: false,
            run_pass_c: false,
            ..Default::default()
        },
        &cfg,
    )
    .unwrap();
    assert!(ir.target_impl_digest.is_some());

    // Full-crate extraction visits first_fn before second_fn so MyStruct is Deduplicated in second_fn.
    let charon_bin = resolve_user_tool("charon");
    let scratch = tempdir().unwrap();
    let llbc_path = scratch.path().join("ir_fixture.llbc");
    let charon_out = execute_trusted_repo_tool(
        &canon,
        &cfg,
        &charon_bin,
        &[
            "rustc".into(),
            "--preset=aeneas".into(),
            "--sysroot".into(),
            "default".into(),
            "--dest-file".into(),
            llbc_path.display().to_string(),
            "--".into(),
            "--crate-type=lib".into(),
            "--crate-name=ir_fixture".into(),
            "--edition=2021".into(),
            canon.join("src/lib.rs").display().to_string(),
        ],
        &canon,
        &[],
        90,
        16 * 1024 * 1024,
        "charon rustc full crate",
    )
    .unwrap();
    assert!(charon_out.success, "{}", charon_out.stderr);
    let llbc_json: serde_json::Value =
        serde_json::from_slice(&fs::read(&llbc_path).unwrap()).unwrap();
    let pp = execute_trusted_repo_tool(
        &canon,
        &cfg,
        &charon_bin,
        &[
            "pretty-print".into(),
            "--include-safety".into(),
            "--hide-storage-statements".into(),
            llbc_path.display().to_string(),
        ],
        scratch.path(),
        &[],
        30,
        16 * 1024 * 1024,
        "charon pretty-print full crate",
    )
    .unwrap();
    assert!(pp.success, "{}", pp.stderr);

    let full_prov = compute_llbc_target_provenance(
        &llbc_json,
        &pp.stdout,
        &canon,
        &canon,
        "ir_fixture",
        "second_fn",
    )
    .unwrap();
    assert_eq!(full_prov.decl_source_file, "src/lib.rs");
    assert_eq!(Some(full_prov.impl_digest), ir.target_impl_digest);
}

fn pass_c_report(dir: &Path, symbol: &str) -> brain_verify::RustIrReport {
    let cfg = ProveRsConfig {
        trusted_repo_roots: vec![dir.to_path_buf()],
        default_ir_timeout_secs: 90,
        ..Default::default()
    };
    inspect_rust_ir(
        dir,
        symbol,
        &RustIrOptions {
            run_clippy: false,
            run_pass_c: true,
            ..Default::default()
        },
        &cfg,
    )
    .unwrap()
}

#[test]
fn trait_method_and_function_pointer_calls_are_unresolved_dispatch() {
    let dir = tempdir().unwrap();
    make_fixture_crate(
        dir.path(),
        r#"
pub trait Shape {
    fn area(&self) -> u32;
}
#[inline(never)]
pub fn total<T: Shape>(a: &T) -> u32 {
    a.area()
}
#[inline(never)]
pub fn apply(f: fn(u32) -> u32, x: u32) -> u32 {
    f(x)
}
"#,
    );

    for symbol in ["total", "apply"] {
        let rep = pass_c_report(dir.path(), symbol);
        assert!(
            rep.checks
                .incomplete_reasons
                .contains(&IncompleteReason::UnresolvedDynamicCall),
            "{symbol}: {:?}",
            rep.checks.incomplete_reasons
        );
        assert!(!rep.checks.mir_complete, "{symbol}");
        assert_ne!(rep.coverage, CoverageState::SupportedConfirmed, "{symbol}");
    }
    assert!(pass_c_report(dir.path(), "apply").has_dyn_dispatch);
}

fn no_panic_status(rep: &brain_verify::RustIrReport) -> ContractStatus {
    classify_contract_status(
        &DomainSpec::Unrestricted,
        &PanicPolicy::NoPanic,
        &rep.checks,
        &BTreeMap::new(),
    )
    .0
}

#[test]
fn indexing_and_range_slicing_calls_are_bounds_sites() {
    let dir = tempdir().unwrap();
    make_fixture_crate(
        dir.path(),
        r#"
#[inline(never)]
pub fn nth(v: &Vec<u32>, i: usize) -> u32 {
    v[i]
}
#[inline(never)]
pub fn set_nth(v: &mut Vec<u32>, i: usize) {
    v[i] = 1
}
#[inline(never)]
pub fn mid(v: &Vec<u32>, a: usize, b: usize) -> &[u32] {
    &v[a..b]
}
#[inline(never)]
pub fn mid_bytes(s: &[u8], a: usize, b: usize) -> &[u8] {
    &s[a..b]
}
"#,
    );
    for symbol in ["nth", "set_nth", "mid", "mid_bytes"] {
        let rep = pass_c_report(dir.path(), symbol);
        assert_eq!(
            rep.checks.known_mir_and_attributed.bounds, 1,
            "{symbol}: {:?}",
            rep.checks
        );
        assert!(rep.checks.mir_complete, "{symbol}: {:?}", rep.checks);
        assert_eq!(
            no_panic_status(&rep),
            ContractStatus::ImplOrContractObligation(PanicKind::Bounds),
            "{symbol}"
        );
    }
    let surviving = pass_c_report(dir.path(), "mid_bytes").checks.surviving_opt_checks;
    assert!(surviving.bounds >= 1, "{surviving:?}");
}

#[test]
fn callee_panics_are_walked_or_the_census_is_incomplete() {
    let dir = tempdir().unwrap();
    make_fixture_crate(
        dir.path(),
        r#"
#[inline(never)]
fn divide(x: u32, y: u32) -> u32 {
    x / y
}
#[inline(never)]
pub fn through_helper(x: u32, y: u32) -> u32 {
    divide(x, y)
}
pub struct Meter(pub u32);
impl Meter {
    #[inline(never)]
    pub fn per(&self, y: u32) -> u32 {
        self.0 / y
    }
}
#[inline(never)]
pub fn through_method(m: &Meter, y: u32) -> u32 {
    m.per(y)
}
pub struct Fuse;
impl Drop for Fuse {
    fn drop(&mut self) {
        panic!("blown");
    }
}
#[inline(never)]
pub fn through_drop(_fuse: Fuse) {}
#[inline(never)]
pub fn through_std(v: &mut [u32], w: &[u32]) {
    v.copy_from_slice(w)
}
#[inline(never)]
pub fn total_std(x: Option<u32>, s: &[u32]) -> usize {
    let mut n = x.unwrap_or(0).saturating_add(1) as usize;
    for e in s.iter() {
        n = n.saturating_add(*e as usize);
    }
    for i in 0..s.len() {
        n = n.wrapping_add(i);
    }
    n
}
"#,
    );

    let walked = pass_c_report(dir.path(), "through_helper");
    assert_eq!(
        walked.checks.known_mir_and_attributed.div_by_zero, 1,
        "{:?}",
        walked.checks
    );
    assert!(walked.checks.mir_complete, "{:?}", walked.checks);
    assert_eq!(
        no_panic_status(&walked),
        ContractStatus::ImplOrContractObligation(PanicKind::DivByZero)
    );

    for symbol in ["through_method", "through_drop", "through_std"] {
        let rep = pass_c_report(dir.path(), symbol);
        assert!(!rep.checks.mir_complete, "{symbol}: {:?}", rep.checks);
        assert!(
            rep.checks
                .incomplete_reasons
                .iter()
                .any(|r| matches!(r, IncompleteReason::UnanalyzedCallee { .. })),
            "{symbol}: {:?}",
            rep.checks
        );
        assert_ne!(
            no_panic_status(&rep),
            ContractStatus::NoObservedPanics,
            "{symbol}"
        );
    }

    let clean = pass_c_report(dir.path(), "total_std");
    assert!(clean.checks.mir_complete, "{:?}", clean.checks);
    assert_eq!(no_panic_status(&clean), ContractStatus::NoObservedPanics);
}

#[test]
fn a_panic_that_unwinds_through_a_cleanup_block_is_counted() {
    let dir = tempdir().unwrap();
    make_fixture_crate(
        dir.path(),
        r#"
#[inline(never)]
pub fn guarded(n: u32) -> usize {
    let v: Vec<u32> = Vec::new();
    if n > 3 {
        panic!("too large");
    }
    v.len()
}
"#,
    );
    let rep = pass_c_report(dir.path(), "guarded");
    assert_eq!(
        rep.checks.known_mir_and_attributed.explicit_panic, 1,
        "{:?}",
        rep.checks
    );
    assert!(rep.checks.mir_complete, "{:?}", rep.checks);
}

#[test]
fn backend_modeled_std_methods_do_not_block_coverage() {
    let dir = tempdir().unwrap();
    make_fixture_crate(
        dir.path(),
        r#"
#[inline(never)]
pub fn option_ops(x: Option<u32>) -> Result<u32, u32> {
    let mut y = x.map(Some).unwrap_or(None);
    if y.is_some() && !y.is_none() {
        return y.take().ok_or(0);
    }
    Ok(x.unwrap())
}
#[inline(never)]
pub fn result_ops(x: Result<u32, u32>, y: Result<u32, u32>) -> u32 {
    if x.is_ok() {
        x.map_err(Some).unwrap_or(0)
    } else {
        y.expect("present")
    }
}
#[inline(never)]
pub fn vec_ops(xs: &[u32]) -> usize {
    let mut v: Vec<u32> = Vec::with_capacity(xs.len());
    v.push(1);
    v.extend_from_slice(xs);
    v.insert(0, 2);
    v.resize(8, 0);
    let w: Vec<u32> = Vec::new();
    if v.is_empty() || w.is_empty() {
        return 0;
    }
    v.len()
}
#[inline(never)]
pub fn slice_ops(xs: &mut [u32], ys: &[u32]) -> Option<u32> {
    if ys.is_empty() || ys.contains(&0) {
        return None;
    }
    xs.swap(0, 1);
    xs.reverse();
    xs.fill(0);
    xs.copy_from_slice(ys);
    let (a, _) = ys.split_at(1);
    let copy = a.to_vec();
    ys.get(copy.len()).map(|y| *y)
}
#[inline(never)]
pub fn iter_ops(ys: &[u32]) -> u32 {
    let mut total = 0u32;
    for y in ys.iter() {
        total = total.wrapping_add(*y);
    }
    total
}
#[inline(never)]
pub fn range_ops(n: u32) -> u32 {
    let mut total = 0u32;
    for i in 0..n {
        total = total.wrapping_add(i);
    }
    total
}
#[inline(never)]
pub fn unmodeled(v: &mut Vec<u32>) {
    v.truncate(1)
}
"#,
    );
    for symbol in [
        "option_ops",
        "result_ops",
        "vec_ops",
        "slice_ops",
        "iter_ops",
        "range_ops",
    ] {
        let rep = pass_c_report(dir.path(), symbol);
        assert_eq!(
            rep.coverage,
            CoverageState::SupportedConfirmed,
            "{symbol}: {:?}",
            rep.coverage_reasons
        );
    }
    assert_eq!(
        pass_c_report(dir.path(), "unmodeled").coverage,
        CoverageState::Blocked
    );
}

#[test]
fn local_code_handed_to_std_methods_is_walked() {
    let dir = tempdir().unwrap();
    make_fixture_crate(
        dir.path(),
        r#"
fn peek(v: u32) -> u32 {
    let all = [v];
    unsafe { *all.get_unchecked(0) }
}
#[inline(never)]
pub fn unsafe_item(x: Option<u32>) -> Option<u32> {
    x.map(peek)
}
#[inline(never)]
pub fn unsafe_item_again(x: Option<u32>) -> Option<u32> {
    x.map(peek)
}
#[inline(never)]
pub fn dynamic_closure(x: Option<u32>, f: fn(u32) -> u32) -> Option<u32> {
    x.map(|v| f(v))
}
pub struct Sly(u32);
impl Clone for Sly {
    fn clone(&self) -> Self {
        Sly(peek(self.0))
    }
}
#[inline(never)]
pub fn unsafe_clone(v: &Vec<Sly>) -> Vec<Sly> {
    v.clone()
}
"#,
    );
    for symbol in ["unsafe_item", "unsafe_item_again", "unsafe_clone"] {
        let rep = pass_c_report(dir.path(), symbol);
        assert!(rep.has_unsafe_body, "{symbol}: {:?}", rep.coverage_reasons);
        assert_eq!(rep.coverage, CoverageState::Blocked, "{symbol}");
    }
    let rep = pass_c_report(dir.path(), "dynamic_closure");
    assert!(rep.has_dyn_dispatch, "{:?}", rep.coverage_reasons);
    assert_ne!(rep.coverage, CoverageState::SupportedConfirmed);
}

#[test]
fn types_with_interior_mutability_are_reported() {
    let dir = tempdir().unwrap();
    make_fixture_crate(
        dir.path(),
        r#"
use std::cell::{Cell, RefCell};
use std::sync::atomic::AtomicUsize;
pub struct Ledger {
    pub entries: RefCell<u32>,
}
pub struct Outer {
    pub inner: Vec<Ledger>,
}
pub struct Plain {
    pub total: u32,
}
#[inline(never)]
pub fn by_reference(c: &Cell<u32>) -> usize {
    let _ = c;
    1
}
#[inline(never)]
pub fn by_field(o: &Outer) -> usize {
    o.inner.len()
}
#[inline(never)]
pub fn local_only() -> usize {
    let hits: Option<AtomicUsize> = None;
    match hits {
        Some(_) => 1,
        None => 0,
    }
}
#[inline(never)]
pub fn plain(p: &Plain) -> u32 {
    p.total
}
"#,
    );
    for symbol in ["by_reference", "by_field", "local_only"] {
        let rep = pass_c_report(dir.path(), symbol);
        assert!(rep.has_interior_mut, "{symbol}: {:?}", rep.coverage_reasons);
        assert_ne!(rep.coverage, CoverageState::SupportedConfirmed, "{symbol}");
    }
    assert!(!pass_c_report(dir.path(), "plain").has_interior_mut);
}

#[test]
fn fan_in_is_complete_only_when_every_caller_is_a_counted_direct_call() {
    let dir = tempdir().unwrap();
    make_fixture_crate(
        dir.path(),
        r#"
fn private(x: u32) -> u32 { x.wrapping_add(1) }
pub(crate) fn crate_only(x: u32) -> u32 { x.wrapping_add(2) }
pub fn public(x: u32) -> u32 { x.wrapping_add(3) }
pub fn public_unused(x: u32) -> u32 { x.wrapping_add(4) }
fn passed_to_std(x: u32) -> u32 { x.wrapping_add(5) }
fn coerced(x: u32) -> u32 { x.wrapping_add(6) }
fn in_table(x: u32) -> u32 { x.wrapping_add(7) }
#[no_mangle]
extern "C" fn exported(x: u32) -> u32 { x.wrapping_add(8) }

pub static TABLE: [fn(u32) -> u32; 1] = [in_table];
pub fn one(x: u32) -> u32 {
    private(x) + crate_only(x) + public(x) + passed_to_std(x) + exported(x)
}
pub fn two(x: u32) -> u32 { private(x) }
pub fn hand_over(x: Option<u32>) -> Option<u32> { x.map(passed_to_std) }
pub fn pointer() -> fn(u32) -> u32 { coerced }
"#,
    );
    let at_least = |lower_bound| Obs::Incomplete {
        reason: IncompleteReason::UncountedCallersPossible { lower_bound },
    };
    for (symbol, expected) in [
        ("private", Obs::Complete(2)),
        ("crate_only", Obs::Complete(1)),
        ("public", at_least(1)),
        ("public_unused", at_least(0)),
        ("passed_to_std", at_least(1)),
        ("coerced", at_least(0)),
        ("in_table", at_least(0)),
        ("exported", at_least(1)),
    ] {
        let rep = pass_c_report(dir.path(), symbol);
        assert_eq!(rep.fan_in_obs, expected, "{symbol}: {rep:?}");
    }
}
