use std::collections::BTreeMap;

use brain_decide::{
    CalibrationKind, DecisionAnswer, DecisionProvider, DecisionQuestion, DecisionRequest,
    DecisionResponse, DecisionUsage, FixtureProvider, InputBlock, ProviderCapabilities,
};
use brain_verify::{
    build_triage_request, classify_triage, triage, SubjectKind, TriageAction, TriageActionWire,
    VerificationBundle, VerifyError, Q_BLAST_RADIUS, Q_CORE_ISOLABILITY, Q_FORMAL_ROI,
    Q_MISSING_EVIDENCE, Q_ROUTE, Q_SPEC_CLARITY, ROUTE_AENEAS_LEAN4, ROUTE_AENEAS_PLUS_LEAN4,
    ROUTE_BOUNDED_KANI, ROUTE_PURE_LEAN4, ROUTE_TESTS_ONLY, TRIAGE_RECEIPT_SCHEMA,
    VERIFY_RUBRIC_V1,
};

fn sample_bundle() -> VerificationBundle {
    VerificationBundle {
        question: "How should we verify the quota admission kernel?".to_string(),
        subject_kind: SubjectKind::HybridRustAndSpec,
        candidate_claim: Some("admit returns Err on ceiling overflow and never wraps".to_string()),
        blocks: vec![InputBlock::Prose {
            role: None,
            title: None,
            text: "Pure integer arithmetic function with explicit u64 bounds and unit tests."
                .to_string(),
        }],
        min_confidence: Some(0.60),
        min_formal_roi: Some(0.35),
    }
}

fn make_rubric_answer(qid: &str, normalized: f64) -> DecisionAnswer {
    let questions = brain_verify::verify_rubric_v1_questions();
    let levels = match &questions[qid] {
        DecisionQuestion::Rubric { levels, .. } => levels,
        other => panic!("expected rubric for {qid}, got {other:?}"),
    };
    let expected = (normalized * 3.0).clamp(0.0, 3.0);
    let lo = expected.floor() as usize;
    let hi = (lo + 1).min(3);
    let frac = if hi == lo { 0.0 } else { expected - (lo as f64) };
    let mut probs = BTreeMap::new();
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
        probs.insert(i.to_string(), p);
        legend.insert(i.to_string(), desc.clone());
    }
    DecisionAnswer::Rubric {
        expected_score: expected,
        normalized_score: expected / 3.0,
        top_level,
        probabilities: probs,
        legend,
        confidence: best_p,
    }
}

fn make_answers(
    missing_evidence: bool,
    route_conf: f64,
    probs: [(&str, f64); 5],
    roi: f64,
) -> BTreeMap<String, DecisionAnswer> {
    let mut prob_map = BTreeMap::new();
    let mut selected = probs[0].0.to_string();
    let mut best = f64::NEG_INFINITY;
    for (k, v) in probs {
        prob_map.insert(k.to_string(), v);
        if v > best {
            best = v;
            selected = k.to_string();
        }
    }

    let mut answers = BTreeMap::new();
    let missing_prob = if missing_evidence { 0.92 } else { 0.08 };
    answers.insert(
        Q_MISSING_EVIDENCE.to_string(),
        DecisionAnswer::Boolean {
            probability: missing_prob,
            answer: missing_evidence,
            confidence: missing_prob.max(1.0 - missing_prob),
        },
    );
    answers.insert(
        Q_ROUTE.to_string(),
        DecisionAnswer::Choice {
            selected,
            probabilities: prob_map,
            confidence: route_conf,
        },
    );
    answers.insert(
        Q_CORE_ISOLABILITY.to_string(),
        make_rubric_answer(Q_CORE_ISOLABILITY, 0.9),
    );
    answers.insert(
        Q_BLAST_RADIUS.to_string(),
        make_rubric_answer(Q_BLAST_RADIUS, 0.8),
    );
    answers.insert(
        Q_SPEC_CLARITY.to_string(),
        make_rubric_answer(Q_SPEC_CLARITY, 0.85),
    );
    answers.insert(Q_FORMAL_ROI.to_string(), make_rubric_answer(Q_FORMAL_ROI, roi));
    answers
}

