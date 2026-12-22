//! Pure deterministic quota admission kernel for free-tier and token-budget
//! enforcement. Designed for Charon and Aeneas extraction into Lean 4.
//!
//! Rejection reason codes returned in `Err(u8)`:
//! - `1`: `req_tokens == 0` or `req_tokens > tpm_cap`
//! - `2`: requests-per-minute ceiling reached (`rpm_used >= rpm_cap`)
//! - `3`: tokens-per-minute ceiling exceeded (`tpm_used > tpm_cap` or `req_tokens > tpm_cap - tpm_used`)
//! - `4`: requests-per-day ceiling reached (`rpd_used >= rpd_cap`)
//! - `5`: cumulative token ceiling exceeded (`total_used > total_cap` or `req_tokens > total_cap - total_used`)

#[allow(clippy::too_many_arguments)]
pub fn admit_budget(
    rpm_used: u64,
    rpm_cap: u64,
    tpm_used: u64,
    tpm_cap: u64,
    rpd_used: u64,
    rpd_cap: u64,
    total_used: u64,
    total_cap: u64,
    req_tokens: u64,
) -> Result<(u64, u64, u64, u64), u8> {
    if req_tokens == 0 || req_tokens > tpm_cap {
        return Err(1);
    }
    if rpm_used >= rpm_cap {
        return Err(2);
    }
    if tpm_used > tpm_cap || req_tokens > tpm_cap - tpm_used {
        return Err(3);
    }
    if rpd_used >= rpd_cap {
        return Err(4);
    }
    if total_used > total_cap || req_tokens > total_cap - total_used {
        return Err(5);
    }
    Ok((
        rpm_used + 1,
        tpm_used + req_tokens,
        rpd_used + 1,
        total_used + req_tokens,
    ))
}
