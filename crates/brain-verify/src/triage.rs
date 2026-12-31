//! `VERIFY_RUBRIC_V2` (`verify-rubric@2`): Rust-scoped spec-driven verification
//! triage built on 15 atomic positive-polarity Boolean E-nodes, strict
//! `zero_output_tokens == true` provider preflight, total per-kind contract
//! status classification, mandatory-vs-advisory obligation generation, and the
//! Aeneas-verified `triage_kernel`.
//!
//! All provider probabilities are **uncalibrated provider estimates evaluated
//! against provisional thresholds** (`uncertain_band: (3_500, 6_500)` bps,
//! `max_spread_bps: 2_500`) until a held-out labeled Rust benchmark exists.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use brain_decide::{
    adjudicate_boolean_pair, decide_many, prob_to_bps, validate_profile_list, CalibrationKind,
    DecisionAnswer, DecisionProvider, DecisionQuestion, DecisionRequest, DecisionResponse,
    DecisionUsage, InputBlock, PairVerdict, ProseRole,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{Result, VerifyError};
use crate::rust_ir::{
    has_any_check, CheckEvidence, CheckKindCounts, CoverageState, IncompleteReason, Obs,
    RustIrReport,
};
use crate::triage_kernel::{
    eval_triage_v2, obligation_precedes, pool_signal_pair, Coverage, KernelChecks, ObsLoops,
    ObsU32, ScoreOut, Signal, TriageKernelInput,
};

pub const VERIFY_RUBRIC_V2: &str = "verify-rubric@2";
pub const TRIAGE_RECEIPT_SCHEMA_V2: &str = "brain-verify/triage-receipt@2";
pub const TRIAGE_COMPARE_SCHEMA_V2: &str = "brain-verify/triage-compare@2";
pub const DEFAULT_MAX_SPREAD_BPS: u16 = 2_500;
pub const UNCERTAIN_LOW_BPS: u16 = 3_500;
pub const UNCERTAIN_HIGH_BPS: u16 = 6_500;
pub const MAX_AGENT_QUESTIONS: usize = 32;