#[test]
fn kernel_covers_all_seven_actions() {
    assert_eq!(
        classify_triage(true, 9999, 6000, 0, 0, 0, 10000, 0, 9000, 3500),
        TriageAction::EscalateMissingEvidence
    );
    assert_eq!(
        classify_triage(false, 5999, 6000, 0, 0, 0, 10000, 0, 9000, 3500),
        TriageAction::EscalateLowConfidence
    );
    assert_eq!(
        classify_triage(false, 6000, 6000, 5000, 2000, 1000, 1000, 1000, 9000, 3500),
        TriageAction::TestsOnly
    );
    assert_eq!(
        classify_triage(false, 8000, 6000, 1000, 6000, 1000, 1000, 1000, 2000, 3500),
        TriageAction::BoundedKani
    );
    assert_eq!(
        classify_triage(false, 8000, 6000, 1000, 1000, 6000, 1000, 1000, 3500, 3500),
        TriageAction::PureLean4
    );
    assert_eq!(
        classify_triage(false, 8000, 6000, 1000, 1000, 1000, 6000, 1000, 3500, 3500),
        TriageAction::AeneasLean4
    );
    assert_eq!(
        classify_triage(false, 8000, 6000, 1000, 1000, 1000, 1000, 6000, 3500, 3500),
        TriageAction::AeneasPlusLean4
    );
}

#[test]
fn kernel_tie_breaking_prefers_earlier_conservative_route() {
    assert_eq!(
        classify_triage(false, 9000, 6000, 2000, 2000, 2000, 2000, 2000, 9000, 3500),
        TriageAction::TestsOnly
    );
    assert_eq!(
        classify_triage(false, 9000, 6000, 0, 5000, 5000, 5000, 5000, 9000, 3500),
        TriageAction::BoundedKani
    );
    assert_eq!(
        classify_triage(false, 9000, 6000, 0, 0, 5000, 5000, 5000, 9000, 3500),
        TriageAction::PureLean4
    );
    assert_eq!(
        classify_triage(false, 9000, 6000, 0, 0, 0, 5000, 5000, 9000, 3500),
        TriageAction::AeneasLean4
    );
}

#[test]
fn kernel_roi_downgrade_and_priority_rules() {
    // Missing evidence beats low confidence and strong formal scores.
    assert_eq!(
        classify_triage(true, 100, 9000, 0, 0, 0, 0, 10000, 10000, 3500),
        TriageAction::EscalateMissingEvidence
    );
    // Low ROI downgrades all three Lean/Aeneas routes to TestsOnly.
    assert_eq!(
        classify_triage(false, 9000, 6000, 0, 0, 10000, 0, 0, 3499, 3500),
        TriageAction::TestsOnly
    );
    assert_eq!(
        classify_triage(false, 9000, 6000, 0, 0, 0, 10000, 0, 3499, 3500),
        TriageAction::TestsOnly
    );
    assert_eq!(
        classify_triage(false, 9000, 6000, 0, 0, 0, 0, 10000, 3499, 3500),
        TriageAction::TestsOnly
    );
    // BoundedKani is not downgraded by low formal ROI.
    assert_eq!(
        classify_triage(false, 9000, 6000, 0, 10000, 0, 0, 0, 0, 3500),
        TriageAction::BoundedKani
    );
    // Exact boundary thresholds pass without escalation/downgrade.
    assert_eq!(
        classify_triage(false, 6000, 6000, 0, 0, 0, 9000, 1000, 3500, 3500),
        TriageAction::AeneasLean4
    );
}

