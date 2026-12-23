//! Decision calibration and verification-triage evaluation suite (M6).
//!
//! Offline mode (default / `--fixtures`) replays all 14 frozen
//! `fixtures/decide/live_goldens.json` probes from
//! `brain_decide::eval_cases::build_probe_suite()` strictly via
//! `FixtureProvider::record_for_request` and evaluates the curated
//! `braind`/`lean4` verification-triage benchmark through `brain_verify::triage`.
//!
//! Opt-in `--live-decide` runs the 14 probe requests live against
//! `gemini-decision-2` (upstream account spend limits govern live API usage)
//! while keeping the triage benchmark on offline `FixtureProvider` recordings.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use brain_decide::eval_cases::{
    build_probe_suite, check_expected, CounterfactualAssertion, ExpectedAnswer, ProbeSuite,
};
use brain_decide::{
    DecisionAnswer, DecisionProvider, DecisionQuestion, DecisionResponse, FixtureProvider,
    GeminiDecisionsConfig, GeminiDecisionsProvider,
};
use brain_verify::{
    build_rubric_v2_request, triage_v2, CheckEvidence, CheckKindCounts, CompileConfig,
    CoverageState, DomainSpec, LlvmSymbolState, LoopFacts, Obs, ObligationOrigin, PanicKind,
    PanicPolicy, PayoffKind, ProofGoalSpec, RustIrReport, ScoreOutWire, TargetGuarantees,
    TriageBundleV2,
};
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct AbFormatReport {
    pub xml_passed: usize,
    pub xml_total: usize,
    pub xml_mean_conf: f64,
    pub xml_input_tokens: u64,
    pub json_passed: usize,
    pub json_total: usize,
    pub json_mean_conf: f64,
    pub json_input_tokens: u64,
}

#[derive(Debug, Serialize)]
pub struct CounterfactualCheck {
    pub pair: String,
    pub qid: String,
    pub kind: String,
    pub detail: String,
    pub passed: bool,
}

#[derive(Debug, Serialize)]
pub struct TriageCaseResult {
    pub id: String,
    pub coverage: CoverageState,
    pub aeneas_fit: ScoreOutWire,
    pub check_elision_payoff: ScoreOutWire,
    pub mandatory_obligations: Vec<String>,
    pub passed: bool,
}

#[derive(Debug, Serialize)]
pub struct DecideReport {
    pub mode: String,
    pub probe_requests: usize,
    pub live_input_tokens: u64,
    pub live_output_tokens: u64,
    pub ab_format: AbFormatReport,
    pub counterfactuals: Vec<CounterfactualCheck>,
    pub counterfactual_passed: usize,
    pub counterfactual_total: usize,
    pub triage_mode: String,
    pub triage_cases: Vec<TriageCaseResult>,
    pub triage_passed: usize,
    pub triage_total: usize,
    pub total_passed: usize,
    pub total_checks: usize,
    pub score: f64,
}

struct TriageBenchmarkCase {
    id: &'static str,
    bundle: TriageBundleV2,
    default_prob: f64,
    expect_aeneas: ScoreOutWire,
    expect_elision: ScoreOutWire,
    expect_mandatory: &'static [&'static str],
}

async fn load_fixture_responses(
    suite_fixtures: &Path,
    suite: &ProbeSuite,
) -> BTreeMap<String, DecisionResponse> {
    let path = suite_fixtures.join("decide/live_goldens.json");
    let raw = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
    let goldens: BTreeMap<String, BTreeMap<String, DecisionAnswer>> = serde_json::from_str(&raw)
        .unwrap_or_else(|e| panic!("invalid {}: {e}", path.display()));

    let all = suite.all_requests();
    assert_eq!(all.len(), 14, "probe suite must contain 14 requests");
    let expected_digests: BTreeSet<String> = all.iter().map(|(_, r)| r.request_digest()).collect();
    let actual_digests: BTreeSet<String> = goldens.keys().cloned().collect();
    assert_eq!(
        actual_digests, expected_digests,
        "{} digest set drifted from build_probe_suite()",
        path.display()
    );

    let fp = FixtureProvider::new("fixture");
    for (label, req) in &all {
        let answers = goldens[&req.request_digest()].clone();
        fp.record_for_request(req, answers)
            .unwrap_or_else(|e| panic!("{label} golden failed strict validation: {e}"));
    }

    let mut responses = BTreeMap::new();
    for (label, req) in all {
        let expected = &goldens[&req.request_digest()];
        let resp = fp
            .decide(req)
            .await
            .unwrap_or_else(|e| panic!("{label} fixture replay failed: {e}"));
        assert_eq!(&resp.answers, expected, "{label} fixture replay mismatch");
        responses.insert(label, resp);
    }
    responses
}

