//! Pinned `VERIFY_RUBRIC_V1` closed-set triage battery and `DecisionProvider` driver.

use std::collections::BTreeMap;

use brain_decide::{
    CalibrationKind, DecisionAnswer, DecisionProvider, DecisionQuestion, DecisionRequest,
    DecisionUsage, InputBlock, ProseRole,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{Result, VerifyError};
use crate::triage_kernel::{classify_triage, TriageAction};

pub const TRIAGE_RECEIPT_SCHEMA: &str = "brain-verify/triage-receipt@1";
pub const VERIFY_RUBRIC_V1: &str = "verify-rubric@1";
pub const DEFAULT_MIN_CONFIDENCE: f64 = 0.60;
pub const DEFAULT_MIN_FORMAL_ROI: f64 = 0.35;

pub const Q_MISSING_EVIDENCE: &str = "missing_evidence";
pub const Q_ROUTE: &str = "route";
pub const Q_CORE_ISOLABILITY: &str = "core_isolability";
pub const Q_BLAST_RADIUS: &str = "blast_radius";
pub const Q_SPEC_CLARITY: &str = "spec_clarity";
pub const Q_FORMAL_ROI: &str = "formal_roi";

pub const ROUTE_TESTS_ONLY: &str = "tests_only";
pub const ROUTE_BOUNDED_KANI: &str = "bounded_kani";
pub const ROUTE_PURE_LEAN4: &str = "pure_lean4";
pub const ROUTE_AENEAS_LEAN4: &str = "aeneas_lean4";
pub const ROUTE_AENEAS_PLUS_LEAN4: &str = "aeneas_plus_lean4";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SubjectKind {
    RustCode,
    DesignOrSpec,
    HybridRustAndSpec,
}

impl SubjectKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::RustCode => "rust_code",
            Self::DesignOrSpec => "design_or_spec",
            Self::HybridRustAndSpec => "hybrid_rust_and_spec",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TriageActionWire {
    EscalateMissingEvidence,
    EscalateLowConfidence,
    TestsOnly,
    BoundedKani,
    PureLean4,
    AeneasLean4,
    AeneasPlusLean4,
}

impl From<TriageAction> for TriageActionWire {
    fn from(value: TriageAction) -> Self {
        match value {
            TriageAction::EscalateMissingEvidence => Self::EscalateMissingEvidence,
            TriageAction::EscalateLowConfidence => Self::EscalateLowConfidence,
            TriageAction::TestsOnly => Self::TestsOnly,
            TriageAction::BoundedKani => Self::BoundedKani,
            TriageAction::PureLean4 => Self::PureLean4,
            TriageAction::AeneasLean4 => Self::AeneasLean4,
            TriageAction::AeneasPlusLean4 => Self::AeneasPlusLean4,
        }
    }
}

impl From<TriageActionWire> for TriageAction {
    fn from(value: TriageActionWire) -> Self {
        match value {
            TriageActionWire::EscalateMissingEvidence => Self::EscalateMissingEvidence,
            TriageActionWire::EscalateLowConfidence => Self::EscalateLowConfidence,
            TriageActionWire::TestsOnly => Self::TestsOnly,
            TriageActionWire::BoundedKani => Self::BoundedKani,
            TriageActionWire::PureLean4 => Self::PureLean4,
            TriageActionWire::AeneasLean4 => Self::AeneasLean4,
            TriageActionWire::AeneasPlusLean4 => Self::AeneasPlusLean4,
        }
    }
}

impl std::fmt::Debug for TriageAction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::EscalateMissingEvidence => "EscalateMissingEvidence",
            Self::EscalateLowConfidence => "EscalateLowConfidence",
            Self::TestsOnly => "TestsOnly",
            Self::BoundedKani => "BoundedKani",
            Self::PureLean4 => "PureLean4",
            Self::AeneasLean4 => "AeneasLean4",
            Self::AeneasPlusLean4 => "AeneasPlusLean4",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VerificationBundle {
    pub question: String,
    pub subject_kind: SubjectKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate_claim: Option<String>,
    pub blocks: Vec<InputBlock>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_confidence: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_formal_roi: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TriageScores {
    pub missing_evidence: bool,
    pub missing_evidence_prob: f64,
    pub route_confidence: f64,
    pub route_probabilities: BTreeMap<String, f64>,
    pub core_isolability: f64,
    pub blast_radius: f64,
    pub spec_clarity: f64,
    pub formal_roi: f64,
    pub min_confidence: f64,
    pub min_formal_roi: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TriageReceipt {
    pub schema: String,
    pub rubric_version: String,
    pub bundle_digest: String,
    pub action: TriageActionWire,
    pub scores: TriageScores,
    pub provider: String,
    pub model: String,
    pub calibration: CalibrationKind,
    pub answers: BTreeMap<String, DecisionAnswer>,
    pub usage: DecisionUsage,
}

fn validate_unit_threshold(value: f64, name: &str) -> Result<f64> {
    if !value.is_finite() || !(0.0..=1.0).contains(&value) {
        return Err(VerifyError::InvalidBundle(format!(
            "{name} must be finite in [0.0, 1.0], got {value}"
        )));
    }
    Ok(value)
}

fn validate_bundle(bundle: &VerificationBundle) -> Result<(f64, f64)> {
    if bundle.question.trim().is_empty() {
        return Err(VerifyError::InvalidBundle(
            "question must not be empty".into(),
        ));
    }
    if let Some(claim) = &bundle.candidate_claim {
        if claim.trim().is_empty() {
            return Err(VerifyError::InvalidBundle(
                "candidate_claim must not be blank when provided".into(),
            ));
        }
    }
    if bundle.blocks.is_empty() {
        return Err(VerifyError::InvalidBundle(
            "blocks must contain at least one InputBlock".into(),
        ));
    }
    for (idx, block) in bundle.blocks.iter().enumerate() {
        block
            .validate(idx)
            .map_err(|e| VerifyError::InvalidBundle(e.to_string()))?;
    }
    let min_conf = validate_unit_threshold(
        bundle.min_confidence.unwrap_or(DEFAULT_MIN_CONFIDENCE),
        "min_confidence",
    )?;
    let min_roi = validate_unit_threshold(
        bundle.min_formal_roi.unwrap_or(DEFAULT_MIN_FORMAL_ROI),
        "min_formal_roi",
    )?;
    Ok((min_conf, min_roi))
}

fn compute_bundle_digest(bundle: &VerificationBundle, min_conf: f64, min_roi: f64) -> String {
    let payload = serde_json::json!({
        "rubric_version": VERIFY_RUBRIC_V1,
        "question": bundle.question,
        "subject_kind": bundle.subject_kind,
        "candidate_claim": bundle.candidate_claim,
        "blocks": bundle.blocks,
        "min_confidence": min_conf,
        "min_formal_roi": min_roi,
    });
    let bytes = serde_json::to_vec(&payload).unwrap_or_default();
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

/// Construct the pinned `VERIFY_RUBRIC_V1` closed-set question battery.
pub fn verify_rubric_v1_questions() -> BTreeMap<String, DecisionQuestion> {
    let mut route_options = BTreeMap::new();
    route_options.insert(
        ROUTE_AENEAS_LEAN4.to_string(),
        "Pure, safe, isolated Rust kernel whose implementation should be extracted directly via Charon and Aeneas into Lean 4.".to_string(),
    );
    route_options.insert(
        ROUTE_AENEAS_PLUS_LEAN4.to_string(),
        "Hybrid task requiring both Aeneas extraction of a pure Rust kernel and a separate Lean 4 specification/model theorem linking code to design invariants.".to_string(),
    );
    route_options.insert(
        ROUTE_BOUNDED_KANI.to_string(),
        "Small finite Rust state or arithmetic bound best checked with bounded model checking (Kani) rather than full deductive proof.".to_string(),
    );
    route_options.insert(
        ROUTE_PURE_LEAN4.to_string(),
        "Design, protocol, math bound, or abstract specification with no Rust implementation needing direct extraction.".to_string(),
    );
    route_options.insert(
        ROUTE_TESTS_ONLY.to_string(),
        "I/O-heavy, UI, external-service, under-specified, or low-blast-radius work best validated with targeted unit/integration/property tests.".to_string(),
    );

    let mut q = BTreeMap::new();
    q.insert(
        Q_MISSING_EVIDENCE.to_string(),
        DecisionQuestion::Boolean {
            instructions: "Is key evidence (code body, specification, boundary assumptions, or failure modes) missing so recommending a verification route would be premature?".to_string(),
            true_description: Some("Critical code, contract, or boundary details are absent.".to_string()),
            false_description: Some("Provided blocks contain sufficient evidence to route verification.".to_string()),
        },
    );
    q.insert(
        Q_ROUTE.to_string(),
        DecisionQuestion::Choice {
            instructions: "Select the single most appropriate verification route for the subject and candidate claim.".to_string(),
            options: route_options,
        },
    );
    q.insert(
        Q_CORE_ISOLABILITY.to_string(),
        DecisionQuestion::Rubric {
            instructions: "How cleanly can the decision-bearing core logic be isolated from I/O, async, unsafe, and external dependencies?".to_string(),
            levels: vec![
                "Entangled with I/O, network, unsafe, or non-deterministic runtime state.".to_string(),
                "Partially separable, but requires heavy mocking or architectural refactoring.".to_string(),
                "Mostly separable into a small pure core with thin adapter glue.".to_string(),
                "Already a pure, deterministic core suitable for direct extraction or specification.".to_string(),
            ],
        },
    );
    q.insert(
        Q_BLAST_RADIUS.to_string(),
        DecisionQuestion::Rubric {
            instructions: "What is the failure blast radius if the core logic or invariant is subtly wrong?".to_string(),
            levels: vec![
                "Cosmetic or trivially reversible local defect.".to_string(),
                "Localized bug caught quickly with low recovery cost.".to_string(),
                "Significant correctness, data-consistency, or reliability impact.".to_string(),
                "Safety, security, irreversible data-loss, or trust-boundary failure.".to_string(),
            ],
        },
    );
    q.insert(
        Q_SPEC_CLARITY.to_string(),
        DecisionQuestion::Rubric {
            instructions: "How precise and falsifiable is the candidate claim or contract (quantifiers, bounds, units, error paths)?".to_string(),
            levels: vec![
                "Vague intent with no falsifiable statement or boundary.".to_string(),
                "Informal requirement missing edge cases or error semantics.".to_string(),
                "Mostly precise statement with minor unstated assumptions.".to_string(),
                "Exact, falsifiable contract with explicit inputs, units, bounds, and failure paths.".to_string(),
            ],
        },
    );
    q.insert(
        Q_FORMAL_ROI.to_string(),
        DecisionQuestion::Rubric {
            instructions: "Given blast radius, core isolability, and spec clarity, what is the expected return on investment of formal proof over tests alone?".to_string(),
            levels: vec![
                "Poor ROI: tests or review cover the risk far more cheaply.".to_string(),
                "Marginal ROI: bounded checks may help, full proof is likely excessive.".to_string(),
                "Good ROI: a small targeted proof closes hard-to-test edge cases.".to_string(),
                "High ROI: proof is durable, tractable, and eliminates high-impact defect classes.".to_string(),
            ],
        },
    );
    q
}

/// Build the exact `DecisionRequest` sent by [`triage`] for a validated bundle.
/// Useful for callers registering deterministic fixtures with `FixtureProvider`.
pub fn build_triage_request(bundle: &VerificationBundle) -> Result<DecisionRequest> {
    let _ = validate_bundle(bundle)?;

    let mut header = format!(
        "subject_kind: {}\nquestion: {}",
        bundle.subject_kind.as_str(),
        bundle.question.trim()
    );
    if let Some(claim) = &bundle.candidate_claim {
        header.push_str(&format!("\ncandidate_claim: {}", claim.trim()));
    }

    let mut blocks = Vec::with_capacity(bundle.blocks.len() + 1);
    blocks.push(InputBlock::Prose {
        role: Some(ProseRole::Question),
        title: Some("Verification Triage Context".to_string()),
        text: header,
    });
    blocks.extend(bundle.blocks.iter().cloned());

    let request = DecisionRequest {
        blocks,
        questions: verify_rubric_v1_questions(),
        render_format: None,
    };
    request.validate()?;
    Ok(request)
}

fn to_bp(value: f64, label: &str) -> Result<u16> {
    if !value.is_finite() {
        return Err(VerifyError::ProviderWire(format!(
            "non-finite value for {label}: {value}"
        )));
    }
    Ok((value.clamp(0.0, 1.0) * 10_000.0).round() as u16)
}

fn extract_rubric(answers: &BTreeMap<String, DecisionAnswer>, qid: &str) -> Result<f64> {
    match answers.get(qid) {
        Some(DecisionAnswer::Rubric {
            normalized_score,
            expected_score,
            confidence,
            ..
        }) => {
            if !normalized_score.is_finite()
                || !expected_score.is_finite()
                || !confidence.is_finite()
            {
                return Err(VerifyError::ProviderWire(format!(
                    "rubric answer {qid:?} contains non-finite scores"
                )));
            }
            Ok(*normalized_score)
        }
        Some(_) => Err(VerifyError::ProviderWire(format!(
            "expected rubric answer for {qid:?}"
        ))),
        None => Err(VerifyError::ProviderWire(format!(
            "provider response missing answer for {qid:?}"
        ))),
    }
}

fn extract_route_prob(probs: &BTreeMap<String, f64>, key: &str) -> Result<u16> {
    let val = probs.get(key).copied().ok_or_else(|| {
        VerifyError::ProviderWire(format!("route choice missing option probability {key:?}"))
    })?;
    to_bp(val, &format!("route.probabilities.{key}"))
}

/// Evaluate a [`VerificationBundle`] against `provider` using the pinned
/// `VERIFY_RUBRIC_V1` question battery and route via [`classify_triage`].
pub async fn triage(
    provider: &dyn DecisionProvider,
    bundle: &VerificationBundle,
) -> Result<TriageReceipt> {
    let (min_conf, min_roi) = validate_bundle(bundle)?;
    let bundle_digest = compute_bundle_digest(bundle, min_conf, min_roi);
    let request = build_triage_request(bundle)?;
    let response = provider.decide(&request).await?;

    let (missing_evidence, missing_evidence_prob) = match response.answers.get(Q_MISSING_EVIDENCE) {
        Some(DecisionAnswer::Boolean {
            probability,
            answer,
            confidence,
        }) => {
            if !probability.is_finite() || !confidence.is_finite() {
                return Err(VerifyError::ProviderWire(
                    "missing_evidence boolean answer contains non-finite values".into(),
                ));
            }
            (*answer, *probability)
        }
        Some(_) => {
            return Err(VerifyError::ProviderWire(
                "expected boolean answer for missing_evidence".into(),
            ));
        }
        None => {
            return Err(VerifyError::ProviderWire(
                "provider response missing answer for missing_evidence".into(),
            ));
        }
    };

    let (route_confidence, route_probabilities) = match response.answers.get(Q_ROUTE) {
        Some(DecisionAnswer::Choice {
            probabilities,
            confidence,
            ..
        }) => {
            if !confidence.is_finite() {
                return Err(VerifyError::ProviderWire(
                    "route choice answer contains non-finite confidence".into(),
                ));
            }
            (confidence.clamp(0.0, 1.0), probabilities.clone())
        }
        Some(_) => {
            return Err(VerifyError::ProviderWire(
                "expected choice answer for route".into(),
            ));
        }
        None => {
            return Err(VerifyError::ProviderWire(
                "provider response missing answer for route".into(),
            ));
        }
    };

    let p_tests_bp = extract_route_prob(&route_probabilities, ROUTE_TESTS_ONLY)?;
    let p_kani_bp = extract_route_prob(&route_probabilities, ROUTE_BOUNDED_KANI)?;
    let p_lean_bp = extract_route_prob(&route_probabilities, ROUTE_PURE_LEAN4)?;
    let p_aeneas_bp = extract_route_prob(&route_probabilities, ROUTE_AENEAS_LEAN4)?;
    let p_both_bp = extract_route_prob(&route_probabilities, ROUTE_AENEAS_PLUS_LEAN4)?;

    let core_isolability = extract_rubric(&response.answers, Q_CORE_ISOLABILITY)?;
    let blast_radius = extract_rubric(&response.answers, Q_BLAST_RADIUS)?;
    let spec_clarity = extract_rubric(&response.answers, Q_SPEC_CLARITY)?;
    let formal_roi = extract_rubric(&response.answers, Q_FORMAL_ROI)?;

    let route_conf_bp = to_bp(route_confidence, "route.confidence")?;
    let min_conf_bp = to_bp(min_conf, "min_confidence")?;
    let roi_bp = to_bp(formal_roi, "formal_roi.normalized_score")?;
    let min_formal_roi_bp = to_bp(min_roi, "min_formal_roi")?;

    let action = classify_triage(
        missing_evidence,
        route_conf_bp,
        min_conf_bp,
        p_tests_bp,
        p_kani_bp,
        p_lean_bp,
        p_aeneas_bp,
        p_both_bp,
        roi_bp,
        min_formal_roi_bp,
    );

    Ok(TriageReceipt {
        schema: TRIAGE_RECEIPT_SCHEMA.to_string(),
        rubric_version: VERIFY_RUBRIC_V1.to_string(),
        bundle_digest,
        action: action.into(),
        scores: TriageScores {
            missing_evidence,
            missing_evidence_prob: missing_evidence_prob.clamp(0.0, 1.0),
            route_confidence,
            route_probabilities,
            core_isolability: core_isolability.clamp(0.0, 1.0),
            blast_radius: blast_radius.clamp(0.0, 1.0),
            spec_clarity: spec_clarity.clamp(0.0, 1.0),
            formal_roi: formal_roi.clamp(0.0, 1.0),
            min_confidence: min_conf,
            min_formal_roi: min_roi,
        },
        provider: response.provider,
        model: response.model,
        calibration: response.calibration,
        answers: response.answers,
        usage: response.usage,
    })
}
