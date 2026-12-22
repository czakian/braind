//! Pure deterministic verification-triage routing kernel.
//!
//! Kept free of external crate imports and derives so Charon and Aeneas can
//! extract it directly into Lean 4.

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum TriageAction {
    EscalateMissingEvidence = 0,
    EscalateLowConfidence = 1,
    TestsOnly = 2,
    BoundedKani = 3,
    PureLean4 = 4,
    AeneasLean4 = 5,
    AeneasPlusLean4 = 6,
}

/// Choose a deterministic verification strategy from basis-point (`0..=10_000`)
/// signals.
///
/// Priority order:
/// 1. `missing_evidence` -> `EscalateMissingEvidence`
/// 2. `route_conf_bp < min_conf_bp` -> `EscalateLowConfidence`
/// 3. Strict argmax over `(TestsOnly, BoundedKani, PureLean4, AeneasLean4, AeneasPlusLean4)`,
///    keeping the earlier (more conservative) route on ties
/// 4. Formal winners (`PureLean4`, `AeneasLean4`, `AeneasPlusLean4`) downgrade
///    to `TestsOnly` when `roi_bp < min_formal_roi_bp`
#[allow(clippy::too_many_arguments)]
pub fn classify_triage(
    missing_evidence: bool,
    route_conf_bp: u16,
    min_conf_bp: u16,
    p_tests_bp: u16,
    p_kani_bp: u16,
    p_lean_bp: u16,
    p_aeneas_bp: u16,
    p_both_bp: u16,
    roi_bp: u16,
    min_formal_roi_bp: u16,
) -> TriageAction {
    if missing_evidence {
        return TriageAction::EscalateMissingEvidence;
    }
    if route_conf_bp < min_conf_bp {
        return TriageAction::EscalateLowConfidence;
    }

    let mut best_action = TriageAction::TestsOnly;
    let mut best_prob = p_tests_bp;

    if p_kani_bp > best_prob {
        best_action = TriageAction::BoundedKani;
        best_prob = p_kani_bp;
    }
    if p_lean_bp > best_prob {
        best_action = TriageAction::PureLean4;
        best_prob = p_lean_bp;
    }
    if p_aeneas_bp > best_prob {
        best_action = TriageAction::AeneasLean4;
        best_prob = p_aeneas_bp;
    }
    if p_both_bp > best_prob {
        best_action = TriageAction::AeneasPlusLean4;
    }

    if roi_bp < min_formal_roi_bp {
        match best_action {
            TriageAction::PureLean4
            | TriageAction::AeneasLean4
            | TriageAction::AeneasPlusLean4 => return TriageAction::TestsOnly,
            TriageAction::EscalateMissingEvidence
            | TriageAction::EscalateLowConfidence
            | TriageAction::TestsOnly
            | TriageAction::BoundedKani => {}
        }
    }

    best_action
}

/// Pairwise consensus outcome when comparing two decision models on the same
/// `VerificationBundle`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TriagePairConsensus {
    Agreed(TriageAction),
    Escalated(TriageAction),
    DisagreedConservative(TriageAction),
}

fn route_strength(action: TriageAction) -> u8 {
    match action {
        TriageAction::TestsOnly => 0,
        TriageAction::BoundedKani => 1,
        TriageAction::PureLean4 => 2,
        TriageAction::AeneasLean4 => 3,
        TriageAction::AeneasPlusLean4 => 4,
        TriageAction::EscalateLowConfidence => 5,
        TriageAction::EscalateMissingEvidence => 6,
    }
}

/// Fail-closed pairwise adjudication over two triage actions:
/// 1. Any `EscalateMissingEvidence` dominates -> `Escalated(EscalateMissingEvidence)`.
/// 2. Any `EscalateLowConfidence` dominates -> `Escalated(EscalateLowConfidence)`.
/// 3. Equal non-escalating routes -> `Agreed(a)`.
/// 4. Divergent non-escalating routes -> `DisagreedConservative(stronger)`.
pub fn adjudicate_triage_pair(a: TriageAction, b: TriageAction) -> TriagePairConsensus {
    if a == TriageAction::EscalateMissingEvidence {
        return TriagePairConsensus::Escalated(TriageAction::EscalateMissingEvidence);
    }
    if b == TriageAction::EscalateMissingEvidence {
        return TriagePairConsensus::Escalated(TriageAction::EscalateMissingEvidence);
    }
    if a == TriageAction::EscalateLowConfidence {
        return TriagePairConsensus::Escalated(TriageAction::EscalateLowConfidence);
    }
    if b == TriageAction::EscalateLowConfidence {
        return TriagePairConsensus::Escalated(TriageAction::EscalateLowConfidence);
    }
    if a == b {
        return TriagePairConsensus::Agreed(a);
    }
    if route_strength(a) >= route_strength(b) {
        TriagePairConsensus::DisagreedConservative(a)
    } else {
        TriagePairConsensus::DisagreedConservative(b)
    }
}
