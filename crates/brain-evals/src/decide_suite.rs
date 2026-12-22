//! Decision calibration and verification-triage evaluation suite (M6).
//!
//! Offline mode (default / `--fixtures`) replays all 14 frozen
//! `fixtures/decide/live_goldens.json` probes from
//! `brain_decide::eval_cases::build_probe_suite()` strictly via
//! `FixtureProvider::record_for_request` and evaluates the curated
//! `braind`/`lean4` verification-triage benchmark through `brain_verify::triage`.
//!
//! Opt-in `--live-decide` runs the 14 probe requests live against
//! `gemini-decision-2` under Free-Tier `BudgetLimits` (`max_total_tokens: 17_999`)
//! while keeping the triage benchmark on offline `FixtureProvider` recordings so
//! cumulative live spend stays strictly capped.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use brain_decide::eval_cases::{
    build_probe_suite, check_expected, CounterfactualAssertion, ExpectedAnswer, ProbeSuite,
};
use brain_decide::{
    BudgetGuard, BudgetLimits, CodeTraits, DecisionAnswer, DecisionProvider, DecisionQuestion,
    DecisionResponse, FixtureProvider, GeminiDecisionsConfig, GeminiDecisionsProvider, InputBlock,
    ProseRole, SpecQuantifier,
};
use brain_verify::{
    build_triage_request, triage, verify_rubric_v1_questions, SubjectKind, TriageActionWire,
    VerificationBundle, Q_BLAST_RADIUS, Q_CORE_ISOLABILITY, Q_FORMAL_ROI, Q_MISSING_EVIDENCE,
    Q_ROUTE, Q_SPEC_CLARITY, ROUTE_AENEAS_LEAN4, ROUTE_AENEAS_PLUS_LEAN4, ROUTE_BOUNDED_KANI,
    ROUTE_PURE_LEAN4, ROUTE_TESTS_ONLY,
};
use serde::Serialize;