async fn run_live_responses(suite: &ProbeSuite) -> BTreeMap<String, DecisionResponse> {
    let provider = GeminiDecisionsProvider::new(GeminiDecisionsConfig::default())
        .expect("failed to construct GeminiDecisionsProvider for --live-decide");

    let all = suite.all_requests();
    assert_eq!(all.len(), 14, "probe suite must contain 14 requests");

    let mut responses = BTreeMap::new();
    for (label, req) in all {
        let resp = provider
            .decide(req)
            .await
            .unwrap_or_else(|e| panic!("live decide call {label} failed (no retry): {e}"));
        assert_eq!(
            resp.usage.output_tokens, 0,
            "{label}: expected output_tokens == 0, got {}",
            resp.usage.output_tokens
        );
        responses.insert(label, resp);
    }
    responses
}

fn evaluate_probes(
    suite: &ProbeSuite,
    responses: &BTreeMap<String, DecisionResponse>,
) -> (AbFormatReport, Vec<CounterfactualCheck>, usize, usize) {
    let xml_resp = &responses[&format!("{}:xml", suite.ab_pair.id)];
    let json_resp = &responses[&format!("{}:json", suite.ab_pair.id)];

    let mut xml_passed = 0usize;
    let mut json_passed = 0usize;
    let mut xml_conf_sum = 0.0f64;
    let mut json_conf_sum = 0.0f64;

    for exp in &suite.ab_pair.expectations {
        let qid = match exp {
            ExpectedAnswer::Boolean { qid, .. }
            | ExpectedAnswer::Choice { qid, .. }
            | ExpectedAnswer::RubricAtLeast { qid, .. } => *qid,
        };
        let (x_ok, x_conf) = check_expected(&xml_resp.answers[qid], *exp);
        let (j_ok, j_conf) = check_expected(&json_resp.answers[qid], *exp);
        xml_passed += usize::from(x_ok);
        json_passed += usize::from(j_ok);
        xml_conf_sum += x_conf;
        json_conf_sum += j_conf;
    }

    let n_exp = suite.ab_pair.expectations.len();
    let denom = (n_exp.max(1)) as f64;
    let ab_format = AbFormatReport {
        xml_passed,
        xml_total: n_exp,
        xml_mean_conf: xml_conf_sum / denom,
        xml_input_tokens: xml_resp.usage.input_tokens,
        json_passed,
        json_total: n_exp,
        json_mean_conf: json_conf_sum / denom,
        json_input_tokens: json_resp.usage.input_tokens,
    };

    let mut checks = Vec::new();
    let mut cf_passed = 0usize;
    for cf in &suite.counterfactuals {
        let base = &responses[&format!("{}:{}", cf.id, cf.baseline_label)];
        let mutd = &responses[&format!("{}:{}", cf.id, cf.mutated_label)];
        for assertion in &cf.assertions {
            let check = evaluate_counterfactual_assertion(cf.id, base, mutd, *assertion);
            if check.passed {
                cf_passed += 1;
            }
            checks.push(check);
        }
    }
    let cf_total = checks.len();
    (ab_format, checks, cf_passed, cf_total)
}

