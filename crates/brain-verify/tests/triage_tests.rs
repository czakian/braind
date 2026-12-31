use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use brain_decide::{
    DecisionAnswer, DecisionProvider, DecisionQuestion, DecisionRequest, DecisionResponse,
    FixtureProvider, ProviderCapabilities,
};
use brain_verify::{
    build_rubric_v2_request, classify_contract_status, compute_spec_sha256, eval_triage_v2,
    has_any_check_counts, obligation_precedes, pool_signal_pair, triage_v2, validate_spec,
    CheckEvidence, CheckKindCounts, CompileConfig, ContractStatus, Coverage, CoverageState,
    DomainSpec, IncompleteReason, KernelChecks, LlvmSymbolState, LoopFacts, ObligationOrigin, Obs,
    ObsLoops, ObsU32, PanicKind, PanicPolicy, PayoffKind, PrecondCoverage, ProofGoalSpec,
    QuestionAssessment, RustIrReport, ScoreOut, ScoreOutWire, Signal, TargetGuarantees,
    TriageBundleV2, TriageKernelInput, VerifyError, WrapperSpec, Q_MODEL_PRESERVES_SEMANTICS,
    Q_PAYOFF_CHECK_ELISION, Q_PAYOFF_RETRY_OR_BUDGET, Q_PAYOFF_UPSTREAM_INVARIANT,
    Q_SPEC_COVERS_DOC_PANICS, Q_SPEC_COVERS_DOC_SAFETY, Q_SPEC_COVERS_SURVIVING_CHECKS,
    TRIAGE_COMPARE_SCHEMA_V2, TRIAGE_RECEIPT_SCHEMA_V2, VERIFY_RUBRIC_V2,
};

struct NonZeroOutputProvider;

#[async_trait]
impl DecisionProvider for NonZeroOutputProvider {
    fn name(&self) -> &str {
        "local_compat"
    }
    fn model(&self) -> &str {
        "local-chat"
    }
    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            max_questions: 100,
            supports_images: false,
            supports_documents: false,
            zero_output_tokens: false,
        }
    }
    async fn decide(&self, _request: &DecisionRequest) -> brain_decide::Result<DecisionResponse> {
        panic!("must never be called when zero_output_tokens == false");
    }
}

fn base_compile_config() -> CompileConfig {
    CompileConfig {
        profile: "dev-probe".into(),
        target_triple: None,
        features: vec![],
        overflow_checks: true,
        opt_level_mir: "0".into(),
        opt_level_llvm: "2".into(),
        codegen_units: 1,
        rustc_version: Some("rustc 1.100.1".into()),
        charon_version: Some("charon".into()),
        aeneas_version: Some("aeneas".into()),
        aeneas_pin: "b89ab1e".into(),
        monomorphized_instance: None,
        effective_features: vec![],
        effective_features_known: false,
    }
}

fn base_ir() -> RustIrReport {
    RustIrReport {
        schema: "brain-verify/rust-ir@1".into(),
        repo_root: "/tmp/repo".into(),
        package: "demo".into(),
        symbol: "demo::target".into(),
        compile_config: base_compile_config(),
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
        fan_in_obs: Obs::Complete(1),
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
        pretty_llbc: "fn target() -> u32 { 0 }".into(),
        pretty_llbc_truncated: false,
        raw_llbc_bytes: 100,
        kani_harnesses: vec![],
        target_source_excerpt: Some("pub fn target() -> u32 { 0 }".into()),
        crate_name: None,
        resolved_symbol: None,
        target_source_file: None,
        target_source_sha256: None,
        target_impl_digest: None,
    }
}

fn base_spec() -> ProofGoalSpec {
    ProofGoalSpec {
        intent: "Compute safe bounded result".into(),
        domain: DomainSpec::Unrestricted,
        ensures: vec!["result <= 100".into()],
        panic_policy: PanicPolicy::NoPanic,
        intended_payoffs: vec![PayoffKind::Safety],
        guarantees: TargetGuarantees::default(),
        model_wrapper: None,
    }
}