// Pinned 15 atomic positive-polarity Boolean QIDs.
pub const Q_SPEC_COVERS_DOC_SAFETY: &str = "q_spec_covers_doc_safety";
pub const Q_SPEC_COVERS_DOC_PANICS: &str = "q_spec_covers_doc_panics";
pub const Q_SPEC_COVERS_SURVIVING_CHECKS: &str = "q_spec_covers_surviving_checks";
pub const Q_SPEC_NON_VACUOUS_INTENT: &str = "q_spec_non_vacuous_intent";
pub const Q_POSTCOND_REJECTS_TRIVIAL: &str = "q_postcond_rejects_trivial";
pub const Q_NEEDS_PURE_CORE_REFACTOR: &str = "q_needs_pure_core_refactor";
pub const Q_HAS_EXECUTABLE_ORACLE: &str = "q_has_executable_oracle";
pub const Q_HAS_METAMORPHIC_LAW: &str = "q_has_metamorphic_law";
pub const Q_MODEL_PRESERVES_SEMANTICS: &str = "q_model_preserves_semantics";
pub const Q_PAYOFF_CHECK_ELISION: &str = "q_payoff_check_elision";
pub const Q_PAYOFF_HALTING_CRITICAL: &str = "q_payoff_halting_critical";
pub const Q_PAYOFF_RETRY_OR_BUDGET: &str = "q_payoff_retry_or_budget";
pub const Q_PAYOFF_FAST_PATH_ALGO: &str = "q_payoff_fast_path_algo";
pub const Q_PAYOFF_UPSTREAM_INVARIANT: &str = "q_payoff_upstream_invariant";
pub const Q_HIGH_BLAST_RADIUS: &str = "q_high_blast_radius";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DomainSpec {
    Unrestricted,
    Restricted {
        requires: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lean_domain_pred: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PanicKind {
    DivByZero,
    Overflow,
    Bounds,
    ExplicitPanic,
    UnwrapOrExpect,
    Other,
}

impl PanicKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::DivByZero => "div_by_zero",
            Self::Overflow => "overflow",
            Self::Bounds => "bounds",
            Self::ExplicitPanic => "explicit_panic",
            Self::UnwrapOrExpect => "unwrap_or_expect",
            Self::Other => "other",
        }
    }

    pub fn count_in(self, c: &CheckKindCounts) -> u32 {
        match self {
            Self::DivByZero => c.div_by_zero,
            Self::Overflow => c.overflow,
            Self::Bounds => c.bounds,
            Self::ExplicitPanic => c.explicit_panic,
            Self::UnwrapOrExpect => c.unwrap_or_expect,
            Self::Other => c.other,
        }
    }

    pub const ALL: [PanicKind; 6] = [
        Self::DivByZero,
        Self::Overflow,
        Self::Bounds,
        Self::ExplicitPanic,
        Self::UnwrapOrExpect,
        Self::Other,
    ];
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", content = "allowed", rename_all = "snake_case", deny_unknown_fields)]
pub enum PanicPolicy {
    NoPanic,
    AllowedPanics(Vec<PanicKind>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PayoffKind {
    CheckElision,
    Halting,
    EnvelopeOrRetry,
    UpstackRefinement,
    Safety,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TargetGuarantees {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub precondition_witness: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normal_return_reachability: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bounded_check_depth: Option<u32>,
    #[serde(default)]
    pub totality_no_panic: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub termination_measure: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step_count_bound: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refinement_spec: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WrapperSpec {
    pub path: String,
    pub symbol: String,
    #[serde(default)]
    pub assumed_correspondence: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProofGoalSpec {
    pub intent: String,
    pub domain: DomainSpec,
    #[serde(default)]
    pub ensures: Vec<String>,
    pub panic_policy: PanicPolicy,
    #[serde(default)]
    pub intended_payoffs: Vec<PayoffKind>,
    #[serde(default)]
    pub guarantees: TargetGuarantees,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_wrapper: Option<WrapperSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentBooleanSpec {
    pub instructions: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub true_description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub false_description: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PrecondCoverage {
    /// Derived strictly by the verification engine from a fresh totality receipt;
    /// never accepted from external JSON inputs.
    #[serde(skip_deserializing)]
    AllSitesVerified,
    CallerAssertedUnverified,
    PartialOrUnverified,
}

fn target_symbol_matches_ir(ob_target: Option<&str>, crate_ident: &str, ir_symbol: &str) -> bool {
    let Some(ob_sym) = ob_target else {
        return false;
    };
    let norm_ob = ob_sym.replace('.', "::");
    let norm_ob_rel = norm_ob
        .strip_prefix(&format!("{crate_ident}::"))
        .or_else(|| norm_ob.strip_prefix("crate::"))
        .unwrap_or(&norm_ob);
    let norm_ir_rel = ir_symbol
        .strip_prefix(&format!("{crate_ident}::"))
        .or_else(|| ir_symbol.strip_prefix("crate::"))
        .unwrap_or(ir_symbol);
    norm_ob == ir_symbol || norm_ob_rel == norm_ir_rel
}

/// Derive evidence-bound per-kind precondition coverage strictly from a fresh
/// `VerificationReceipt` containing a kernel-checked `totality_verified`
/// obligation whose `domain_pred_name`, `spec_sha256`, target symbol,
/// repository root, source file digest, and compilation identity match `ir`.
/// Missing, stale, partial, or mismatched evidence always yields an empty map.
pub fn derive_verified_precond_coverage(
    spec: &ProofGoalSpec,
    ir: &RustIrReport,
    proof_receipt: Option<&crate::engine::VerificationReceipt>,
    repo_root: Option<&std::path::Path>,
) -> BTreeMap<PanicKind, PrecondCoverage> {
    let mut out = BTreeMap::new();
    if ir.coverage != CoverageState::SupportedConfirmed
        || !ir.checks.mir_complete
        || !spec.guarantees.totality_no_panic
    {
        return out;
    }
    let DomainSpec::Restricted {
        lean_domain_pred: Some(ref want_dom),
        ..
    } = spec.domain
    else {
        return out;
    };
    let (Some(receipt), Some(root)) = (proof_receipt, repo_root) else {
        return out;
    };
    let Ok(canon_root) = fs::canonicalize(root) else {
        return out;
    };
    let Ok(canon_ir_root) = fs::canonicalize(&ir.repo_root) else {
        return out;
    };
    if canon_ir_root != canon_root {
        return out;
    }
    if !ir.compile_config.overflow_checks
        || !ir.compile_config.effective_features_known
        || ir.compile_config.target_triple.is_some()
    {
        return out;
    }
    if ir.compile_config.aeneas_pin != receipt.toolchain.aeneas_pin {
        return out;
    }
    if let (Some(a), Some(b)) = (
        ir.compile_config.charon_version.as_deref(),
        receipt.toolchain.charon_version.as_deref(),
    ) {
        if a != b {
            return out;
        }
    }
    if let (Some(a), Some(b)) = (
        ir.compile_config.aeneas_version.as_deref(),
        receipt.toolchain.aeneas_version.as_deref(),
    ) {
        if a != b {
            return out;
        }
    }
    let (Some(src_rel), Some(src_sha), Some(ir_impl_digest)) = (
        ir.target_source_file.as_deref(),
        ir.target_source_sha256.as_deref(),
        ir.target_impl_digest.as_deref(),
    ) else {
        return out;
    };
    if receipt.source_shas.get(src_rel).map(String::as_str) != Some(src_sha) {
        return out;
    }
    let Ok(fresh) = crate::engine::check_receipt_freshness_on_disk(receipt, &canon_root) else {
        return out;
    };
    if !fresh.fresh {
        return out;
    }
    let want_spec_sha = compute_spec_sha256(spec);
    let crate_ident = ir
        .crate_name
        .as_deref()
        .unwrap_or(&ir.package)
        .replace('-', "_");
    let ir_sym = ir.resolved_symbol.as_deref().unwrap_or(&ir.symbol);
    let matched = receipt.verified_obligations.iter().any(|ob| {
        ob.obligation_kind == crate::manifest::ObligationKind::RustImpl
            && ob.totality_verified
            && ob.effective_features == ir.compile_config.effective_features
            && ob.decl_source_file.as_deref() == Some(src_rel)
            && ob.impl_digest.as_deref() == Some(ir_impl_digest)
            && ob.domain_pred_name.as_deref() == Some(want_dom.as_str())
            && ob.spec_sha256.as_deref() == Some(want_spec_sha.as_str())
            && target_symbol_matches_ir(ob.target_symbol.as_deref(), &crate_ident, ir_sym)
    });
    if matched {
        for kind in PanicKind::ALL {
            if observed_count(kind, &ir.checks) > 0 {
                out.insert(kind, PrecondCoverage::AllSitesVerified);
            }
        }
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "status", content = "kind", rename_all = "snake_case")]
pub enum ContractStatus {
    NoObservedPanics,
    CoveredByVerifiedPrecond(PanicKind),
    DocumentedPanicExpected(PanicKind),
    UnassessedIncompleteEvidence,
    ImplOrContractObligation(PanicKind),
    UnresolvedPrecondCoverage(PanicKind),
}

fn contract_severity(s: ContractStatus) -> u8 {
    match s {
        ContractStatus::UnresolvedPrecondCoverage(_) => 5,
        ContractStatus::ImplOrContractObligation(_) => 4,
        ContractStatus::UnassessedIncompleteEvidence => 3,
        ContractStatus::DocumentedPanicExpected(_) => 2,
        ContractStatus::CoveredByVerifiedPrecond(_) => 1,
        ContractStatus::NoObservedPanics => 0,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ScoreOutWire {
    Unassessed,
    Assessed { bps: u16 },
}

impl From<ScoreOut> for ScoreOutWire {
    fn from(s: ScoreOut) -> Self {
        match s {
            ScoreOut::Unassessed => Self::Unassessed,
            ScoreOut::Assessed(bps) => Self::Assessed { bps },
        }
    }
}

impl From<ScoreOutWire> for ScoreOut {
    fn from(s: ScoreOutWire) -> Self {
        match s {
            ScoreOutWire::Unassessed => Self::Unassessed,
            ScoreOutWire::Assessed { bps } => Self::Assessed(bps),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TriageScoresV2 {
    pub aeneas_fit: ScoreOutWire,
    pub check_elision_payoff: ScoreOutWire,
    pub halting_payoff: ScoreOutWire,
    pub envelope_retry_payoff: ScoreOutWire,
    pub upstack_refinement_payoff: ScoreOutWire,
    pub proptest_fit: ScoreOutWire,
    pub kani_fit: ScoreOutWire,
    pub fan_in_unknown: bool,
    pub missing_count: u8,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum QuestionAssessment {
    Assessed {
        pooled_mean_bps: u16,
        probability_a_bps: u16,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        probability_b_bps: Option<u16>,
        spread_bps: u16,
        answer_disagreement: bool,
        excessive_spread: bool,
        uncertain_pooled_mean: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pair_verdict: Option<String>,
    },
    Unassessed {
        reason: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ObligationOrigin {
    Mandatory,
    Advisory,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ObligationItem {
    pub id: String,
    pub tier: u8,
    pub origin: ObligationOrigin,
    pub payoff_bps: ScoreOutWire,
    pub goal_template: String,
    pub suggested_tactics: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limitation_note: Option<String>,
}

/// External deserializable triage input (never accepts caller-asserted
/// `precond_coverage`). Use [`TriageInputV2::into_bundle`] so verified
/// precondition coverage is derived solely from a fresh totality receipt.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TriageInputV2 {
    pub spec: ProofGoalSpec,
    pub ir: RustIrReport,
    #[serde(default)]
    pub proof_receipt: Option<crate::engine::VerificationReceipt>,
    #[serde(default)]
    pub repo_root: Option<PathBuf>,
    #[serde(default)]
    pub caller_context_present: bool,
    #[serde(default)]
    pub caller_context: Option<String>,
    #[serde(default)]
    pub mut_rec_contract: bool,
    #[serde(default)]
    pub agent_questions: BTreeMap<String, AgentBooleanSpec>,
}

impl TriageInputV2 {
    /// Convert external input into an internal [`TriageBundleV2`], validating
    /// `repo_root` against `prove_cfg` whenever a `proof_receipt` is supplied.
    pub fn into_bundle(
        self,
        prove_cfg: &crate::prove_rs_config::ProveRsConfig,
    ) -> Result<TriageBundleV2> {
        let precond_coverage = if self.proof_receipt.is_some() {
            let rr = self
                .repo_root
                .as_deref()
                .unwrap_or_else(|| Path::new(&self.ir.repo_root));
            let canon_root = crate::exec_boundary::validate_trusted_repo_root(rr, prove_cfg)?;
            derive_verified_precond_coverage(
                &self.spec,
                &self.ir,
                self.proof_receipt.as_ref(),
                Some(&canon_root),
            )
        } else {
            BTreeMap::new()
        };
        Ok(TriageBundleV2 {
            spec: self.spec,
            ir: self.ir,
            precond_coverage,
            caller_context_present: self.caller_context_present,
            caller_context: self.caller_context,
            mut_rec_contract: self.mut_rec_contract,
            agent_questions: self.agent_questions,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TriageBundleV2 {
    pub spec: ProofGoalSpec,
    pub ir: RustIrReport,
    #[serde(default)]
    pub precond_coverage: BTreeMap<PanicKind, PrecondCoverage>,
    #[serde(default)]
    pub caller_context_present: bool,
    #[serde(default)]
    pub caller_context: Option<String>,
    #[serde(default)]
    pub mut_rec_contract: bool,
    #[serde(default)]
    pub agent_questions: BTreeMap<String, AgentBooleanSpec>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TriageReceiptV2 {
    pub schema: String,
    pub rubric_version: String,
    pub calibration_notice: String,
    pub spec_sha256: String,
    pub bundle_digest: String,
    pub profile_order: Vec<String>,
    pub models: BTreeMap<String, String>,
    pub calibrations: BTreeMap<String, CalibrationKind>,
    pub worst_contract_status: ContractStatus,
    pub per_kind_contract_status: BTreeMap<String, ContractStatus>,
    pub mir_complete: bool,
    pub opt_elision_complete: bool,
    pub assessments: BTreeMap<String, QuestionAssessment>,
    pub agent_answers: BTreeMap<String, BTreeMap<String, DecisionAnswer>>,
    pub scores: TriageScoresV2,
    pub obligations: Vec<ObligationItem>,
    pub raw_usages: BTreeMap<String, DecisionUsage>,
    pub total_input_tokens: u64,
    pub total_output_tokens: u64,
}

/// Validate a [`ProofGoalSpec`] and reject contradictory states before scoring.
pub fn validate_spec(spec: &ProofGoalSpec) -> Result<()> {
    if spec.intent.trim().is_empty() {
        return Err(VerifyError::InvalidBundle(
            "ProofGoalSpec.intent must not be empty".into(),
        ));
    }
    match &spec.domain {
        DomainSpec::Unrestricted => {}
        DomainSpec::Restricted {
            requires,
            lean_domain_pred,
        } => {
            if requires.is_empty() || requires.iter().any(|r| r.trim().is_empty()) {
                return Err(VerifyError::InvalidBundle(
                    "DomainSpec::Restricted requires a non-empty list of non-blank predicates"
                        .into(),
                ));
            }
            if let Some(dom) = lean_domain_pred {
                crate::manifest::validate_lean_ident(dom, "spec.domain.lean_domain_pred")?;
            }
        }
    }
    match &spec.panic_policy {
        PanicPolicy::NoPanic => {}
        PanicPolicy::AllowedPanics(kinds) => {
            if kinds.is_empty() {
                return Err(VerifyError::InvalidBundle(
                    "PanicPolicy::AllowedPanics must be non-empty (use NoPanic otherwise)".into(),
                ));
            }
            let mut seen = BTreeSet::new();
            for k in kinds {
                if !seen.insert(*k) {
                    return Err(VerifyError::InvalidBundle(format!(
                        "duplicate PanicKind {k:?} in PanicPolicy::AllowedPanics"
                    )));
                }
            }
            if spec.guarantees.totality_no_panic {
                return Err(VerifyError::InvalidBundle(
                    "contradictory spec: guarantees.totality_no_panic=true conflicts with PanicPolicy::AllowedPanics"
                        .into(),
                ));
            }
        }
    }
    for (i, ens) in spec.ensures.iter().enumerate() {
        if ens.trim().is_empty() {
            return Err(VerifyError::InvalidBundle(format!(
                "ProofGoalSpec.ensures[{i}] must not be blank"
            )));
        }
    }
    if let Some(w) = &spec.model_wrapper {
        if w.path.trim().is_empty() || w.symbol.trim().is_empty() {
            return Err(VerifyError::InvalidBundle(
                "model_wrapper path and symbol must be non-empty".into(),
            ));
        }
    }
    if matches!(spec.guarantees.bounded_check_depth, Some(0)) {
        return Err(VerifyError::InvalidBundle(
            "guarantees.bounded_check_depth must be >= 1 when provided".into(),
        ));
    }
    Ok(())
}

/// Deterministic SHA-256 over the canonicalized `ProofGoalSpec` JSON.
pub fn compute_spec_sha256(spec: &ProofGoalSpec) -> String {
    let bytes = serde_json::to_vec(spec).unwrap_or_default();
    let mut h = Sha256::new();
    h.update(bytes);
    format!("{:x}", h.finalize())
}

/// Sites of one panic kind seen by either census: a check that survives `-O2`
/// is a panic path even when the MIR scan did not attribute it.
fn observed_count(kind: PanicKind, checks: &CheckEvidence) -> u32 {
    kind.count_in(&checks.known_mir_and_attributed)
        .max(kind.count_in(&checks.surviving_opt_checks))
}

/// Total per-kind contract status classifier over `(DomainSpec, PanicPolicy, CheckEvidence, PrecondCoverage)`.
pub fn classify_contract_status(
    domain: &DomainSpec,
    panic_policy: &PanicPolicy,
    checks: &CheckEvidence,
    precond_coverage: &BTreeMap<PanicKind, PrecondCoverage>,
) -> (ContractStatus, BTreeMap<String, ContractStatus>) {
    let allowed: BTreeSet<PanicKind> = match panic_policy {
        PanicPolicy::NoPanic => BTreeSet::new(),
        PanicPolicy::AllowedPanics(kinds) => kinds.iter().copied().collect(),
    };

    let mut per_kind = BTreeMap::new();
    let mut worst = if checks.mir_complete {
        ContractStatus::NoObservedPanics
    } else {
        ContractStatus::UnassessedIncompleteEvidence
    };

    for kind in PanicKind::ALL {
        if observed_count(kind, checks) == 0 {
            continue;
        }
        let st = if allowed.contains(&kind) {
            ContractStatus::DocumentedPanicExpected(kind)
        } else {
            match domain {
                DomainSpec::Unrestricted => ContractStatus::ImplOrContractObligation(kind),
                DomainSpec::Restricted { .. } => match precond_coverage.get(&kind).copied() {
                    Some(PrecondCoverage::AllSitesVerified) => {
                        ContractStatus::CoveredByVerifiedPrecond(kind)
                    }
                    _ => ContractStatus::UnresolvedPrecondCoverage(kind),
                },
            }
        };
        if contract_severity(st) > contract_severity(worst) {
            worst = st;
        }
        per_kind.insert(kind.as_str().to_string(), st);
    }

    (worst, per_kind)
}

fn bool_q(instructions: &str, t: &str, f: &str) -> DecisionQuestion {
    DecisionQuestion::Boolean {
        instructions: instructions.to_string(),
        true_description: Some(t.to_string()),
        false_description: Some(f.to_string()),
    }
}

/// Build the applicable subset of the 15 atomic positive-polarity Boolean
/// questions for `bundle`, returning skipped QIDs with explicit `unassessed` reasons.
pub fn build_rubric_v2_request(
    bundle: &TriageBundleV2,
) -> Result<(DecisionRequest, BTreeMap<String, String>)> {
    validate_spec(&bundle.spec)?;
    if bundle.agent_questions.len() > MAX_AGENT_QUESTIONS {
        return Err(VerifyError::InvalidBundle(format!(
            "agent_questions supports at most {MAX_AGENT_QUESTIONS} entries, got {}",
            bundle.agent_questions.len()
        )));
    }

    let ir = &bundle.ir;
    let spec = &bundle.spec;
    let mut questions = BTreeMap::new();
    let mut skipped = BTreeMap::new();

    let mut gate = |qid: &str, ok: bool, reason: &str, q: DecisionQuestion| {
        if ok {
            questions.insert(qid.to_string(), q);
        } else {
            skipped.insert(qid.to_string(), reason.to_string());
        }
    };

    gate(
        Q_SPEC_COVERS_DOC_SAFETY,
        ir.has_safety_doc,
        "target has no # Safety doc section",
        bool_q(
            "Does `spec.domain` state every safety condition written in the target's `# Safety` doc section?",
            "All documented safety conditions are captured in spec.domain.",
            "One or more documented safety conditions are missing or weaker.",
        ),
    );
    gate(
        Q_SPEC_COVERS_DOC_PANICS,
        ir.has_panics_doc,
        "target has no # Panics doc section",
        bool_q(
            "Do `spec.domain` and `spec.panic_policy` account for every panic condition in `# Panics`?",
            "All documented panic conditions are covered.",
            "One or more documented panic conditions are omitted.",
        ),
    );
    gate(
        Q_SPEC_COVERS_SURVIVING_CHECKS,
        has_any_check(&ir.checks.known_mir_and_attributed)
            || has_any_check(&ir.checks.surviving_opt_checks),
        "no MIR or surviving check sites observed",
        bool_q(
            "Do `spec.domain` or `spec.panic_policy` explicitly address inputs triggering the listed attributed check sites?",
            "All listed attributed check sites are addressed by the spec.",
            "At least one listed check site is unaddressed.",
        ),
    );
    gate(
        Q_SPEC_NON_VACUOUS_INTENT,
        matches!(spec.domain, DomainSpec::Restricted { .. }),
        "domain is Unrestricted",
        bool_q(
            "Do `spec.domain.requires` admit realistic valid runtime inputs consistent with `spec.intent`?",
            "Satisfiable realistic runtime inputs are admitted.",
            "Preconditions are contradictory or degenerate only.",
        ),
    );
    gate(
        Q_POSTCOND_REJECTS_TRIVIAL,
        !spec.ensures.is_empty(),
        "spec.ensures is empty",
        bool_q(
            "Does `spec.ensures` reject obviously wrong constant or empty-collection return values?",
            "Trivial wrong outputs are ruled out by spec.ensures.",
            "A trivial wrong output still satisfies spec.ensures.",
        ),
    );
    gate(
        Q_NEEDS_PURE_CORE_REFACTOR,
        ir.has_io_or_async,
        "target shows no I/O or async markers",
        bool_q(
            "Does this target mix deterministic math or decision logic with I/O or async state separable into a pure helper?",
            "A clean separable deterministic core is visible.",
            "The target is inherently I/O-bound glue.",
        ),
    );
    gate(
        Q_HAS_EXECUTABLE_ORACLE,
        true,
        "",
        bool_q(
            "Does the target have a simple executable reference computation suitable for differential testing?",
            "A simple executable reference oracle exists.",
            "No simple executable reference oracle exists.",
        ),
    );
    gate(
        Q_HAS_METAMORPHIC_LAW,
        true,
        "",
        bool_q(
            "Does `spec.intent` imply an algebraic, round-trip, idempotence, or monotonicity law testable via `proptest`?",
            "A concrete testable law is implied by spec.intent.",
            "No clear algebraic or metamorphic law is implied.",
        ),
    );
    gate(
        Q_MODEL_PRESERVES_SEMANTICS,
        spec.model_wrapper.is_some(),
        "no model_wrapper supplied in ProofGoalSpec",
        bool_q(
            "Does the supplied monomorphic `model_wrapper` preserve the target's intended mathematical behavior?",
            "The wrapper preserves the core's intended behavior.",
            "The wrapper omits or alters intended behavior.",
        ),
    );
    gate(
        Q_PAYOFF_CHECK_ELISION,
        ir.checks.opt_elision_complete && has_any_check(&ir.checks.surviving_opt_checks),
        "no confirmed surviving -O2 check sites",
        bool_q(
            "Would discharging the surviving `-O2` check sites let callers or codegen drop redundant hot-path branches or checks?",
            "Concrete hot-path check removal is enabled.",
            "The path is cold or no check removal payoff exists.",
        ),
    );
    let has_loop_or_rec = matches!(
        &ir.loop_obs,
        Obs::Complete(l) if l.has_loops || l.is_recursive
    );
    gate(
        Q_PAYOFF_HALTING_CRITICAL,
        has_loop_or_rec && bundle.caller_context_present,
        "requires confirmed loop/recursion AND caller context",
        bool_q(
            "Do callers invoke this target inside `async` tasks, lock guards, event loops, or RPC handlers sensitive to stalling?",
            "Stalling-sensitive callers are present.",
            "Only bounded or offline callers are present.",
        ),
    );
    gate(
        Q_PAYOFF_RETRY_OR_BUDGET,
        true,
        "",
        bool_q(
            "Does this logic govern retries, backoff, budgets, rate limits, or loop caps affecting retry storms or resource bounds?",
            "Logic controls retry, budget, or resource-cap behavior.",
            "Logic is unrelated to retries, budgets, or resource caps.",
        ),
    );
    gate(
        Q_PAYOFF_FAST_PATH_ALGO,
        true,
        "",
        bool_q(
            "Does proving equivalence here justify replacing this logic with a faster algorithm (bit-packed, unchecked, zero-copy)?",
            "A clear fast-path algorithmic replacement exists.",
            "No algorithmic fast-path replacement is indicated.",
        ),
    );
    gate(
        Q_PAYOFF_UPSTREAM_INVARIANT,
        matches!(
            ir.fan_in_obs,
            Obs::Complete(n)
            | Obs::Incomplete {
                reason: IncompleteReason::UncountedCallersPossible { lower_bound: n },
            } if n >= 2
        ),
        "requires confirmed fan_in >= 2",
        bool_q(
            "Does establishing this function's postcondition eliminate defensive checks or branches in upstream callers?",
            "Upstream defensive checks can be simplified or removed.",
            "No upstream caller simplification is indicated.",
        ),
    );
    questions.insert(
        Q_HIGH_BLAST_RADIUS.to_string(),
        bool_q(
            "Could a subtle logic bug violate security boundaries, irreversible state integrity, quota/spend caps, or safety invariants?",
            "A subtle bug carries high-impact integrity or safety risk.",
            "Failure impact is localized and easily reversible.",
        ),
    );

    for (qid, aq) in &bundle.agent_questions {
        if qid.starts_with("q_") {
            return Err(VerifyError::InvalidBundle(format!(
                "agent_questions key {qid:?} must not use reserved 'q_' prefix"
            )));
        }
        if aq.instructions.trim().is_empty() {
            return Err(VerifyError::InvalidBundle(format!(
                "agent_questions[{qid:?}].instructions must not be empty"
            )));
        }
        questions.insert(
            qid.clone(),
            DecisionQuestion::Boolean {
                instructions: aq.instructions.clone(),
                true_description: aq.true_description.clone(),
                false_description: aq.false_description.clone(),
            },
        );
    }

    let mut blocks = vec![
        InputBlock::Prose {
            role: Some(ProseRole::Question),
            title: Some("ProofGoalSpec".to_string()),
            text: serde_json::to_string_pretty(spec).unwrap_or_default(),
        },
        InputBlock::Json {
            label: Some("compiler_facts".to_string()),
            data: serde_json::json!({
                "package": ir.package,
                "symbol": ir.symbol,
                "coverage": ir.coverage,
                "coverage_reasons": ir.coverage_reasons,
                "has_unsafe_sig": ir.has_unsafe_sig,
                "has_unsafe_body": ir.has_unsafe_body,
                "has_dyn_dispatch": ir.has_dyn_dispatch,
                "has_interior_mut": ir.has_interior_mut,
                "loop_obs": ir.loop_obs,
                "fan_in_obs": ir.fan_in_obs,
                "checks": ir.checks,
                "has_safety_doc": ir.has_safety_doc,
                "safety_doc_excerpt": ir.safety_doc_excerpt,
                "has_panics_doc": ir.has_panics_doc,
                "panics_doc_excerpt": ir.panics_doc_excerpt,
                "has_io_or_async": ir.has_io_or_async,
                "clippy_hazards": ir.clippy_hazards,
                "kani_harnesses": ir.kani_harnesses,
            }),
        },
    ];
    if let Some(src) = &ir.target_source_excerpt {
        blocks.push(InputBlock::Prose {
            role: Some(ProseRole::Context),
            title: Some("Target Rust Source".to_string()),
            text: src.clone(),
        });
    }
    if !ir.pretty_llbc.is_empty() {
        blocks.push(InputBlock::Prose {
            role: Some(ProseRole::Context),
            title: Some("Bounded charon pretty-print LLBC".to_string()),
            text: ir.pretty_llbc.clone(),
        });
    }
    if let Some(ctx) = &bundle.caller_context {
        if !ctx.trim().is_empty() {
            blocks.push(InputBlock::Prose {
                role: Some(ProseRole::Context),
                title: Some("Caller Context".to_string()),
                text: ctx.clone(),
            });
        }
    }

    let request = DecisionRequest {
        blocks,
        questions,
        render_format: None,
    };
    request.validate()?;
    Ok((request, skipped))
}

fn require_zero_output_tokens(providers: &[Arc<dyn DecisionProvider>]) -> Result<()> {
    for p in providers {
        if !p.capabilities().zero_output_tokens {
            return Err(VerifyError::ProviderWire(format!(
                "profile {:?} ({}) does not satisfy zero_output_tokens == true required by {VERIFY_RUBRIC_V2}; use gemini, openai, or fixture",
                p.name(),
                p.model()
            )));
        }
    }
    Ok(())
}

fn assess_signal(
    qid: &str,
    skipped: &BTreeMap<String, String>,
    profile_order: &[String],
    responses: &BTreeMap<String, DecisionResponse>,
) -> Result<(Signal, QuestionAssessment)> {
    if let Some(reason) = skipped.get(qid) {
        return Ok((
            Signal::Absent,
            QuestionAssessment::Unassessed {
                reason: reason.clone(),
            },
        ));
    }
    let p_a = match responses[&profile_order[0]].answers.get(qid) {
        Some(DecisionAnswer::Boolean { probability, .. }) => prob_to_bps(*probability),
        _ => {
            return Err(VerifyError::ProviderWire(format!(
                "missing or non-boolean answer for {qid:?} from {:?}",
                profile_order[0]
            )));
        }
    };
    if profile_order.len() == 1 {
        let uncertain = p_a > UNCERTAIN_LOW_BPS && p_a < UNCERTAIN_HIGH_BPS;
        return Ok((
            Signal::Known(p_a),
            QuestionAssessment::Assessed {
                pooled_mean_bps: p_a,
                probability_a_bps: p_a,
                probability_b_bps: None,
                spread_bps: 0,
                answer_disagreement: false,
                excessive_spread: false,
                uncertain_pooled_mean: uncertain,
                pair_verdict: None,
            },
        ));
    }
    let p_b = match responses[&profile_order[1]].answers.get(qid) {
        Some(DecisionAnswer::Boolean { probability, .. }) => prob_to_bps(*probability),
        _ => {
            return Err(VerifyError::ProviderWire(format!(
                "missing or non-boolean answer for {qid:?} from {:?}",
                profile_order[1]
            )));
        }
    };
    let pooled = pool_signal_pair(p_a, p_b, DEFAULT_MAX_SPREAD_BPS)
        .map_err(|c| VerifyError::ProviderWire(format!("pool_signal_pair rejected {qid}: code {c}")))?;
    let verdict = adjudicate_boolean_pair(p_a, p_b, DEFAULT_MAX_SPREAD_BPS)
        .ok()
        .map(|v| match v {
            PairVerdict::AgreedTrue => "agreed_true",
            PairVerdict::AgreedFalse => "agreed_false",
            PairVerdict::Divergent => "divergent",
        })
        .map(str::to_string);
    Ok((
        Signal::Known(pooled.pooled_mean_bps),
        QuestionAssessment::Assessed {
            pooled_mean_bps: pooled.pooled_mean_bps,
            probability_a_bps: p_a,
            probability_b_bps: Some(p_b),
            spread_bps: pooled.spread_bps,
            answer_disagreement: pooled.answer_disagreement,
            excessive_spread: pooled.excessive_spread,
            uncertain_pooled_mean: pooled.uncertain_pooled_mean,
            pair_verdict: verdict,
        },
    ))
}

fn generate_obligations(
    bundle: &TriageBundleV2,
    scores: &TriageScoresV2,
) -> Vec<ObligationItem> {
    let ir = &bundle.ir;
    let spec = &bundle.spec;
    let allowed: BTreeSet<PanicKind> = match &spec.panic_policy {
        PanicPolicy::NoPanic => BTreeSet::new(),
        PanicPolicy::AllowedPanics(ks) => ks.iter().copied().collect(),
    };
    let mut items = Vec::new();

    if ir.coverage == CoverageState::Blocked {
        items.push(ObligationItem {
            id: "obl:extract_blocker".into(),
            tier: 4,
            origin: ObligationOrigin::Mandatory,
            payoff_bps: ScoreOutWire::Unassessed,
            goal_template: "Isolate a pure safe helper for Aeneas extraction or add a Kani harness for the blocked construct.".into(),
            suggested_tactics: vec!["refactor".into(), "kani".into()],
            limitation_note: Some(ir.coverage_reasons.join("; ")),
        });
    }

    if ir.coverage == CoverageState::Unknown
        || !ir.checks.mir_complete
        || !ir.checks.opt_elision_complete
        || matches!(ir.loop_obs, Obs::Incomplete { .. })
    {
        items.push(ObligationItem {
            id: "obl:incomplete_evidence".into(),
            tier: 4,
            origin: ObligationOrigin::Mandatory,
            payoff_bps: ScoreOutWire::Unassessed,
            goal_template: "Re-run missing IR pass, attribute inline LLVM sites, or resolve dispatch edges before claiming optimization elision.".into(),
            suggested_tactics: vec!["inspect_ir".into()],
            limitation_note: Some(format!("{:?}", ir.checks.incomplete_reasons)),
        });
    }

    if ir.has_safety_doc || ir.has_panics_doc {
        items.push(ObligationItem {
            id: "obl:spec_doc_gap".into(),
            tier: 4,
            origin: ObligationOrigin::Mandatory,
            payoff_bps: ScoreOutWire::Unassessed,
            goal_template: "Perform blind back-translation (claimcheck) reconciling # Safety / # Panics doc sections against ProofGoalSpec.".into(),
            suggested_tactics: vec!["review".into(), "spec_update".into()],
            limitation_note: None,
        });
    }

    if let Some(w) = &spec.model_wrapper {
        items.push(ObligationItem {
            id: "obl:wrapper_fidelity".into(),
            tier: 3,
            origin: ObligationOrigin::Mandatory,
            payoff_bps: scores.aeneas_fit.clone(),
            goal_template: format!(
                "∀ x, impl x = {} x (correspondence proof or differential proptest)",
                w.symbol
            ),
            suggested_tactics: vec!["proptest".into(), "simp".into(), "omega".into()],
            limitation_note: if w.assumed_correspondence {
                Some("marked assumed_correspondence=true in ProofGoalSpec".into())
            } else {
                None
            },
        });
    }

    let check_obligations = [
        (PanicKind::DivByZero, "obl:check_div0", "∀ x, P x → divisor_nonzero x"),
        (PanicKind::Overflow, "obl:check_overflow", "∀ x, P x → arith_no_overflow x"),
        (PanicKind::Bounds, "obl:check_bounds", "∀ x, P x → index_in_bounds x"),
        (PanicKind::ExplicitPanic, "obl:check_panic", "∀ x, P x → panic_unreachable x"),
        (PanicKind::UnwrapOrExpect, "obl:check_unwrap", "∀ x, P x → option_result_is_ok x"),
        (PanicKind::Other, "obl:check_other", "∀ x, P x → site_safe x"),
    ];
    let has_mixed_allowed = !allowed.is_empty();
    for (kind, id, tmpl) in check_obligations {
        if observed_count(kind, &ir.checks) > 0 && !allowed.contains(&kind) {
            items.push(ObligationItem {
                id: id.into(),
                tier: 3,
                origin: ObligationOrigin::Mandatory,
                payoff_bps: scores.check_elision_payoff.clone(),
                goal_template: tmpl.into(),
                suggested_tactics: vec!["omega".into(), "bv_decide".into(), "kani".into()],
                limitation_note: if has_mixed_allowed {
                    Some("Mixed panic policy: Aeneas merges panic kinds into one `fail` branch; prefer conditional outcome predicates or site-level Kani harness instead of demanding totality.".into())
                } else {
                    None
                },
            });
        }
    }

    for (i, clause) in spec.ensures.iter().enumerate() {
        items.push(ObligationItem {
            id: format!("obl:ensures_clause[{i}]"),
            tier: 2,
            origin: ObligationOrigin::Mandatory,
            payoff_bps: scores.aeneas_fit.clone(),
            goal_template: format!("∀ x, P x → ({clause})"),
            suggested_tactics: vec!["progress".into(), "simp".into(), "omega".into(), "ring".into()],
            limitation_note: None,
        });
    }

    if let Some(depth) = spec.guarantees.bounded_check_depth {
        items.push(ObligationItem {
            id: "obl:bounded_check_depth".into(),
            tier: 2,
            origin: ObligationOrigin::Mandatory,
            payoff_bps: scores.kani_fit.clone(),
            goal_template: format!("Verify target via `cargo kani --default-unwind {depth}` or bounded Lean proof."),
            suggested_tactics: vec!["kani".into()],
            limitation_note: None,
        });
    }

    if spec.guarantees.totality_no_panic {
        items.push(ObligationItem {
            id: "obl:requested_totality".into(),
            tier: 2,
            origin: ObligationOrigin::Mandatory,
            payoff_bps: scores.aeneas_fit.clone(),
            goal_template: "∀ x, P x → ∃ y, f x = .ok y".into(),
            suggested_tactics: vec!["progress".into(), "omega".into(), "simp".into()],
            limitation_note: None,
        });
    }
    if let Some(m) = &spec.guarantees.termination_measure {
        items.push(ObligationItem {
            id: "obl:requested_halt".into(),
            tier: 2,
            origin: ObligationOrigin::Mandatory,
            payoff_bps: scores.halting_payoff.clone(),
            goal_template: format!("Prove loop/recursion terminates using measure: {m}"),
            suggested_tactics: vec!["loop.spec_decr_nat".into(), "induction".into(), "omega".into()],
            limitation_note: None,
        });
    }
    if let Some(b) = &spec.guarantees.step_count_bound {
        items.push(ObligationItem {
            id: "obl:requested_step_bound".into(),
            tier: 2,
            origin: ObligationOrigin::Mandatory,
            payoff_bps: scores.envelope_retry_payoff.clone(),
            goal_template: format!("Prove abstract step/retry/budget bound: {b}"),
            suggested_tactics: vec!["omega".into(), "bv_decide".into()],
            limitation_note: Some("Proves abstract step/fuel count only, not hardware wall-clock latency or live network behavior.".into()),
        });
    }
    if let Some(r) = &spec.guarantees.refinement_spec {
        items.push(ObligationItem {
            id: "obl:requested_refinement".into(),
            tier: 2,
            origin: ObligationOrigin::Mandatory,
            payoff_bps: scores.upstack_refinement_payoff.clone(),
            goal_template: format!("Prove implementation refines spec: {r}"),
            suggested_tactics: vec!["simp".into(), "ring".into(), "omega".into()],
            limitation_note: None,
        });
    }
    if let Some(w) = &spec.guarantees.precondition_witness {
        items.push(ObligationItem {
            id: "obl:requested_witness".into(),
            tier: 2,
            origin: ObligationOrigin::Mandatory,
            payoff_bps: ScoreOutWire::Unassessed,
            goal_template: format!("Exhibit concrete non-vacuous input witness: {w}"),
            suggested_tactics: vec!["decide".into(), "norm_num".into()],
            limitation_note: None,
        });
    }
    if let Some(r) = &spec.guarantees.normal_return_reachability {
        items.push(ObligationItem {
            id: "obl:requested_reachability".into(),
            tier: 2,
            origin: ObligationOrigin::Mandatory,
            payoff_bps: ScoreOutWire::Unassessed,
            goal_template: format!("Verify reachable normal return (e.g. Kani vacuity check): {r}"),
            suggested_tactics: vec!["kani".into()],
            limitation_note: Some("Kani #[kani::ensures(|_| false)] checks vacuity only on reachable normal returns under harness assumptions.".into()),
        });
    }

    // Advisory discovered opportunities (never suppress mandatory obligations!).
    let has_loop_or_rec = matches!(
        &ir.loop_obs,
        Obs::Complete(l) if l.has_loops || l.is_recursive
    );
    if has_loop_or_rec && spec.guarantees.termination_measure.is_none() {
        items.push(ObligationItem {
            id: "obl:loop_halt_discovered".into(),
            tier: 2,
            origin: ObligationOrigin::Advisory,
            payoff_bps: scores.halting_payoff.clone(),
            goal_template: "Consider adding a decreases/fuel termination measure or Kani --default-unwind bound.".into(),
            suggested_tactics: vec!["loop.spec_decr_nat".into(), "kani".into()],
            limitation_note: None,
        });
    }
    if matches!(scores.envelope_retry_payoff, ScoreOutWire::Assessed { bps } if bps >= 5_000)
        && spec.guarantees.step_count_bound.is_none()
    {
        items.push(ObligationItem {
            id: "obl:envelope_retry_discovered".into(),
            tier: 1,
            origin: ObligationOrigin::Advisory,
            payoff_bps: scores.envelope_retry_payoff.clone(),
            goal_template: "Consider formalizing an abstract step/retry/budget envelope model.".into(),
            suggested_tactics: vec!["omega".into(), "bv_decide".into()],
            limitation_note: None,
        });
    }
    if matches!(scores.upstack_refinement_payoff, ScoreOutWire::Assessed { bps } if bps >= 5_000)
        && spec.guarantees.refinement_spec.is_none()
    {
        items.push(ObligationItem {
            id: "obl:upstack_refinement_discovered".into(),
            tier: 1,
            origin: ObligationOrigin::Advisory,
            payoff_bps: scores.upstack_refinement_payoff.clone(),
            goal_template: "Consider adding a reference spec to justify fast-path algorithmic replacement.".into(),
            suggested_tactics: vec!["simp".into(), "ring".into()],
            limitation_note: None,
        });
    }

    items.sort_by(|a, b| {
        let ma = a.origin == ObligationOrigin::Mandatory;
        let mb = b.origin == ObligationOrigin::Mandatory;
        let sa: ScoreOut = a.payoff_bps.clone().into();
        let sb: ScoreOut = b.payoff_bps.clone().into();
        if obligation_precedes(a.tier, ma, sa, b.tier, mb, sb) {
            std::cmp::Ordering::Less
        } else if obligation_precedes(b.tier, mb, sb, a.tier, ma, sa) {
            std::cmp::Ordering::Greater
        } else {
            a.id.cmp(&b.id)
        }
    });
    items
}

/// Evaluate `VERIFY_RUBRIC_V2` across 1 or 2 `zero_output_tokens == true`
/// decision providers and emit a structured, advisory-labeled [`TriageReceiptV2`].
pub async fn triage_v2(
    providers: Vec<Arc<dyn DecisionProvider>>,
    bundle: &TriageBundleV2,
) -> Result<TriageReceiptV2> {
    let profile_order: Vec<String> = providers.iter().map(|p| p.name().to_string()).collect();
    validate_profile_list(&profile_order)?;
    if profile_order.len() > 2 {
        return Err(VerifyError::InvalidBundle(format!(
            "{VERIFY_RUBRIC_V2} pooling supports 1 or 2 profiles, got {}",
            profile_order.len()
        )));
    }
    require_zero_output_tokens(&providers)?;
    let (request, skipped) = build_rubric_v2_request(bundle)?;
    let spec_sha256 = compute_spec_sha256(&bundle.spec);
    let bundle_digest = request.input_digest();

    let responses: BTreeMap<String, DecisionResponse> = if providers.len() == 1 {
        let resp = providers[0].decide(&request).await?;
        let mut m = BTreeMap::new();
        m.insert(profile_order[0].clone(), resp);
        m
    } else {
        let multi = decide_many(providers, &request).await?;
        multi.results
    };

    let mut assessments = BTreeMap::new();
    let mut grab = |qid: &str| -> Result<Signal> {
        let (sig, ass) = assess_signal(qid, &skipped, &profile_order, &responses)?;
        assessments.insert(qid.to_string(), ass);
        Ok(sig)
    };

    let _ = grab(Q_SPEC_COVERS_DOC_SAFETY)?;
    let _ = grab(Q_SPEC_COVERS_DOC_PANICS)?;
    let _ = grab(Q_SPEC_COVERS_SURVIVING_CHECKS)?;
    let non_vacuous = grab(Q_SPEC_NON_VACUOUS_INTENT)?;
    let postcond_rejects_trivial = grab(Q_POSTCOND_REJECTS_TRIVIAL)?;
    let _ = grab(Q_NEEDS_PURE_CORE_REFACTOR)?;
    let has_exec_oracle = grab(Q_HAS_EXECUTABLE_ORACLE)?;
    let has_metamorphic = grab(Q_HAS_METAMORPHIC_LAW)?;
    let _ = grab(Q_MODEL_PRESERVES_SEMANTICS)?;
    let payoff_elision = grab(Q_PAYOFF_CHECK_ELISION)?;
    let payoff_halting = grab(Q_PAYOFF_HALTING_CRITICAL)?;
    let payoff_retry = grab(Q_PAYOFF_RETRY_OR_BUDGET)?;
    let payoff_fast_path = grab(Q_PAYOFF_FAST_PATH_ALGO)?;
    let payoff_upstream = grab(Q_PAYOFF_UPSTREAM_INVARIANT)?;
    let blast_radius = grab(Q_HIGH_BLAST_RADIUS)?;

    let ir = &bundle.ir;
    let coverage = match ir.coverage {
        CoverageState::SupportedConfirmed => Coverage::SupportedConfirmed,
        CoverageState::Blocked => Coverage::Blocked,
        CoverageState::Unknown => Coverage::Unknown,
    };
    let loop_obs = match &ir.loop_obs {
        Obs::Incomplete { .. } => ObsLoops::Incomplete,
        Obs::Complete(l) => ObsLoops::Complete {
            has_loops: l.has_loops,
            is_recursive: l.is_recursive,
        },
    };
    let fan_in_obs = match &ir.fan_in_obs {
        Obs::Incomplete { .. } => ObsU32::Incomplete,
        Obs::Complete(n) => ObsU32::Complete(*n),
    };
    let k_out = eval_triage_v2(TriageKernelInput {
        coverage,
        checks: KernelChecks {
            known_any: has_any_check(&ir.checks.known_mir_and_attributed),
            surviving_opt_any: has_any_check(&ir.checks.surviving_opt_checks),
            mir_complete: ir.checks.mir_complete,
            opt_elision_complete: ir.checks.opt_elision_complete,
        },
        loop_obs,
        fan_in_obs,
        has_unsafe_body: ir.has_unsafe_body,
        mut_rec_contract: bundle.mut_rec_contract,
        has_dyn: ir.has_dyn_dispatch,
        non_vacuous,
        postcond_rejects_trivial,
        has_exec_oracle,
        has_metamorphic,
        payoff_elision,
        payoff_halting,
        payoff_retry,
        payoff_fast_path,
        payoff_upstream,
        blast_radius,
    })
    .map_err(|code| VerifyError::ProviderWire(format!("triage_kernel rejected input: code {code}")))?;

    let scores = TriageScoresV2 {
        aeneas_fit: k_out.aeneas_fit.into(),
        check_elision_payoff: k_out.check_elision_payoff.into(),
        halting_payoff: k_out.halting_payoff.into(),
        envelope_retry_payoff: k_out.envelope_retry_payoff.into(),
        upstack_refinement_payoff: k_out.upstack_refinement_payoff.into(),
        proptest_fit: k_out.proptest_fit.into(),
        kani_fit: k_out.kani_fit.into(),
        fan_in_unknown: k_out.fan_in_unknown,
        missing_count: k_out.missing_count,
    };

    let (worst_contract_status, per_kind_contract_status) = classify_contract_status(
        &bundle.spec.domain,
        &bundle.spec.panic_policy,
        &ir.checks,
        &bundle.precond_coverage,
    );
    let obligations = generate_obligations(bundle, &scores);

    let mut models = BTreeMap::new();
    let mut calibrations = BTreeMap::new();
    let mut raw_usages = BTreeMap::new();
    let mut agent_answers = BTreeMap::new();
    let mut total_input_tokens = 0u64;
    let mut total_output_tokens = 0u64;
    for (p, r) in &responses {
        models.insert(p.clone(), r.model.clone());
        calibrations.insert(p.clone(), r.calibration);
        total_input_tokens = total_input_tokens.saturating_add(r.usage.input_tokens);
        total_output_tokens = total_output_tokens.saturating_add(r.usage.output_tokens);
        raw_usages.insert(p.clone(), r.usage.clone());
        let mut aa = BTreeMap::new();
        for qid in bundle.agent_questions.keys() {
            if let Some(ans) = r.answers.get(qid) {
                aa.insert(qid.clone(), ans.clone());
            }
        }
        if !aa.is_empty() {
            agent_answers.insert(p.clone(), aa);
        }
    }

    let schema = if profile_order.len() == 2 {
        TRIAGE_COMPARE_SCHEMA_V2
    } else {
        TRIAGE_RECEIPT_SCHEMA_V2
    };

    Ok(TriageReceiptV2 {
        schema: schema.to_string(),
        rubric_version: VERIFY_RUBRIC_V2.to_string(),
        calibration_notice: "Uncalibrated provider estimates evaluated against provisional thresholds (uncertain_band: 3500..6500 bps, max_spread: 2500 bps); advisory only, never formal proofs.".to_string(),
        spec_sha256,
        bundle_digest,
        profile_order,
        models,
        calibrations,
        worst_contract_status,
        per_kind_contract_status,
        mir_complete: ir.checks.mir_complete,
        opt_elision_complete: ir.checks.opt_elision_complete,
        assessments,
        agent_answers,
        scores,
        obligations,
        raw_usages,
        total_input_tokens,
        total_output_tokens,
    })
}
