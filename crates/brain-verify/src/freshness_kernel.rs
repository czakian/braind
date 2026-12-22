//! Pure deterministic proof-receipt freshness decision kernel.
//!
//! Kept free of external crate imports and derives and written with explicit
//! nested `if` branches (avoiding `&&` Prop-tuple quirks in Charon/Aeneas).
//!
//! Error codes:
//! - `1`: `input_count == 0` (a proof receipt must bind at least one input)

pub fn check_receipt_freshness(
    input_count: u32,
    verdict_proved: bool,
    standard_axioms_only: bool,
    negatives_passed: bool,
    obligation_matches: bool,
    all_inputs_match: bool,
) -> Result<bool, u8> {
    if input_count == 0 {
        return Err(1);
    }
    if verdict_proved {
        if standard_axioms_only {
            if negatives_passed {
                if obligation_matches {
                    if all_inputs_match {
                        return Ok(true);
                    }
                    return Ok(false);
                }
                return Ok(false);
            }
            return Ok(false);
        }
        return Ok(false);
    }
    Ok(false)
}