fn fixture_with_probs(
    name: &str,
    req: &DecisionRequest,
    default_p: f64,
    overrides: &[(&str, f64)],
) -> Arc<FixtureProvider> {
    let mut answers = BTreeMap::new();
    for (qid, q) in &req.questions {
        if let DecisionQuestion::Boolean { .. } = q {
            let p = overrides
                .iter()
                .find(|(k, _)| k == qid)
                .map(|(_, v)| *v)
                .unwrap_or(default_p);
            answers.insert(
                qid.clone(),
                DecisionAnswer::Boolean {
                    probability: p,
                    answer: p >= 0.5,
                    confidence: p.max(1.0 - p),
                },
            );
        }
    }
    let prov = FixtureProvider::new(name);
    let _ = prov.record_for_request(req, answers);
    Arc::new(prov)
}

#[test]
fn validate_spec_rejects_contradictory_contracts() {
    assert!(validate_spec(&base_spec()).is_ok());

    let mut s1 = base_spec();
    s1.domain = DomainSpec::Restricted {
        requires: vec![],
        lean_domain_pred: None,
    };
    assert!(validate_spec(&s1).is_err());

    let mut s2 = base_spec();
    s2.domain = DomainSpec::Restricted {
        requires: vec!["   ".into()],
        lean_domain_pred: None,
    };
    assert!(validate_spec(&s2).is_err());

    let mut s3 = base_spec();
    s3.panic_policy = PanicPolicy::AllowedPanics(vec![]);
    assert!(validate_spec(&s3).is_err());

    let mut s4 = base_spec();
    s4.panic_policy = PanicPolicy::AllowedPanics(vec![PanicKind::DivByZero, PanicKind::DivByZero]);
    assert!(validate_spec(&s4).is_err());

    let mut s5 = base_spec();
    s5.panic_policy = PanicPolicy::AllowedPanics(vec![PanicKind::DivByZero]);
    s5.guarantees.totality_no_panic = true;
    assert!(validate_spec(&s5).is_err());

    let mut s6 = base_spec();
    s6.guarantees.bounded_check_depth = Some(0);
    assert!(validate_spec(&s6).is_err());
}

#[tokio::test]
async fn mixed_profile_rejects_non_zero_output_tokens_provider_before_scoring() {
    let bundle = TriageBundleV2 {
        spec: base_spec(),
        ir: base_ir(),
        precond_coverage: BTreeMap::new(),
        caller_context_present: false,
        caller_context: None,
        mut_rec_contract: false,
        agent_questions: BTreeMap::new(),
    };
    let (req, _) = build_rubric_v2_request(&bundle).unwrap();
    let gem = fixture_with_probs("gemini", &req, 0.8, &[]);
    let err = triage_v2(vec![gem, Arc::new(NonZeroOutputProvider)], &bundle)
        .await
        .unwrap_err();
    assert!(matches!(err, VerifyError::ProviderWire(_)));
    assert!(err.to_string().contains("zero_output_tokens"));
}

#[tokio::test]
async fn countdown_fixture_has_zero_elision_payoff_and_retains_mandatory_safety_obligation() {
    let mut ir = base_ir();
    ir.checks.known_mir_and_attributed.overflow = 1;
    ir.checks.surviving_opt_checks = CheckKindCounts::default();
    ir.checks.opt_elision_complete = true;
    ir.loop_obs = Obs::Complete(LoopFacts {
        has_loops: true,
        is_recursive: false,
        in_mutual_rec_scc: false,
    });
    let bundle = TriageBundleV2 {
        spec: base_spec(),
        ir,
        precond_coverage: BTreeMap::new(),
        caller_context_present: false,
        caller_context: None,
        mut_rec_contract: false,
        agent_questions: BTreeMap::new(),
    };
    let (req, skipped) = build_rubric_v2_request(&bundle).unwrap();
    assert!(skipped.contains_key(Q_PAYOFF_CHECK_ELISION));
    assert!(req.questions.contains_key(Q_SPEC_COVERS_SURVIVING_CHECKS));
    assert!(!req.questions.contains_key(Q_SPEC_COVERS_DOC_SAFETY));
    assert!(!req.questions.contains_key(Q_SPEC_COVERS_DOC_PANICS));

    let gem = fixture_with_probs("gemini", &req, 0.9, &[]);
    let rec = triage_v2(vec![gem], &bundle).await.unwrap();
    assert_eq!(rec.schema, TRIAGE_RECEIPT_SCHEMA_V2);
    assert_eq!(rec.rubric_version, VERIFY_RUBRIC_V2);
    assert_eq!(
        rec.scores.check_elision_payoff,
        ScoreOutWire::Assessed { bps: 0 }
    );
    assert!(rec
        .obligations
        .iter()
        .any(|o| o.id == "obl:check_overflow" && o.origin == ObligationOrigin::Mandatory));
    assert!(matches!(
        rec.assessments[Q_PAYOFF_CHECK_ELISION],
        QuestionAssessment::Unassessed { .. }
    ));
}