#[test]
fn wire_action_serde_round_trip() {
    for (raw, wire) in [
        (
            TriageAction::EscalateMissingEvidence,
            "\"escalate_missing_evidence\"",
        ),
        (
            TriageAction::EscalateLowConfidence,
            "\"escalate_low_confidence\"",
        ),
        (TriageAction::TestsOnly, "\"tests_only\""),
        (TriageAction::BoundedKani, "\"bounded_kani\""),
        (TriageAction::PureLean4, "\"pure_lean4\""),
        (TriageAction::AeneasLean4, "\"aeneas_lean4\""),
        (TriageAction::AeneasPlusLean4, "\"aeneas_plus_lean4\""),
    ] {
        let converted = TriageActionWire::from(raw);
        let json = serde_json::to_string(&converted).unwrap();
        assert_eq!(json, wire);
        let parsed: TriageActionWire = serde_json::from_str(&json).unwrap();
        assert_eq!(TriageAction::from(parsed), raw);
    }
}

#[tokio::test]
async fn fixture_provider_round_trip_all_branches() {
    let bundle = sample_bundle();
    let request = build_triage_request(&bundle).unwrap();
    assert_eq!(request.questions.len(), 6);
    assert!(matches!(
        request.questions.get(Q_MISSING_EVIDENCE),
        Some(DecisionQuestion::Boolean { .. })
    ));
    assert!(matches!(
        request.questions.get(Q_ROUTE),
        Some(DecisionQuestion::Choice { options, .. }) if options.len() == 5
    ));

    let cases = [
        (
            "missing",
            make_answers(
                true,
                0.95,
                [
                    (ROUTE_TESTS_ONLY, 0.05),
                    (ROUTE_BOUNDED_KANI, 0.05),
                    (ROUTE_PURE_LEAN4, 0.05),
                    (ROUTE_AENEAS_LEAN4, 0.80),
                    (ROUTE_AENEAS_PLUS_LEAN4, 0.05),
                ],
                0.9,
            ),
            TriageActionWire::EscalateMissingEvidence,
        ),
        (
            "low_conf",
            make_answers(
                false,
                0.55,
                [
                    (ROUTE_TESTS_ONLY, 0.05),
                    (ROUTE_BOUNDED_KANI, 0.05),
                    (ROUTE_PURE_LEAN4, 0.05),
                    (ROUTE_AENEAS_LEAN4, 0.80),
                    (ROUTE_AENEAS_PLUS_LEAN4, 0.05),
                ],
                0.9,
            ),
            TriageActionWire::EscalateLowConfidence,
        ),
        (
            "tests",
            make_answers(
                false,
                0.85,
                [
                    (ROUTE_TESTS_ONLY, 0.70),
                    (ROUTE_BOUNDED_KANI, 0.10),
                    (ROUTE_PURE_LEAN4, 0.05),
                    (ROUTE_AENEAS_LEAN4, 0.10),
                    (ROUTE_AENEAS_PLUS_LEAN4, 0.05),
                ],
                0.9,
            ),
            TriageActionWire::TestsOnly,
        ),
        (
            "kani",
            make_answers(
                false,
                0.85,
                [
                    (ROUTE_TESTS_ONLY, 0.10),
                    (ROUTE_BOUNDED_KANI, 0.70),
                    (ROUTE_PURE_LEAN4, 0.05),
                    (ROUTE_AENEAS_LEAN4, 0.10),
                    (ROUTE_AENEAS_PLUS_LEAN4, 0.05),
                ],
                0.1,
            ),
            TriageActionWire::BoundedKani,
        ),
        (
            "pure_lean",
            make_answers(
                false,
                0.85,
                [
                    (ROUTE_TESTS_ONLY, 0.05),
                    (ROUTE_BOUNDED_KANI, 0.05),
                    (ROUTE_PURE_LEAN4, 0.75),
                    (ROUTE_AENEAS_LEAN4, 0.10),
                    (ROUTE_AENEAS_PLUS_LEAN4, 0.05),
                ],
                0.7,
            ),
            TriageActionWire::PureLean4,
        ),
        (
            "aeneas",
            make_answers(
                false,
                0.85,
                [
                    (ROUTE_TESTS_ONLY, 0.05),
                    (ROUTE_BOUNDED_KANI, 0.05),
                    (ROUTE_PURE_LEAN4, 0.10),
                    (ROUTE_AENEAS_LEAN4, 0.75),
                    (ROUTE_AENEAS_PLUS_LEAN4, 0.05),
                ],
                0.7,
            ),
            TriageActionWire::AeneasLean4,
        ),
        (
            "aeneas_plus",
            make_answers(
                false,
                0.85,
                [
                    (ROUTE_TESTS_ONLY, 0.05),
                    (ROUTE_BOUNDED_KANI, 0.05),
                    (ROUTE_PURE_LEAN4, 0.05),
                    (ROUTE_AENEAS_LEAN4, 0.10),
                    (ROUTE_AENEAS_PLUS_LEAN4, 0.75),
                ],
                0.7,
            ),
            TriageActionWire::AeneasPlusLean4,
        ),
        (
            "roi_downgrade",
            make_answers(
                false,
                0.90,
                [
                    (ROUTE_TESTS_ONLY, 0.05),
                    (ROUTE_BOUNDED_KANI, 0.05),
                    (ROUTE_PURE_LEAN4, 0.05),
                    (ROUTE_AENEAS_LEAN4, 0.05),
                    (ROUTE_AENEAS_PLUS_LEAN4, 0.80),
                ],
                0.20,
            ),
            TriageActionWire::TestsOnly,
        ),
    ];

    for (label, answers, expected_action) in cases {
        let provider = FixtureProvider::new("fixture-test");
        provider.record_for_request(&request, answers).unwrap();
        let receipt = triage(&provider, &bundle).await.unwrap();
        assert_eq!(receipt.schema, TRIAGE_RECEIPT_SCHEMA, "case {label}");
        assert_eq!(receipt.rubric_version, VERIFY_RUBRIC_V1, "case {label}");
        assert_eq!(receipt.action, expected_action, "case {label}");
        assert_eq!(receipt.provider, "fixture-test", "case {label}");
        assert_eq!(
            receipt.calibration,
            CalibrationKind::DeterministicFixture,
            "case {label}"
        );
        assert_eq!(receipt.bundle_digest.len(), 64, "case {label}");
    }
}