fn evaluate_counterfactual_assertion(
    pair_id: &str,
    base: &DecisionResponse,
    mutd: &DecisionResponse,
    assertion: CounterfactualAssertion,
) -> CounterfactualCheck {
    match assertion {
        CounterfactualAssertion::BooleanFlip {
            qid,
            baseline_true,
            min_margin,
        } => {
            let (p_base, a_base) = match base.answers[qid] {
                DecisionAnswer::Boolean {
                    probability,
                    answer,
                    ..
                } => (probability, answer),
                ref other => panic!("{pair_id}: expected Boolean for {qid}, got {other:?}"),
            };
            let (p_mut, a_mut) = match mutd.answers[qid] {
                DecisionAnswer::Boolean {
                    probability,
                    answer,
                    ..
                } => (probability, answer),
                ref other => panic!("{pair_id}: expected Boolean for {qid}, got {other:?}"),
            };
            let signed_delta = if baseline_true {
                p_base - p_mut
            } else {
                p_mut - p_base
            };
            let passed =
                a_base == baseline_true && a_mut == !baseline_true && signed_delta >= min_margin;
            CounterfactualCheck {
                pair: pair_id.to_string(),
                qid: qid.to_string(),
                kind: "boolean".to_string(),
                detail: format!(
                    "base={p_base:.4}({a_base}) mut={p_mut:.4}({a_mut}) delta={signed_delta:+.4} min={min_margin:.2}"
                ),
                passed,
            }
        }
        CounterfactualAssertion::ChoiceFlip {
            qid,
            baseline_choice,
            mutated_choice,
            min_margin,
        } => {
            let (sel_b, probs_b) = match &base.answers[qid] {
                DecisionAnswer::Choice {
                    selected,
                    probabilities,
                    ..
                } => (selected, probabilities),
                other => panic!("{pair_id}: expected Choice for {qid}, got {other:?}"),
            };
            let (sel_m, probs_m) = match &mutd.answers[qid] {
                DecisionAnswer::Choice {
                    selected,
                    probabilities,
                    ..
                } => (selected, probabilities),
                other => panic!("{pair_id}: expected Choice for {qid}, got {other:?}"),
            };
            let d_base = probs_b[baseline_choice] - probs_m[baseline_choice];
            let d_mut = probs_m[mutated_choice] - probs_b[mutated_choice];
            let passed = sel_b == baseline_choice
                && sel_m == mutated_choice
                && d_base >= min_margin
                && d_mut >= min_margin;
            CounterfactualCheck {
                pair: pair_id.to_string(),
                qid: qid.to_string(),
                kind: "choice".to_string(),
                detail: format!(
                    "base={sel_b} mut={sel_m} d_base={d_base:+.4} d_mut={d_mut:+.4} min={min_margin:.2}"
                ),
                passed,
            }
        }
        CounterfactualAssertion::RubricShift {
            qid,
            expect_increase,
            min_delta,
        } => {
            let s_b = match base.answers[qid] {
                DecisionAnswer::Rubric { expected_score, .. } => expected_score,
                ref other => panic!("{pair_id}: expected Rubric for {qid}, got {other:?}"),
            };
            let s_m = match mutd.answers[qid] {
                DecisionAnswer::Rubric { expected_score, .. } => expected_score,
                ref other => panic!("{pair_id}: expected Rubric for {qid}, got {other:?}"),
            };
            let signed_delta = if expect_increase {
                s_m - s_b
            } else {
                s_b - s_m
            };
            let passed = signed_delta >= min_delta;
            CounterfactualCheck {
                pair: pair_id.to_string(),
                qid: qid.to_string(),
                kind: "rubric".to_string(),
                detail: format!(
                    "base={s_b:.4} mut={s_m:.4} delta={signed_delta:+.4} min={min_delta:.2}"
                ),
                passed,
            }
        }
    }
}