#[tokio::test]
async fn mixed_panic_policy_and_precond_coverage_rules() {
    let mut ir = base_ir();
    ir.checks.known_mir_and_attributed.div_by_zero = 2;
    ir.checks.known_mir_and_attributed.bounds = 1;
    let mut spec = base_spec();
    spec.panic_policy = PanicPolicy::AllowedPanics(vec![PanicKind::DivByZero]);
    spec.domain = DomainSpec::Unrestricted;

    let (worst, per_kind) = classify_contract_status(
        &spec.domain,
        &spec.panic_policy,
        &ir.checks,
        &BTreeMap::new(),
    );
    assert_eq!(
        per_kind["div_by_zero"],
        ContractStatus::DocumentedPanicExpected(PanicKind::DivByZero)
    );
    assert_eq!(
        per_kind["bounds"],
        ContractStatus::ImplOrContractObligation(PanicKind::Bounds)
    );
    assert_eq!(
        worst,
        ContractStatus::ImplOrContractObligation(PanicKind::Bounds)
    );

    let bundle = TriageBundleV2 {
        spec,
        ir: ir.clone(),
        precond_coverage: BTreeMap::new(),
        caller_context_present: false,
        caller_context: None,
        mut_rec_contract: false,
        agent_questions: BTreeMap::new(),
    };
    let (req, _) = build_rubric_v2_request(&bundle).unwrap();
    let rec = triage_v2(vec![fixture_with_probs("gemini", &req, 0.2, &[])], &bundle)
        .await
        .unwrap();
    let bounds_ob = rec
        .obligations
        .iter()
        .find(|o| o.id == "obl:check_bounds")
        .unwrap();
    assert_eq!(bounds_ob.origin, ObligationOrigin::Mandatory);
    assert!(bounds_ob
        .limitation_note
        .as_deref()
        .unwrap()
        .contains("Mixed panic policy"));
    assert!(!rec.obligations.iter().any(|o| o.id == "obl:check_div0"));
    assert!(!rec
        .obligations
        .iter()
        .any(|o| o.id == "obl:requested_totality"));

    // PrecondCoverage: AllSitesVerified vs PartialOrUnverified vs mixed worst.
    let mut cov_all = BTreeMap::new();
    cov_all.insert(PanicKind::DivByZero, PrecondCoverage::AllSitesVerified);
    cov_all.insert(PanicKind::Bounds, PrecondCoverage::AllSitesVerified);
    let restricted = DomainSpec::Restricted {
        requires: vec!["divisor != 0 && idx < len".into()],
        lean_domain_pred: None,
    };
    let (w_all, pk_all) =
        classify_contract_status(&restricted, &PanicPolicy::NoPanic, &ir.checks, &cov_all);
    assert_eq!(
        pk_all["div_by_zero"],
        ContractStatus::CoveredByVerifiedPrecond(PanicKind::DivByZero)
    );
    assert_eq!(
        pk_all["bounds"],
        ContractStatus::CoveredByVerifiedPrecond(PanicKind::Bounds)
    );
    assert_eq!(
        w_all,
        ContractStatus::CoveredByVerifiedPrecond(PanicKind::DivByZero)
    );

    let mut cov_partial = BTreeMap::new();
    cov_partial.insert(PanicKind::DivByZero, PrecondCoverage::AllSitesVerified);
    cov_partial.insert(PanicKind::Bounds, PrecondCoverage::PartialOrUnverified);
    let (w_part, pk_part) =
        classify_contract_status(&restricted, &PanicPolicy::NoPanic, &ir.checks, &cov_partial);
    assert_eq!(
        pk_part["div_by_zero"],
        ContractStatus::CoveredByVerifiedPrecond(PanicKind::DivByZero)
    );
    assert_eq!(
        pk_part["bounds"],
        ContractStatus::UnresolvedPrecondCoverage(PanicKind::Bounds)
    );
    assert_eq!(
        w_part,
        ContractStatus::UnresolvedPrecondCoverage(PanicKind::Bounds)
    );
}

