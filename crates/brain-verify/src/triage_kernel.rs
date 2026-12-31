//! Pure deterministic `VERIFY_RUBRIC_V2` scoring, pooling, and obligation
//! ordering kernel.
//!
//! Kept free of external crate imports, `#[derive(Debug)]`, and explicit
//! payload-enum discriminants (`E0732`) so Charon and Aeneas extract it
//! directly into Lean 4 with zero `core.fmt` axioms.
//!
//! An unanswered signal (`Absent` or `Unknown`) is never scored as zero. A
//! weighted mean renormalises over the signals present, and a score whose
//! dominant signal is unanswered is `Unassessed`. Compiler facts (coverage,
//! loops, check sites) always count.
//!
//! Error codes returned in `Err(u8)`:
//! - `1`: any `Signal::Known(v)` or basis-point input exceeds `10_000`.

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    Absent,
    Unknown,
    Known(u16),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ScoreOut {
    Unassessed,
    Assessed(u16),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Coverage {
    SupportedConfirmed,
    Blocked,
    Unknown,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ObsU32 {
    Incomplete,
    Complete(u32),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ObsLoops {
    Incomplete,
    Complete { has_loops: bool, is_recursive: bool },
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct KernelChecks {
    pub known_any: bool,
    pub surviving_opt_any: bool,
    pub mir_complete: bool,
    pub opt_elision_complete: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct TriageKernelInput {
    pub coverage: Coverage,
    pub checks: KernelChecks,
    pub loop_obs: ObsLoops,
    pub fan_in_obs: ObsU32,
    pub has_unsafe_body: bool,
    pub mut_rec_contract: bool,
    pub has_dyn: bool,
    pub non_vacuous: Signal,
    pub postcond_rejects_trivial: Signal,
    pub has_exec_oracle: Signal,
    pub has_metamorphic: Signal,
    pub payoff_elision: Signal,
    pub payoff_halting: Signal,
    pub payoff_retry: Signal,
    pub payoff_fast_path: Signal,
    pub payoff_upstream: Signal,
    pub blast_radius: Signal,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct TriageKernelOut {
    pub aeneas_fit: ScoreOut,
    pub check_elision_payoff: ScoreOut,
    pub halting_payoff: ScoreOut,
    pub envelope_retry_payoff: ScoreOut,
    pub upstack_refinement_payoff: ScoreOut,
    pub proptest_fit: ScoreOut,
    pub kani_fit: ScoreOut,
    pub fan_in_unknown: bool,
    pub missing_count: u8,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct PooledSignal {
    pub pooled_mean_bps: u16,
    pub spread_bps: u16,
    pub answer_disagreement: bool,
    pub excessive_spread: bool,
    pub uncertain_pooled_mean: bool,
}

pub fn has_any_check_counts(
    div0: u32,
    ovf: u32,
    bnd: u32,
    pan: u32,
    unw: u32,
    oth: u32,
) -> bool {
    div0 != 0 || ovf != 0 || bnd != 0 || pan != 0 || unw != 0 || oth != 0
}

fn validate_signal(s: Signal) -> Result<(), u8> {
    match s {
        Signal::Known(v) => {
            if v > 10_000 {
                return Err(1);
            }
            Ok(())
        }
        Signal::Absent | Signal::Unknown => Ok(()),
    }
}

fn sig0(s: Signal) -> u16 {
    match s {
        Signal::Known(v) => v,
        Signal::Absent | Signal::Unknown => 0,
    }
}

fn is_known(s: Signal) -> bool {
    match s {
        Signal::Known(_) => true,
        Signal::Absent | Signal::Unknown => false,
    }
}

/// The weight of a signal in a weighted mean: zero when it is unanswered.
fn known_weight(s: Signal, w: u16) -> u16 {
    match s {
        Signal::Known(_) => w,
        Signal::Absent | Signal::Unknown => 0,
    }
}

fn missing_bit(s: Signal) -> u8 {
    match s {
        Signal::Known(_) => 0,
        Signal::Absent | Signal::Unknown => 1,
    }
}

pub fn fan_in_factor_bp(f: ObsU32) -> u16 {
    match f {
        ObsU32::Incomplete => 5_000,
        ObsU32::Complete(n) => {
            if n == 0 {
                2_500
            } else if n == 1 {
                5_000
            } else if n <= 3 {
                7_500
            } else {
                10_000
            }
        }
    }
}

pub fn wavg2(a: u16, wa: u16, b: u16, wb: u16) -> u16 {
    let num = (a as u32) * (wa as u32) + (b as u32) * (wb as u32);
    let den = (wa as u32) + (wb as u32);
    (num / den) as u16
}

pub fn wavg3(a: u16, wa: u16, b: u16, wb: u16, c: u16, wc: u16) -> u16 {
    let num = (a as u32) * (wa as u32) + (b as u32) * (wb as u32) + (c as u32) * (wc as u32);
    let den = (wa as u32) + (wb as u32) + (wc as u32);
    (num / den) as u16
}

pub fn mul_bp(x: u16, y: u16) -> u16 {
    (((x as u32) * (y as u32)) / 10_000) as u16
}

pub fn eval_triage_v2(inp: TriageKernelInput) -> Result<TriageKernelOut, u8> {
    validate_signal(inp.non_vacuous)?;
    validate_signal(inp.postcond_rejects_trivial)?;
    validate_signal(inp.has_exec_oracle)?;
    validate_signal(inp.has_metamorphic)?;
    validate_signal(inp.payoff_elision)?;
    validate_signal(inp.payoff_halting)?;
    validate_signal(inp.payoff_retry)?;
    validate_signal(inp.payoff_fast_path)?;
    validate_signal(inp.payoff_upstream)?;
    validate_signal(inp.blast_radius)?;

    let missing_count = missing_bit(inp.non_vacuous)
        + missing_bit(inp.postcond_rejects_trivial)
        + missing_bit(inp.has_exec_oracle)
        + missing_bit(inp.has_metamorphic)
        + missing_bit(inp.payoff_elision)
        + missing_bit(inp.payoff_halting)
        + missing_bit(inp.payoff_retry)
        + missing_bit(inp.payoff_fast_path)
        + missing_bit(inp.payoff_upstream)
        + missing_bit(inp.blast_radius);

    let fan_in_unknown = match inp.fan_in_obs {
        ObsU32::Incomplete => true,
        ObsU32::Complete(_) => false,
    };
    let f_bp = fan_in_factor_bp(inp.fan_in_obs);

    let aeneas_fit = match inp.coverage {
        Coverage::Unknown => ScoreOut::Unassessed,
        Coverage::Blocked => ScoreOut::Assessed(0),
        Coverage::SupportedConfirmed => ScoreOut::Assessed(wavg3(
            10_000,
            2,
            sig0(inp.non_vacuous),
            known_weight(inp.non_vacuous, 1),
            sig0(inp.postcond_rejects_trivial),
            known_weight(inp.postcond_rejects_trivial, 1),
        )),
    };

    let check_elision_payoff = if !inp.checks.opt_elision_complete {
        ScoreOut::Unassessed
    } else if !inp.checks.surviving_opt_any {
        ScoreOut::Assessed(0)
    } else if !is_known(inp.payoff_elision) {
        ScoreOut::Unassessed
    } else {
        ScoreOut::Assessed(mul_bp(
            wavg3(
                10_000,
                1,
                sig0(inp.payoff_elision),
                6,
                sig0(inp.blast_radius),
                known_weight(inp.blast_radius, 3),
            ),
            f_bp,
        ))
    };

    let halting_payoff = match inp.loop_obs {
        ObsLoops::Incomplete => ScoreOut::Unassessed,
        ObsLoops::Complete {
            has_loops,
            is_recursive,
        } => {
            if !has_loops && !is_recursive {
                ScoreOut::Assessed(0)
            } else if !is_known(inp.payoff_halting) {
                ScoreOut::Unassessed
            } else {
                ScoreOut::Assessed(mul_bp(
                    wavg3(
                        10_000,
                        1,
                        sig0(inp.payoff_halting),
                        6,
                        sig0(inp.blast_radius),
                        known_weight(inp.blast_radius, 3),
                    ),
                    f_bp,
                ))
            }
        }
    };

    let envelope_retry_payoff = if !is_known(inp.payoff_retry) {
        ScoreOut::Unassessed
    } else {
        ScoreOut::Assessed(wavg2(
            sig0(inp.payoff_retry),
            7,
            sig0(inp.blast_radius),
            known_weight(inp.blast_radius, 3),
        ))
    };

    let upstack_refinement_payoff = match inp.fan_in_obs {
        ObsU32::Incomplete => ScoreOut::Unassessed,
        ObsU32::Complete(_) => {
            if !is_known(inp.payoff_fast_path) && !is_known(inp.payoff_upstream) {
                ScoreOut::Unassessed
            } else {
                ScoreOut::Assessed(mul_bp(
                    wavg2(
                        sig0(inp.payoff_fast_path),
                        known_weight(inp.payoff_fast_path, 5),
                        sig0(inp.payoff_upstream),
                        known_weight(inp.payoff_upstream, 5),
                    ),
                    f_bp,
                ))
            }
        }
    };

    // An unanswered signal reads as zero here, so it never wins the maximum.
    let oracle = sig0(inp.has_exec_oracle);
    let meta = sig0(inp.has_metamorphic);
    let proptest_fit = if !is_known(inp.has_exec_oracle) && !is_known(inp.has_metamorphic) {
        ScoreOut::Unassessed
    } else {
        ScoreOut::Assessed(if oracle >= meta { oracle } else { meta })
    };

    let kani_fit = match inp.coverage {
        Coverage::Unknown => ScoreOut::Unassessed,
        Coverage::SupportedConfirmed | Coverage::Blocked => {
            if inp.mut_rec_contract || inp.has_dyn {
                ScoreOut::Assessed(2_500)
            } else if !inp.checks.mir_complete {
                ScoreOut::Unassessed
            } else {
                let base = if inp.checks.known_any || inp.has_unsafe_body {
                    10_000
                } else {
                    5_000
                };
                ScoreOut::Assessed(wavg2(
                    base,
                    6,
                    sig0(inp.blast_radius),
                    known_weight(inp.blast_radius, 4),
                ))
            }
        }
    };

    Ok(TriageKernelOut {
        aeneas_fit,
        check_elision_payoff,
        halting_payoff,
        envelope_retry_payoff,
        upstack_refinement_payoff,
        proptest_fit,
        kani_fit,
        fan_in_unknown,
        missing_count,
    })
}

/// Pool two basis-point (`0..=10_000`) boolean estimates into orthogonal flags.
/// Strict `>` is used for `excessive_spread` (`spread > max_spread_bps`).
#[allow(clippy::manual_abs_diff)]
pub fn pool_signal_pair(
    p_a_bps: u16,
    p_b_bps: u16,
    max_spread_bps: u16,
) -> Result<PooledSignal, u8> {
    if p_a_bps > 10_000 {
        return Err(1);
    }
    if p_b_bps > 10_000 {
        return Err(1);
    }
    if max_spread_bps > 10_000 {
        return Err(1);
    }
    let spread_bps = if p_a_bps >= p_b_bps {
        p_a_bps - p_b_bps
    } else {
        p_b_bps - p_a_bps
    };
    let pooled_mean_bps = (((p_a_bps as u32) + (p_b_bps as u32)) / 2) as u16;
    let a_true = p_a_bps >= 5_000;
    let b_true = p_b_bps >= 5_000;
    let answer_disagreement = a_true != b_true;
    let excessive_spread = spread_bps > max_spread_bps;
    let uncertain_pooled_mean = pooled_mean_bps > 3_500 && pooled_mean_bps < 6_500;
    Ok(PooledSignal {
        pooled_mean_bps,
        spread_bps,
        answer_disagreement,
        excessive_spread,
        uncertain_pooled_mean,
    })
}

/// Deterministic obligation ordering:
/// `(tier_desc, mandatory_first, payoff_bp_desc_unassessed_last)`.
pub fn obligation_precedes(
    tier_a: u8,
    mand_a: bool,
    score_a: ScoreOut,
    tier_b: u8,
    mand_b: bool,
    score_b: ScoreOut,
) -> bool {
    if tier_a != tier_b {
        return tier_a > tier_b;
    }
    if mand_a != mand_b {
        return mand_a;
    }
    match (score_a, score_b) {
        (ScoreOut::Assessed(va), ScoreOut::Assessed(vb)) => va > vb,
        (ScoreOut::Assessed(_), ScoreOut::Unassessed) => true,
        (ScoreOut::Unassessed, ScoreOut::Assessed(_)) => false,
        (ScoreOut::Unassessed, ScoreOut::Unassessed) => false,
    }
}