fn eval_ir(
    symbol: &str,
    coverage: CoverageState,
    known: CheckKindCounts,
    surviving: CheckKindCounts,
    has_loops: bool,
    opt_elision_complete: bool,
) -> RustIrReport {
    RustIrReport {
        schema: "brain-verify/rust-ir@1".into(),
        repo_root: "/repo".into(),
        package: "braind_eval".into(),
        symbol: symbol.into(),
        compile_config: CompileConfig {
            profile: "dev-probe".into(),
            target_triple: None,
            features: vec![],
            overflow_checks: true,
            opt_level_mir: "0".into(),
            opt_level_llvm: "2".into(),
            codegen_units: 1,
            rustc_version: None,
            charon_version: None,
            aeneas_version: None,
            aeneas_pin: "b89ab1e".into(),
            monomorphized_instance: None,
            effective_features: vec![],
            effective_features_known: false,
        },
        coverage,
        coverage_reasons: vec![],
        reachable_opaques: vec![],
        has_unsafe_sig: false,
        has_unsafe_body: coverage == CoverageState::Blocked,
        has_dyn_dispatch: false,
        has_interior_mut: false,
        loop_obs: Obs::Complete(LoopFacts {
            has_loops,
            is_recursive: false,
            in_mutual_rec_scc: false,
        }),
        fan_in_obs: Obs::Complete(2),
        checks: CheckEvidence {
            known_mir_and_attributed: known,
            surviving_opt_checks: surviving,
            unattributed_caller_panics: 0,
            mir_complete: true,
            opt_elision_complete,
            llvm_symbol_state: if opt_elision_complete {
                LlvmSymbolState::Emitted
            } else {
                LlvmSymbolState::InlinedOnly
            },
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
        crate_name: None,
        resolved_symbol: None,
        target_source_file: None,
        target_source_sha256: None,
        target_impl_digest: None,
    }
}

fn triage_benchmarks() -> Vec<TriageBenchmarkCase> {
    let base_spec = |intent: &str, ensures: Vec<&str>, policy: PanicPolicy| ProofGoalSpec {
        intent: intent.into(),
        domain: DomainSpec::Unrestricted,
        ensures: ensures.into_iter().map(str::to_string).collect(),
        panic_policy: policy,
        intended_payoffs: vec![PayoffKind::Safety],
        guarantees: TargetGuarantees::default(),
        model_wrapper: None,
    };

    vec![
        TriageBenchmarkCase {
            id: "budget_kernel_pure_rust",
            bundle: TriageBundleV2 {
                spec: base_spec("Admit quota iff all four ceilings hold", vec!["no wrapping"], PanicPolicy::NoPanic),
                ir: eval_ir("budget::admit_budget", CoverageState::SupportedConfirmed, CheckKindCounts::default(), CheckKindCounts::default(), false, true),
                precond_coverage: BTreeMap::new(),
                caller_context_present: false,
                caller_context: None,
                mut_rec_contract: false,
                agent_questions: BTreeMap::new(),
            },
            default_prob: 0.8,
            expect_aeneas: ScoreOutWire::Assessed { bps: 7_000 },
            expect_elision: ScoreOutWire::Assessed { bps: 0 },
            expect_mandatory: &["obl:ensures_clause[0]"],
        },
        TriageBenchmarkCase {
            id: "countdown_elided_keeps_mir_safety",
            bundle: TriageBundleV2 {
                spec: base_spec("Decrement until zero", vec!["returns 0"], PanicPolicy::NoPanic),
                ir: eval_ir(
                    "demo::countdown",
                    CoverageState::SupportedConfirmed,
                    CheckKindCounts { overflow: 1, ..Default::default() },
                    CheckKindCounts::default(),
                    true,
                    true,
                ),
                precond_coverage: BTreeMap::new(),
                caller_context_present: false,
                caller_context: None,
                mut_rec_contract: false,
                agent_questions: BTreeMap::new(),
            },
            default_prob: 0.8,
            expect_aeneas: ScoreOutWire::Assessed { bps: 7_000 },
            expect_elision: ScoreOutWire::Assessed { bps: 0 },
            expect_mandatory: &["obl:check_overflow", "obl:ensures_clause[0]"],
        },
        TriageBenchmarkCase {
            id: "avg_prefix_inlined_opt_incomplete",
            bundle: TriageBundleV2 {
                spec: base_spec("Average non-empty prefix", vec!["safe div"], PanicPolicy::NoPanic),
                ir: eval_ir(
                    "demo::avg_prefix",
                    CoverageState::SupportedConfirmed,
                    CheckKindCounts { bounds: 1, div_by_zero: 1, overflow: 2, ..Default::default() },
                    CheckKindCounts::default(),
                    true,
                    false,
                ),
                precond_coverage: BTreeMap::new(),
                caller_context_present: false,
                caller_context: None,
                mut_rec_contract: false,
                agent_questions: BTreeMap::new(),
            },
            default_prob: 0.6,
            expect_aeneas: ScoreOutWire::Assessed { bps: 6_500 },
            expect_elision: ScoreOutWire::Unassessed,
            expect_mandatory: &["obl:incomplete_evidence", "obl:check_div0", "obl:check_overflow", "obl:check_bounds"],
        },
        TriageBenchmarkCase {
            id: "safe_wrapper_around_unsafe_blocked",
            bundle: TriageBundleV2 {
                spec: base_spec("Read first element", vec!["matches s[0]"], PanicPolicy::NoPanic),
                ir: eval_ir("demo::safe_wrap", CoverageState::Blocked, CheckKindCounts::default(), CheckKindCounts::default(), false, true),
                precond_coverage: BTreeMap::new(),
                caller_context_present: false,
                caller_context: None,
                mut_rec_contract: false,
                agent_questions: BTreeMap::new(),
            },
            default_prob: 0.5,
            expect_aeneas: ScoreOutWire::Assessed { bps: 0 },
            expect_elision: ScoreOutWire::Assessed { bps: 0 },
            expect_mandatory: &["obl:extract_blocker"],
        },
        TriageBenchmarkCase {
            id: "unknown_coverage_unassessed",
            bundle: TriageBundleV2 {
                spec: base_spec("Dynamic dispatch call", vec!["terminates"], PanicPolicy::NoPanic),
                ir: eval_ir("demo::dyn_call", CoverageState::Unknown, CheckKindCounts::default(), CheckKindCounts::default(), false, true),
                precond_coverage: BTreeMap::new(),
                caller_context_present: false,
                caller_context: None,
                mut_rec_contract: false,
                agent_questions: BTreeMap::new(),
            },
            default_prob: 0.5,
            expect_aeneas: ScoreOutWire::Unassessed,
            expect_elision: ScoreOutWire::Assessed { bps: 0 },
            expect_mandatory: &["obl:incomplete_evidence"],
        },
        TriageBenchmarkCase {
            id: "mixed_policy_div_allowed_bounds_required",
            bundle: TriageBundleV2 {
                spec: base_spec(
                    "Index and divide",
                    vec!["bounds safe"],
                    PanicPolicy::AllowedPanics(vec![PanicKind::DivByZero]),
                ),
                ir: eval_ir(
                    "demo::div_idx",
                    CoverageState::SupportedConfirmed,
                    CheckKindCounts { div_by_zero: 1, bounds: 1, ..Default::default() },
                    CheckKindCounts { div_by_zero: 1, bounds: 1, ..Default::default() },
                    false,
                    true,
                ),
                precond_coverage: BTreeMap::new(),
                caller_context_present: false,
                caller_context: None,
                mut_rec_contract: false,
                agent_questions: BTreeMap::new(),
            },
            default_prob: 0.8,
            expect_aeneas: ScoreOutWire::Assessed { bps: 7_000 },
            expect_elision: ScoreOutWire::Assessed { bps: 6_150 },
            expect_mandatory: &["obl:check_bounds", "obl:ensures_clause[0]"],
        },
        TriageBenchmarkCase {
            id: "straight_line_ensures_only",
            bundle: TriageBundleV2 {
                spec: base_spec("Clamp value", vec!["result <= 100", "result >= 0"], PanicPolicy::NoPanic),
                ir: eval_ir("demo::clamp", CoverageState::SupportedConfirmed, CheckKindCounts::default(), CheckKindCounts::default(), false, true),
                precond_coverage: BTreeMap::new(),
                caller_context_present: false,
                caller_context: None,
                mut_rec_contract: false,
                agent_questions: BTreeMap::new(),
            },
            default_prob: 0.8,
            expect_aeneas: ScoreOutWire::Assessed { bps: 7_000 },
            expect_elision: ScoreOutWire::Assessed { bps: 0 },
            expect_mandatory: &["obl:ensures_clause[0]", "obl:ensures_clause[1]"],
        },
    ]
}

async fn run_triage_suite() -> (Vec<TriageCaseResult>, usize, usize) {
    let cases = triage_benchmarks();
    let fp = Arc::new(FixtureProvider::new("fixture"));
    for case in &cases {
        let (req, _) = build_rubric_v2_request(&case.bundle)
            .unwrap_or_else(|e| panic!("triage case {} invalid bundle: {e}", case.id));
        let mut answers = BTreeMap::new();
        for (qid, q) in &req.questions {
            if let DecisionQuestion::Boolean { .. } = q {
                answers.insert(
                    qid.clone(),
                    DecisionAnswer::Boolean {
                        probability: case.default_prob,
                        answer: case.default_prob >= 0.5,
                        confidence: case.default_prob.max(1.0 - case.default_prob),
                    },
                );
            }
        }
        fp.record_for_request(&req, answers)
            .unwrap_or_else(|e| panic!("triage case {} invalid fixture answers: {e}", case.id));
    }

    let mut results = Vec::with_capacity(cases.len());
    let mut passed = 0usize;
    for case in cases {
        let receipt = triage_v2(vec![Arc::clone(&fp) as Arc<dyn DecisionProvider>], &case.bundle)
            .await
            .unwrap_or_else(|e| panic!("triage case {} failed: {e}", case.id));
        let mand_ids: Vec<String> = receipt
            .obligations
            .iter()
            .filter(|o| o.origin == ObligationOrigin::Mandatory)
            .map(|o| o.id.clone())
            .collect();
        let all_mand_present = case
            .expect_mandatory
            .iter()
            .all(|want| mand_ids.iter().any(|got| got == want));
        let ok = receipt.scores.aeneas_fit == case.expect_aeneas
            && receipt.scores.check_elision_payoff == case.expect_elision
            && all_mand_present;
        if ok {
            passed += 1;
        }
        results.push(TriageCaseResult {
            id: case.id.to_string(),
            coverage: case.bundle.ir.coverage,
            aeneas_fit: receipt.scores.aeneas_fit,
            check_elision_payoff: receipt.scores.check_elision_payoff,
            mandatory_obligations: mand_ids,
            passed: ok,
        });
    }
    let total = results.len();
    (results, passed, total)
}

pub async fn run(suite_fixtures: &Path, live_decide: bool) -> DecideReport {
    let suite = build_probe_suite();
    let (mode, responses) = if live_decide {
        ("live".to_string(), run_live_responses(&suite).await)
    } else {
        (
            "fixture".to_string(),
            load_fixture_responses(suite_fixtures, &suite).await,
        )
    };

    let live_input_tokens: u64 = responses.values().map(|r| r.usage.input_tokens).sum();
    let live_output_tokens: u64 = responses.values().map(|r| r.usage.output_tokens).sum();
    let (ab_format, counterfactuals, counterfactual_passed, counterfactual_total) =
        evaluate_probes(&suite, &responses);
    let (triage_cases, triage_passed, triage_total) = run_triage_suite().await;

    let total_passed =
        ab_format.xml_passed + ab_format.json_passed + counterfactual_passed + triage_passed;
    let total_checks =
        ab_format.xml_total + ab_format.json_total + counterfactual_total + triage_total;
    let score = if total_checks == 0 {
        0.0
    } else {
        total_passed as f64 / total_checks as f64
    };

    DecideReport {
        mode,
        probe_requests: responses.len(),
        live_input_tokens,
        live_output_tokens,
        ab_format,
        counterfactuals,
        counterfactual_passed,
        counterfactual_total,
        triage_mode: "fixture".to_string(),
        triage_cases,
        triage_passed,
        triage_total,
        total_passed,
        total_checks,
        score,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixtures_dir() -> std::path::PathBuf {
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures")
    }

    #[tokio::test]
    async fn offline_decide_and_triage_suite_passes_all_checks() {
        let report = run(&fixtures_dir(), false).await;
        assert_eq!(report.mode, "fixture");
        assert_eq!(report.probe_requests, 14);
        assert_eq!(report.ab_format.xml_passed, 3);
        assert_eq!(report.ab_format.json_passed, 3);
        assert_eq!(report.counterfactual_passed, 15);
        assert_eq!(report.counterfactual_total, 15);
        assert_eq!(report.triage_passed, 7);
        assert_eq!(report.triage_total, 7);
        assert_eq!(report.total_passed, 28);
        assert_eq!(report.total_checks, 28);
        assert!((report.score - 1.0).abs() < 1e-12);
    }

    #[test]
    fn counterfactual_boolean_margin_failure_is_detected() {
        let suite = build_probe_suite();
        let cf = &suite.counterfactuals[1]; // cf2_diff
        let make_resp = |p: f64| DecisionResponse {
            provider: "fixture".into(),
            model: "deterministic-fixture-v1".into(),
            calibration: brain_decide::CalibrationKind::DeterministicFixture,
            render_format: brain_decide::RenderFormat::StructuredXml,
            input_digest: String::new(),
            answers: BTreeMap::from([(
                "introduces_boundary_risk".into(),
                DecisionAnswer::Boolean {
                    probability: p,
                    answer: p >= 0.5,
                    confidence: p.max(1.0 - p),
                },
            )]),
            usage: brain_decide::DecisionUsage::default(),
        };
        let check = evaluate_counterfactual_assertion(
            cf.id,
            &make_resp(0.45),
            &make_resp(0.55),
            cf.assertions[0],
        );
        assert!(!check.passed, "margin 0.10 < 0.30 must fail");
    }

    #[test]
    fn live_decide_defaults_to_unbounded_without_local_throttle() {
        assert!(GeminiDecisionsConfig::default().budget.is_unbounded());
    }
}