#[tokio::test]
async fn bundle_validation_rejects_bad_inputs() {
    let provider = FixtureProvider::new("fixture");

    let mut b = sample_bundle();
    b.question = "   ".into();
    assert!(matches!(
        triage(&provider, &b).await,
        Err(VerifyError::InvalidBundle(_))
    ));

    let mut b = sample_bundle();
    b.candidate_claim = Some("  ".into());
    assert!(matches!(
        triage(&provider, &b).await,
        Err(VerifyError::InvalidBundle(_))
    ));

    let mut b = sample_bundle();
    b.blocks.clear();
    assert!(matches!(
        triage(&provider, &b).await,
        Err(VerifyError::InvalidBundle(_))
    ));

    for bad_thresh in [f64::NAN, f64::INFINITY, -0.01, 1.01] {
        let mut b = sample_bundle();
        b.min_confidence = Some(bad_thresh);
        assert!(matches!(
            triage(&provider, &b).await,
            Err(VerifyError::InvalidBundle(_))
        ));

        let mut b = sample_bundle();
        b.min_formal_roi = Some(bad_thresh);
        assert!(matches!(
            triage(&provider, &b).await,
            Err(VerifyError::InvalidBundle(_))
        ));
    }

    let unknown_field = r#"{
        "question": "q",
        "subject_kind": "rust_code",
        "blocks": [{"kind": "prose", "text": "hello"}],
        "bogus": true
    }"#;
    assert!(serde_json::from_str::<VerificationBundle>(unknown_field).is_err());
}

struct BadProvider(BTreeMap<String, DecisionAnswer>);

