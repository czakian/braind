//! Pure deterministic pair-consensus kernel for comparing two calibrated
//! boolean decision-model probabilities (in basis points `0..=10_000`).
//!
//! Kept free of external crate imports and `#[derive(Debug)]` so Charon and
//! Aeneas extract it directly into Lean 4 with zero `core.fmt` axioms.
//!
//! Error codes returned in `Err(u8)`:
//! - `1`: any basis-point input exceeds `10_000` (100.00%).

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum PairVerdict {
    AgreedTrue = 0,
    AgreedFalse = 1,
    Divergent = 2,
}

/// Adjudicate agreement between two boolean probabilities (`p_a_bps`, `p_b_bps`)
/// using threshold `>= 5_000` for `true` and maximum absolute spread `max_spread_bps`.
#[allow(clippy::manual_abs_diff)]
pub fn adjudicate_boolean_pair(
    p_a_bps: u16,
    p_b_bps: u16,
    max_spread_bps: u16,
) -> Result<PairVerdict, u8> {
    if p_a_bps > 10_000 {
        return Err(1);
    }
    if p_b_bps > 10_000 {
        return Err(1);
    }
    if max_spread_bps > 10_000 {
        return Err(1);
    }
    let spread = if p_a_bps >= p_b_bps {
        p_a_bps - p_b_bps
    } else {
        p_b_bps - p_a_bps
    };
    if spread <= max_spread_bps {
        if p_a_bps >= 5_000 {
            if p_b_bps >= 5_000 {
                return Ok(PairVerdict::AgreedTrue);
            }
            return Ok(PairVerdict::Divergent);
        }
        if p_b_bps < 5_000 {
            return Ok(PairVerdict::AgreedFalse);
        }
        return Ok(PairVerdict::Divergent);
    }
    Ok(PairVerdict::Divergent)
}