/// Free-tier cap enforced whenever `--live-decide` is explicitly enabled.
pub const LIVE_DECIDE_LIMITS: BudgetLimits = BudgetLimits {
    max_rpm: 30,
    max_tpm: 25_000,
    max_rpd: 20,
    max_total_tokens: 17_999,
};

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
    pub expected: TriageActionWire,
    pub actual: TriageActionWire,
    pub route_confidence: f64,
    pub formal_roi: f64,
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
    bundle: VerificationBundle,
    answers: BTreeMap<String, DecisionAnswer>,
    expected: TriageActionWire,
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
    let budget = Arc::new(BudgetGuard::new(LIVE_DECIDE_LIMITS));
    let provider = GeminiDecisionsProvider::with_shared_budget(
        GeminiDecisionsConfig {
            budget: LIVE_DECIDE_LIMITS,
            ..Default::default()
        },
        Arc::clone(&budget),
    )
    .expect("failed to construct GeminiDecisionsProvider for --live-decide");

    let all = suite.all_requests();
    assert_eq!(all.len(), 14, "probe suite must contain 14 requests");

    let mut responses = BTreeMap::new();
    let mut total_input_tokens = 0u64;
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
        total_input_tokens = total_input_tokens.saturating_add(resp.usage.input_tokens);
        assert!(
            total_input_tokens <= LIVE_DECIDE_LIMITS.max_total_tokens,
            "live decide cumulative input tokens {total_input_tokens} exceeded {}",
            LIVE_DECIDE_LIMITS.max_total_tokens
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

fn make_rubric_answer(qid: &str, normalized: f64) -> DecisionAnswer {
    let questions = verify_rubric_v1_questions();
    let levels = match &questions[qid] {
        DecisionQuestion::Rubric { levels, .. } => levels,
        other => panic!("expected rubric for {qid}, got {other:?}"),
    };
    let max_idx = (levels.len() - 1) as f64;
    let expected = (normalized * max_idx).clamp(0.0, max_idx);
    let lo = expected.floor() as usize;
    let hi = (lo + 1).min(levels.len() - 1);
    let frac = if hi == lo { 0.0 } else { expected - lo as f64 };

    let mut probabilities = BTreeMap::new();
    let mut legend = BTreeMap::new();
    let mut top_level = 0usize;
    let mut best_p = -1.0f64;
    for (i, desc) in levels.iter().enumerate() {
        let p = if hi == lo {
            if i == lo { 1.0 } else { 0.0 }
        } else if i == lo {
            1.0 - frac
        } else if i == hi {
            frac
        } else {
            0.0
        };
        if p > best_p {
            best_p = p;
            top_level = i;
        }
        probabilities.insert(i.to_string(), p);
        legend.insert(i.to_string(), desc.clone());
    }
    DecisionAnswer::Rubric {
        expected_score: expected,
        normalized_score: expected / max_idx,
        top_level,
        probabilities,
        legend,
        confidence: best_p,
    }
}

#[allow(clippy::too_many_arguments)]
fn make_triage_answers(
    missing_prob: f64,
    route_probs: [(&str, f64); 5],
    core_isolability: f64,
    blast_radius: f64,
    spec_clarity: f64,
    formal_roi: f64,
) -> BTreeMap<String, DecisionAnswer> {
    let mut probabilities = BTreeMap::new();
    let mut selected = String::new();
    let mut best_p = -1.0f64;
    for (k, p) in route_probs {
        if p > best_p {
            best_p = p;
            selected = k.to_string();
        }
        probabilities.insert(k.to_string(), p);
    }

    BTreeMap::from([
        (
            Q_MISSING_EVIDENCE.to_string(),
            DecisionAnswer::Boolean {
                probability: missing_prob,
                answer: missing_prob >= 0.5,
                confidence: missing_prob.max(1.0 - missing_prob),
            },
        ),
        (
            Q_ROUTE.to_string(),
            DecisionAnswer::Choice {
                selected,
                probabilities,
                confidence: best_p,
            },
        ),
        (
            Q_CORE_ISOLABILITY.to_string(),
            make_rubric_answer(Q_CORE_ISOLABILITY, core_isolability),
        ),
        (
            Q_BLAST_RADIUS.to_string(),
            make_rubric_answer(Q_BLAST_RADIUS, blast_radius),
        ),
        (
            Q_SPEC_CLARITY.to_string(),
            make_rubric_answer(Q_SPEC_CLARITY, spec_clarity),
        ),
        (
            Q_FORMAL_ROI.to_string(),
            make_rubric_answer(Q_FORMAL_ROI, formal_roi),
        ),
    ])
}

fn triage_benchmarks() -> Vec<TriageBenchmarkCase> {
    vec![
        TriageBenchmarkCase {
            id: "budget_kernel_pure_rust",
            bundle: VerificationBundle {
                question: "How should we verify brain-decide's budget admission kernel?".into(),
                subject_kind: SubjectKind::RustCode,
                candidate_claim: Some(
                    "admit_budget admits iff all four ceilings hold without u64 overflow".into(),
                ),
                blocks: vec![
                    InputBlock::Code {
                        path: "crates/brain-decide/src/budget_kernel.rs".into(),
                        sha256: None,
                        language: "rust".into(),
                        symbol: Some("admit_budget".into()),
                        source: "pub fn admit_budget(rpm_used: u64, rpm_cap: u64, tpm_used: u64, tpm_cap: u64, rpd_used: u64, rpd_cap: u64, total_used: u64, total_cap: u64, req_tokens: u64) -> bool { if rpm_used >= rpm_cap { return false; } if rpd_used >= rpd_cap { return false; } if tpm_used > tpm_cap || req_tokens > tpm_cap - tpm_used { return false; } if total_used > total_cap || req_tokens > total_cap - total_used { return false; } true }".into(),
                        traits: Some(CodeTraits {
                            pure: Some(true),
                            uses_unsafe: Some(false),
                            uses_async: Some(false),
                            uses_floats: Some(false),
                            external_io: Some(false),
                        }),
                    },
                    InputBlock::Spec {
                        id: Some("Decide.budgetAdmit".into()),
                        domain: Some("quota".into()),
                        quantifier: Some(SpecQuantifier::Invariant),
                        statement: "Returns true iff rpm/rpd strictly below cap and tpm/total plus req_tokens <= cap.".into(),
                        assumptions: vec!["all counters and caps are u64".into()],
                        counterexample_or_boundary: Some("tpm_used + req_tokens == tpm_cap must admit".into()),
                    },
                ],
                min_confidence: Some(0.60),
                min_formal_roi: Some(0.35),
            },
            answers: make_triage_answers(
                0.05,
                [
                    (ROUTE_AENEAS_LEAN4, 0.84),
                    (ROUTE_AENEAS_PLUS_LEAN4, 0.08),
                    (ROUTE_BOUNDED_KANI, 0.04),
                    (ROUTE_PURE_LEAN4, 0.02),
                    (ROUTE_TESTS_ONLY, 0.02),
                ],
                0.95,
                0.75,
                0.90,
                0.85,
            ),
            expected: TriageActionWire::AeneasLean4,
        },
        TriageBenchmarkCase {
            id: "colbert_dominance_spec",
            bundle: VerificationBundle {
                question: "How should we verify the abstract ColBERT dominance order property?".into(),
                subject_kind: SubjectKind::DesignOrSpec,
                candidate_claim: Some(
                    "If every query-token match in d is dominated by some match in e, total MaxSim(d) <= MaxSim(e)".into(),
                ),
                blocks: vec![InputBlock::Spec {
                    id: Some("ColBERT.dominates".into()),
                    domain: Some("retrieval".into()),
                    quantifier: Some(SpecQuantifier::Invariant),
                    statement: "For integer score matrices f, g, if forall i<qn, forall j<d, exists k<e with f(i,j)<=g(i,k), then total(f,d,qn) <= total(g,e,qn).".into(),
                    assumptions: vec!["each query maximum starts at 0".into()],
                    counterexample_or_boundary: Some("empty document yields score 0".into()),
                }],
                min_confidence: Some(0.60),
                min_formal_roi: Some(0.35),
            },
            answers: make_triage_answers(
                0.06,
                [
                    (ROUTE_PURE_LEAN4, 0.86),
                    (ROUTE_AENEAS_PLUS_LEAN4, 0.06),
                    (ROUTE_AENEAS_LEAN4, 0.03),
                    (ROUTE_BOUNDED_KANI, 0.02),
                    (ROUTE_TESTS_ONLY, 0.03),
                ],
                0.85,
                0.70,
                0.92,
                0.80,
            ),
            expected: TriageActionWire::PureLean4,
        },
        TriageBenchmarkCase {
            id: "maxsim_joint_rerank_hybrid",
            bundle: VerificationBundle {
                question: "How should we verify maxsim::score preserves global joint reranking order?".into(),
                subject_kind: SubjectKind::HybridRustAndSpec,
                candidate_claim: Some(
                    "Extracted maxsim::score agrees with exact integer MaxSim and preserves ColBERT.blend dominance across brains".into(),
                ),
                blocks: vec![
                    InputBlock::Code {
                        path: "crates/brain-embed/src/maxsim.rs".into(),
                        sha256: None,
                        language: "rust".into(),
                        symbol: Some("score".into()),
                        source: "pub fn score(q: usize, d: usize, dot: impl Fn(usize, usize) -> i64) -> i64 { let mut acc = 0; for i in 0..q { let mut best = 0; for j in 0..d { best = best.max(dot(i, j)); } acc += best; } acc }".into(),
                        traits: Some(CodeTraits {
                            pure: Some(true),
                            uses_unsafe: Some(false),
                            uses_async: Some(false),
                            uses_floats: Some(false),
                            external_io: Some(false),
                        }),
                    },
                    InputBlock::Spec {
                        id: Some("ColBERT.jointRerank".into()),
                        domain: Some("retrieval".into()),
                        quantifier: Some(SpecQuantifier::Refinement),
                        statement: "For non-negative weight, joint mean/sd z-score blend is monotone in MaxSim dominance across partitions.".into(),
                        assumptions: vec!["joint mean and population sd computed across pooled hits".into()],
                        counterexample_or_boundary: Some("separate singleton normalization loses strict ordering".into()),
                    },
                ],
                min_confidence: Some(0.60),
                min_formal_roi: Some(0.35),
            },
            answers: make_triage_answers(
                0.04,
                [
                    (ROUTE_AENEAS_PLUS_LEAN4, 0.82),
                    (ROUTE_AENEAS_LEAN4, 0.10),
                    (ROUTE_PURE_LEAN4, 0.04),
                    (ROUTE_BOUNDED_KANI, 0.02),
                    (ROUTE_TESTS_ONLY, 0.02),
                ],
                0.90,
                0.85,
                0.90,
                0.90,
            ),
            expected: TriageActionWire::AeneasPlusLean4,
        },
        TriageBenchmarkCase {
            id: "http_mcp_plumbing",
            bundle: VerificationBundle {
                question: "How should we verify the async /mcp HTTP request handler?".into(),
                subject_kind: SubjectKind::RustCode,
                candidate_claim: Some(
                    "HTTP handler validates bearer token, dispatches JSON-RPC, and streams reply chunks".into(),
                ),
                blocks: vec![InputBlock::Code {
                    path: "crates/braind/src/server.rs".into(),
                    sha256: None,
                    language: "rust".into(),
                    symbol: Some("handle_mcp".into()),
                    source: "pub async fn handle_mcp(req: axum::extract::Request) -> axum::response::Response { dispatch_http(req).await }".into(),
                    traits: Some(CodeTraits {
                        pure: Some(false),
                        uses_unsafe: Some(false),
                        uses_async: Some(true),
                        uses_floats: Some(false),
                        external_io: Some(true),
                    }),
                }],
                min_confidence: Some(0.60),
                min_formal_roi: Some(0.35),
            },
            answers: make_triage_answers(
                0.08,
                [
                    (ROUTE_TESTS_ONLY, 0.88),
                    (ROUTE_BOUNDED_KANI, 0.03),
                    (ROUTE_AENEAS_LEAN4, 0.03),
                    (ROUTE_PURE_LEAN4, 0.03),
                    (ROUTE_AENEAS_PLUS_LEAN4, 0.03),
                ],
                0.10,
                0.35,
                0.55,
                0.15,
            ),
            expected: TriageActionWire::TestsOnly,
        },
        TriageBenchmarkCase {
            id: "missing_spec_evidence",
            bundle: VerificationBundle {
                question: "Should we formally prove the compaction scheduler?".into(),
                subject_kind: SubjectKind::HybridRustAndSpec,
                candidate_claim: Some("Compaction never drops live records".into()),
                blocks: vec![InputBlock::Prose {
                    role: Some(ProseRole::Context),
                    title: Some("Incomplete context".into()),
                    text: "No implementation excerpt, failure model, or durability boundary was provided.".into(),
                }],
                min_confidence: Some(0.60),
                min_formal_roi: Some(0.35),
            },
            answers: make_triage_answers(
                0.91,
                [
                    (ROUTE_AENEAS_LEAN4, 0.50),
                    (ROUTE_AENEAS_PLUS_LEAN4, 0.20),
                    (ROUTE_PURE_LEAN4, 0.10),
                    (ROUTE_BOUNDED_KANI, 0.10),
                    (ROUTE_TESTS_ONLY, 0.10),
                ],
                0.40,
                0.60,
                0.15,
                0.50,
            ),
            expected: TriageActionWire::EscalateMissingEvidence,
        },
        TriageBenchmarkCase {
            id: "ambiguous_low_confidence",
            bundle: VerificationBundle {
                question: "Pick the verification route for this partially extracted bus cursor adapter.".into(),
                subject_kind: SubjectKind::HybridRustAndSpec,
                candidate_claim: Some("Cursor skips tombstoned slots while preserving ordering".into()),
                blocks: vec![
                    InputBlock::Prose {
                        role: Some(ProseRole::Context),
                        title: Some("Mixed boundary".into()),
                        text: "Loop logic is pure Rust, but caller predicate and SQLite ordering contract are described only informally.".into(),
                    },
                    InputBlock::Code {
                        path: "crates/brain-store/src/bus/adapter.rs".into(),
                        sha256: None,
                        language: "rust".into(),
                        symbol: Some("step_cursor".into()),
                        source: "pub fn step_cursor(last: i64, seq: i64, skip: impl Fn(i64) -> bool) -> i64 { if last < seq && !skip(seq) { seq } else { last } }".into(),
                        traits: Some(CodeTraits {
                            pure: Some(true),
                            uses_unsafe: Some(false),
                            uses_async: Some(false),
                            uses_floats: Some(false),
                            external_io: Some(false),
                        }),
                    },
                ],
                min_confidence: Some(0.60),
                min_formal_roi: Some(0.35),
            },
            answers: make_triage_answers(
                0.12,
                [
                    (ROUTE_AENEAS_LEAN4, 0.38),
                    (ROUTE_AENEAS_PLUS_LEAN4, 0.30),
                    (ROUTE_BOUNDED_KANI, 0.16),
                    (ROUTE_PURE_LEAN4, 0.10),
                    (ROUTE_TESTS_ONLY, 0.06),
                ],
                0.55,
                0.65,
                0.45,
                0.60,
            ),
            expected: TriageActionWire::EscalateLowConfidence,
        },
        TriageBenchmarkCase {
            id: "trivial_low_roi_helper",
            bundle: VerificationBundle {
                question: "Should we extract a tiny display-label helper to Lean 4?".into(),
                subject_kind: SubjectKind::RustCode,
                candidate_claim: Some("format_badge maps status enums to static lowercase strings".into()),
                blocks: vec![InputBlock::Code {
                    path: "crates/brain-evals/src/labels.rs".into(),
                    sha256: None,
                    language: "rust".into(),
                    symbol: Some("format_badge".into()),
                    source: "pub fn format_badge(ok: bool) -> &'static str { if ok { \"ok\" } else { \"fail\" } }".into(),
                    traits: Some(CodeTraits {
                        pure: Some(true),
                        uses_unsafe: Some(false),
                        uses_async: Some(false),
                        uses_floats: Some(false),
                        external_io: Some(false),
                    }),
                }],
                min_confidence: Some(0.60),
                min_formal_roi: Some(0.35),
            },
            answers: make_triage_answers(
                0.05,
                [
                    (ROUTE_AENEAS_LEAN4, 0.78),
                    (ROUTE_TESTS_ONLY, 0.14),
                    (ROUTE_BOUNDED_KANI, 0.04),
                    (ROUTE_PURE_LEAN4, 0.02),
                    (ROUTE_AENEAS_PLUS_LEAN4, 0.02),
                ],
                0.95,
                0.05,
                0.80,
                0.20,
            ),
            expected: TriageActionWire::TestsOnly,
        },
    ]
}

async fn run_triage_suite() -> (Vec<TriageCaseResult>, usize, usize) {
    let cases = triage_benchmarks();
    let fp = FixtureProvider::new("fixture");
    for case in &cases {
        let req = build_triage_request(&case.bundle)
            .unwrap_or_else(|e| panic!("triage case {} invalid bundle: {e}", case.id));
        fp.record_for_request(&req, case.answers.clone())
            .unwrap_or_else(|e| panic!("triage case {} invalid fixture answers: {e}", case.id));
    }

    let mut results = Vec::with_capacity(cases.len());
    let mut passed = 0usize;
    for case in cases {
        let receipt = triage(&fp, &case.bundle)
            .await
            .unwrap_or_else(|e| panic!("triage case {} failed: {e}", case.id));
        let ok = receipt.action == case.expected;
        if ok {
            passed += 1;
        }
        results.push(TriageCaseResult {
            id: case.id.to_string(),
            expected: case.expected,
            actual: receipt.action,
            route_confidence: receipt.scores.route_confidence,
            formal_roi: receipt.scores.formal_roi,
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
    fn live_decide_limits_stay_within_free_tier_cap() {
        assert_eq!(LIVE_DECIDE_LIMITS.max_rpm, 30);
        assert_eq!(LIVE_DECIDE_LIMITS.max_tpm, 25_000);
        assert_eq!(LIVE_DECIDE_LIMITS.max_rpd, 20);
        assert_eq!(LIVE_DECIDE_LIMITS.max_total_tokens, 17_999);
    }
}