#[async_trait::async_trait]
impl DecisionProvider for BadProvider {
    fn name(&self) -> &str {
        "bad"
    }
    fn model(&self) -> &str {
        "bad-model"
    }
    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            max_questions: 100,
            supports_images: false,
            supports_documents: false,
            zero_output_tokens: true,
        }
    }
    async fn decide(&self, req: &DecisionRequest) -> brain_decide::Result<DecisionResponse> {
        Ok(DecisionResponse {
            provider: "bad".into(),
            model: "bad-model".into(),
            calibration: CalibrationKind::DeterministicFixture,
            render_format: brain_decide::RenderFormat::StructuredXml,
            input_digest: req.input_digest(),
            answers: self.0.clone(),
            usage: DecisionUsage::default(),
        })
    }
}

#[tokio::test]
async fn triage_rejects_malformed_provider_answers() {
    let bundle = sample_bundle();
    // Missing answers
    let err = triage(&BadProvider(BTreeMap::new()), &bundle)
        .await
        .unwrap_err();
    assert!(matches!(err, VerifyError::ProviderWire(_)));

    // Non-finite ROI score
    let mut ans = make_answers(
        false,
        0.9,
        [
            (ROUTE_TESTS_ONLY, 0.2),
            (ROUTE_BOUNDED_KANI, 0.2),
            (ROUTE_PURE_LEAN4, 0.2),
            (ROUTE_AENEAS_LEAN4, 0.2),
            (ROUTE_AENEAS_PLUS_LEAN4, 0.2),
        ],
        f64::NAN,
    );
    let err = triage(&BadProvider(ans.clone()), &bundle)
        .await
        .unwrap_err();
    assert!(matches!(err, VerifyError::ProviderWire(_)));

    // Missing route option probability
    ans.insert(Q_FORMAL_ROI.to_string(), make_rubric_answer(Q_FORMAL_ROI, 0.8));
    if let Some(DecisionAnswer::Choice { probabilities, .. }) = ans.get_mut(Q_ROUTE) {
        probabilities.remove(ROUTE_PURE_LEAN4);
    }
    let err = triage(&BadProvider(ans), &bundle).await.unwrap_err();
    assert!(matches!(err, VerifyError::ProviderWire(_)));

    // Wrong input_digest
    struct WrongDigestProvider(BTreeMap<String, DecisionAnswer>);
    #[async_trait::async_trait]
    impl DecisionProvider for WrongDigestProvider {
        fn name(&self) -> &str { "wrong-digest" }
        fn model(&self) -> &str { "wrong" }
        fn capabilities(&self) -> ProviderCapabilities {
            ProviderCapabilities {
                max_questions: 100,
                supports_images: false,
                supports_documents: false,
                zero_output_tokens: true,
            }
        }
        async fn decide(&self, _request: &DecisionRequest) -> brain_decide::Result<DecisionResponse> {
            Ok(DecisionResponse {
                provider: self.name().into(),
                model: self.model().into(),
                calibration: CalibrationKind::DeterministicFixture,
                render_format: brain_decide::RenderFormat::StructuredXml,
                input_digest: "00".repeat(32),
                answers: self.0.clone(),
                usage: DecisionUsage::default(),
            })
        }
    }
    let valid_ans = make_answers(
        false,
        0.9,
        [
            (ROUTE_TESTS_ONLY, 0.05),
            (ROUTE_BOUNDED_KANI, 0.05),
            (ROUTE_PURE_LEAN4, 0.1),
            (ROUTE_AENEAS_LEAN4, 0.75),
            (ROUTE_AENEAS_PLUS_LEAN4, 0.05),
        ],
        0.8,
    );
    let err = triage(&WrongDigestProvider(valid_ans.clone()), &bundle)
        .await
        .unwrap_err();
    assert!(matches!(err, VerifyError::ProviderWire(_)));

    // Contradictory Boolean (prob=0.99, answer=false)
    let mut bad = valid_ans.clone();
    bad.insert(
        Q_MISSING_EVIDENCE.to_string(),
        DecisionAnswer::Boolean {
            probability: 0.99,
            answer: false,
            confidence: 0.99,
        },
    );
    assert!(matches!(
        triage(&BadProvider(bad), &bundle).await.unwrap_err(),
        VerifyError::ProviderWire(_)
    ));

    // Out-of-range confidence (1.2)
    let mut bad = valid_ans.clone();
    if let Some(DecisionAnswer::Choice { confidence, .. }) = bad.get_mut(Q_ROUTE) {
        *confidence = 1.2;
    }
    assert!(matches!(
        triage(&BadProvider(bad), &bundle).await.unwrap_err(),
        VerifyError::ProviderWire(_)
    ));

    // Extra option in route choice
    let mut bad = valid_ans.clone();
    if let Some(DecisionAnswer::Choice { probabilities, .. }) = bad.get_mut(Q_ROUTE) {
        probabilities.insert("bogus_route".into(), 0.0);
    }
    assert!(matches!(
        triage(&BadProvider(bad), &bundle).await.unwrap_err(),
        VerifyError::ProviderWire(_)
    ));

    // Unnormalized route distribution
    let mut bad = valid_ans.clone();
    if let Some(DecisionAnswer::Choice { probabilities, .. }) = bad.get_mut(Q_ROUTE) {
        *probabilities.get_mut(ROUTE_AENEAS_LEAN4).unwrap() = 0.2;
    }
    assert!(matches!(
        triage(&BadProvider(bad), &bundle).await.unwrap_err(),
        VerifyError::ProviderWire(_)
    ));

    // Non-maximal selected route
    let mut bad = valid_ans;
    if let Some(DecisionAnswer::Choice { selected, .. }) = bad.get_mut(Q_ROUTE) {
        *selected = ROUTE_TESTS_ONLY.into();
    }
    assert!(matches!(
        triage(&BadProvider(bad), &bundle).await.unwrap_err(),
        VerifyError::ProviderWire(_)
    ));
}