#[tokio::test]
async fn unknown_coverage_mandatory_wrapper_ensures_depth_and_two_model_pooling() {
    let mut ir = base_ir();
    ir.coverage = CoverageState::Unknown;
    ir.checks
        .incomplete_reasons
        .push(IncompleteReason::UnresolvedDynamicCall);
    let mut spec = base_spec();
    spec.model_wrapper = Some(WrapperSpec {
        path: "src/model.rs".into(),
        symbol: "ref_model".into(),
        assumed_correspondence: false,
    });
    spec.fan_in_obs_dummy();
    spec.guarantees.bounded_check_depth = Some(8);
    spec.guarantees.step_count_bound = Some("steps <= 10".into());
    spec.guarantees.refinement_spec = Some("impl refines ref_model".into());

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
    // High-confidence wrapper + zero payoff scores must NEVER suppress mandatory obligations.
    let gem = fixture_with_probs(
        "gemini",
        &req,
        0.0,
        &[
            (Q_MODEL_PRESERVES_SEMANTICS, 1.0),
            (Q_PAYOFF_RETRY_OR_BUDGET, 0.9),
        ],
    );
    let oai = fixture_with_probs(
        "openai",
        &req,
        0.0,
        &[
            (Q_MODEL_PRESERVES_SEMANTICS, 1.0),
            (Q_PAYOFF_RETRY_OR_BUDGET, 0.2),
        ],
    );
    let rec = triage_v2(vec![gem, oai], &bundle).await.unwrap();
    assert_eq!(rec.schema, TRIAGE_COMPARE_SCHEMA_V2);
    assert_eq!(rec.spec_sha256, compute_spec_sha256(&spec));
    assert_eq!(rec.scores.aeneas_fit, ScoreOutWire::Unassessed);
    assert_eq!(rec.scores.kani_fit, ScoreOutWire::Unassessed);
    for id in [
        "obl:incomplete_evidence",
        "obl:wrapper_fidelity",
        "obl:ensures_clause[0]",
        "obl:bounded_check_depth",
        "obl:requested_step_bound",
        "obl:requested_refinement",
    ] {
        assert!(
            rec.obligations
                .iter()
                .any(|o| o.id == id && o.origin == ObligationOrigin::Mandatory),
            "missing mandatory {id} in {:?}",
            rec.obligations
        );
    }
    match &rec.assessments[Q_PAYOFF_RETRY_OR_BUDGET] {
        QuestionAssessment::Assessed {
            spread_bps,
            answer_disagreement,
            excessive_spread,
            uncertain_pooled_mean,
            pooled_mean_bps,
            ..
        } => {
            assert_eq!(*spread_bps, 7_000);
            assert_eq!(*pooled_mean_bps, 5_500);
            assert!(*answer_disagreement);
            assert!(*excessive_spread);
            assert!(*uncertain_pooled_mean);
        }
        other => panic!("expected assessed, got {other:?}"),
    }
}

trait SpecNoop {
    fn fan_in_obs_dummy(&mut self) {}
}
impl SpecNoop for ProofGoalSpec {}