#[tokio::test]
async fn triage_many_compares_models_fail_closed_and_preflights_all() {
    use brain_verify::{
        adjudicate_triage_pair, triage_many, TriageAction, TriageActionWire,
        TriagePairConsensus, TriagePairConsensusWire, TRIAGE_COMPARE_SCHEMA,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    // 1. Pure pairwise adjudication kernel invariants.
    assert_eq!(
        adjudicate_triage_pair(TriageAction::AeneasLean4, TriageAction::AeneasLean4),
        TriagePairConsensus::Agreed(TriageAction::AeneasLean4)
    );
    assert_eq!(
        adjudicate_triage_pair(TriageAction::TestsOnly, TriageAction::AeneasLean4),
        TriagePairConsensus::DisagreedConservative(TriageAction::AeneasLean4)
    );
    assert_eq!(
        adjudicate_triage_pair(TriageAction::AeneasLean4, TriageAction::EscalateLowConfidence),
        TriagePairConsensus::Escalated(TriageAction::EscalateLowConfidence)
    );
    assert_eq!(
        adjudicate_triage_pair(
            TriageAction::EscalateLowConfidence,
            TriageAction::EscalateMissingEvidence
        ),
        TriagePairConsensus::Escalated(TriageAction::EscalateMissingEvidence)
    );

    struct FixedTriageProvider {
        name: &'static str,
        answers: BTreeMap<String, DecisionAnswer>,
        hits: Arc<AtomicUsize>,
    }
    #[async_trait::async_trait]
    impl DecisionProvider for FixedTriageProvider {
        fn name(&self) -> &str {
            self.name
        }
        fn model(&self) -> &str {
            "mock"
        }
        fn capabilities(&self) -> brain_decide::ProviderCapabilities {
            brain_decide::ProviderCapabilities {
                max_questions: 100,
                supports_images: false,
                supports_documents: false,
                zero_output_tokens: true,
            }
        }
        async fn decide(
            &self,
            request: &brain_decide::DecisionRequest,
        ) -> brain_decide::Result<brain_decide::DecisionResponse> {
            self.hits.fetch_add(1, Ordering::SeqCst);
            Ok(brain_decide::DecisionResponse {
                provider: self.name.into(),
                model: "mock".into(),
                calibration: brain_decide::CalibrationKind::NativeDecisionApi,
                render_format: request.render_format.unwrap_or_default(),
                input_digest: request.input_digest(),
                answers: self.answers.clone(),
                usage: brain_decide::DecisionUsage {
                    input_tokens: 100,
                    output_tokens: 0,
                    latency_ms: 5,
                },
            })
        }
    }

    struct FailPreflightProvider;
    #[async_trait::async_trait]
    impl DecisionProvider for FailPreflightProvider {
        fn name(&self) -> &str {
            "unconfigured"
        }
        fn model(&self) -> &str {
            "none"
        }
        fn capabilities(&self) -> brain_decide::ProviderCapabilities {
            brain_decide::ProviderCapabilities {
                max_questions: 100,
                supports_images: false,
                supports_documents: false,
                zero_output_tokens: true,
            }
        }
        fn preflight(&self, _request: &brain_decide::DecisionRequest) -> brain_decide::Result<()> {
            Err(brain_decide::DecideError::MissingCredentials {
                provider: "unconfigured".into(),
                detail: "no key".into(),
            })
        }
        async fn decide(
            &self,
            _request: &brain_decide::DecisionRequest,
        ) -> brain_decide::Result<brain_decide::DecisionResponse> {
            panic!("must never execute after preflight failure")
        }
    }

    let bundle = sample_bundle();
    let ans_tests = make_answers(
        false,
        0.80,
        [
            (ROUTE_TESTS_ONLY, 0.80),
            (ROUTE_BOUNDED_KANI, 0.05),
            (ROUTE_PURE_LEAN4, 0.05),
            (ROUTE_AENEAS_LEAN4, 0.05),
            (ROUTE_AENEAS_PLUS_LEAN4, 0.05),
        ],
        0.8,
    );
    let ans_aeneas = make_answers(
        false,
        0.75,
        [
            (ROUTE_TESTS_ONLY, 0.05),
            (ROUTE_BOUNDED_KANI, 0.05),
            (ROUTE_PURE_LEAN4, 0.10),
            (ROUTE_AENEAS_LEAN4, 0.75),
            (ROUTE_AENEAS_PLUS_LEAN4, 0.05),
        ],
        0.8,
    );

    // Zero calls when second provider fails preflight.
    let hits_a = Arc::new(AtomicUsize::new(0));
    let pa: Arc<dyn DecisionProvider> = Arc::new(FixedTriageProvider {
        name: "gemini",
        answers: ans_tests.clone(),
        hits: Arc::clone(&hits_a),
    });
    let pb_bad: Arc<dyn DecisionProvider> = Arc::new(FailPreflightProvider);
    assert!(triage_many(vec![pa, pb_bad], &bundle).await.is_err());
    assert_eq!(hits_a.load(Ordering::SeqCst), 0);

    // Disagreement picks stronger verification route conservatively.
    let pa2: Arc<dyn DecisionProvider> = Arc::new(FixedTriageProvider {
        name: "gemini",
        answers: ans_tests,
        hits: Arc::new(AtomicUsize::new(0)),
    });
    let pb2: Arc<dyn DecisionProvider> = Arc::new(FixedTriageProvider {
        name: "openai",
        answers: ans_aeneas,
        hits: Arc::new(AtomicUsize::new(0)),
    });
    let multi = triage_many(vec![pa2, pb2], &bundle).await.unwrap();
    assert_eq!(multi.schema, TRIAGE_COMPARE_SCHEMA);
    assert!(!multi.unanimous_action);
    assert_eq!(multi.consensus_action, TriageActionWire::AeneasLean4);
    assert_eq!(
        multi.pair_consensus,
        Some(TriagePairConsensusWire::DisagreedConservative(
            TriageActionWire::AeneasLean4
        ))
    );
    assert_eq!(multi.total_input_tokens, 200);
}