#[test]
fn triage_kernel_v2_bounds_overflow_safety_and_pooling_edge_cases() {
    assert!(has_any_check_counts(u32::MAX, 1, 0, 0, 0, 0));
    assert!(!has_any_check_counts(0, 0, 0, 0, 0, 0));

    let p_eq = pool_signal_pair(2_500, 5_000, 2_500).unwrap();
    assert!(!p_eq.excessive_spread); // strict >
    assert!(p_eq.answer_disagreement);
    let p_gt = pool_signal_pair(2_499, 5_000, 2_500).unwrap();
    assert!(p_gt.excessive_spread);

    let out = eval_triage_v2(TriageKernelInput {
        coverage: Coverage::SupportedConfirmed,
        checks: KernelChecks {
            known_any: false,
            surviving_opt_any: false,
            mir_complete: true,
            opt_elision_complete: false,
        },
        loop_obs: ObsLoops::Incomplete,
        fan_in_obs: ObsU32::Incomplete,
        has_unsafe_body: false,
        mut_rec_contract: true,
        has_dyn: false,
        non_vacuous: Signal::Known(10_000),
        postcond_rejects_trivial: Signal::Known(10_000),
        has_exec_oracle: Signal::Absent,
        has_metamorphic: Signal::Unknown,
        payoff_elision: Signal::Absent,
        payoff_halting: Signal::Absent,
        payoff_retry: Signal::Known(0),
        payoff_fast_path: Signal::Known(10_000),
        payoff_upstream: Signal::Known(10_000),
        blast_radius: Signal::Known(0),
    })
    .unwrap();
    assert!(out.aeneas_fit == ScoreOut::Assessed(10_000));
    assert!(out.check_elision_payoff == ScoreOut::Unassessed);
    assert!(out.halting_payoff == ScoreOut::Unassessed);
    assert!(out.upstack_refinement_payoff == ScoreOut::Unassessed);
    assert!(out.kani_fit == ScoreOut::Assessed(2_500));
    assert!(out.fan_in_unknown);

    assert!(obligation_precedes(
        4,
        false,
        ScoreOut::Unassessed,
        3,
        true,
        ScoreOut::Assessed(10_000)
    ));
    assert!(obligation_precedes(
        2,
        true,
        ScoreOut::Unassessed,
        2,
        false,
        ScoreOut::Assessed(10_000)
    ));
    assert!(obligation_precedes(
        2,
        true,
        ScoreOut::Assessed(100),
        2,
        true,
        ScoreOut::Unassessed
    ));
}

#[tokio::test]
async fn surviving_check_without_a_mir_site_is_still_an_observed_panic() {
    let mut ir = base_ir();
    ir.checks.surviving_opt_checks.bounds = 1;
    let (worst, _) = classify_contract_status(
        &DomainSpec::Unrestricted,
        &PanicPolicy::NoPanic,
        &ir.checks,
        &BTreeMap::new(),
    );
    assert_eq!(
        worst,
        ContractStatus::ImplOrContractObligation(PanicKind::Bounds)
    );
    let bundle = TriageBundleV2 {
        spec: base_spec(),
        ir,
        precond_coverage: BTreeMap::new(),
        caller_context_present: false,
        caller_context: None,
        mut_rec_contract: false,
        agent_questions: BTreeMap::new(),
    };
    let (req, _) = build_rubric_v2_request(&bundle).unwrap();
    let rec = triage_v2(vec![fixture_with_probs("gemini", &req, 0.5, &[])], &bundle)
        .await
        .unwrap();
    assert!(rec
        .obligations
        .iter()
        .any(|o| o.id == "obl:check_bounds" && o.origin == ObligationOrigin::Mandatory));
}

fn kernel_input() -> TriageKernelInput {
    TriageKernelInput {
        coverage: Coverage::SupportedConfirmed,
        checks: KernelChecks {
            known_any: true,
            surviving_opt_any: true,
            mir_complete: true,
            opt_elision_complete: true,
        },
        loop_obs: ObsLoops::Complete {
            has_loops: true,
            is_recursive: false,
        },
        fan_in_obs: ObsU32::Complete(4),
        has_unsafe_body: false,
        mut_rec_contract: false,
        has_dyn: false,
        non_vacuous: Signal::Known(10_000),
        postcond_rejects_trivial: Signal::Known(10_000),
        has_exec_oracle: Signal::Known(10_000),
        has_metamorphic: Signal::Known(10_000),
        payoff_elision: Signal::Known(10_000),
        payoff_halting: Signal::Known(10_000),
        payoff_retry: Signal::Known(10_000),
        payoff_fast_path: Signal::Known(10_000),
        payoff_upstream: Signal::Known(10_000),
        blast_radius: Signal::Known(10_000),
    }
}

#[test]
fn unanswered_signals_take_no_weight_in_a_score() {
    for missing in [Signal::Absent, Signal::Unknown] {
        let out = eval_triage_v2(TriageKernelInput {
            non_vacuous: missing,
            payoff_upstream: missing,
            has_metamorphic: missing,
            blast_radius: missing,
            ..kernel_input()
        })
        .unwrap();
        assert!(out.aeneas_fit == ScoreOut::Assessed(10_000));
        assert!(out.check_elision_payoff == ScoreOut::Assessed(10_000));
        assert!(out.halting_payoff == ScoreOut::Assessed(10_000));
        assert!(out.envelope_retry_payoff == ScoreOut::Assessed(10_000));
        assert!(out.upstack_refinement_payoff == ScoreOut::Assessed(10_000));
        assert!(out.proptest_fit == ScoreOut::Assessed(10_000));
        assert!(out.kani_fit == ScoreOut::Assessed(10_000));
    }
}

#[test]
fn a_score_without_its_dominant_signal_is_unassessed() {
    for missing in [Signal::Absent, Signal::Unknown] {
        let out = eval_triage_v2(TriageKernelInput {
            has_exec_oracle: missing,
            has_metamorphic: missing,
            payoff_elision: missing,
            payoff_halting: missing,
            payoff_retry: missing,
            payoff_fast_path: missing,
            payoff_upstream: missing,
            ..kernel_input()
        })
        .unwrap();
        assert!(out.check_elision_payoff == ScoreOut::Unassessed);
        assert!(out.halting_payoff == ScoreOut::Unassessed);
        assert!(out.envelope_retry_payoff == ScoreOut::Unassessed);
        assert!(out.upstack_refinement_payoff == ScoreOut::Unassessed);
        assert!(out.proptest_fit == ScoreOut::Unassessed);
    }
    // Facts the compiler established still score without any answer.
    let out = eval_triage_v2(TriageKernelInput {
        checks: KernelChecks {
            known_any: false,
            surviving_opt_any: false,
            mir_complete: true,
            opt_elision_complete: true,
        },
        loop_obs: ObsLoops::Complete {
            has_loops: false,
            is_recursive: false,
        },
        payoff_elision: Signal::Absent,
        payoff_halting: Signal::Absent,
        ..kernel_input()
    })
    .unwrap();
    assert!(out.check_elision_payoff == ScoreOut::Assessed(0));
    assert!(out.halting_payoff == ScoreOut::Assessed(0));
}

#[test]
fn a_fan_in_lower_bound_confirms_multiple_callers() {
    for (lower_bound, asked) in [(2, true), (1, false)] {
        let mut ir = base_ir();
        ir.fan_in_obs = Obs::Incomplete {
            reason: IncompleteReason::UncountedCallersPossible { lower_bound },
        };
        let bundle = TriageBundleV2 {
            spec: base_spec(),
            ir,
            precond_coverage: BTreeMap::new(),
            caller_context_present: false,
            caller_context: None,
            mut_rec_contract: false,
            agent_questions: BTreeMap::new(),
        };
        let (req, _) = build_rubric_v2_request(&bundle).unwrap();
        assert_eq!(
            req.questions.contains_key(Q_PAYOFF_UPSTREAM_INVARIANT),
            asked,
            "lower bound {lower_bound}"
        );
    }
}
