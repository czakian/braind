//! Free-tier and spend-ceiling budget enforcement wrapping [`crate::budget_kernel`].

use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::budget_kernel::admit_budget;
use crate::error::{DecideError, Result};

/// Conservative defaults staying strictly inside the Gemini Decision 2 Free Tier
/// (Google AI Studio Free Tier: 200 RPM, 50,000 TPM, 10,000 RPD).
pub const FREE_TIER_DEFAULT_RPM: u64 = 150;
pub const FREE_TIER_DEFAULT_TPM: u64 = 40_000;
pub const FREE_TIER_DEFAULT_RPD: u64 = 5_000;
/// Default cumulative token cap per process (~$0.025 even at $0.10/1M tokens).
pub const FREE_TIER_DEFAULT_TOTAL_TOKENS: u64 = 250_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct BudgetLimits {
    pub max_rpm: u64,
    pub max_tpm: u64,
    pub max_rpd: u64,
    pub max_total_tokens: u64,
}

impl Default for BudgetLimits {
    fn default() -> Self {
        Self::free_tier()
    }
}

impl BudgetLimits {
    pub const fn free_tier() -> Self {
        Self {
            max_rpm: FREE_TIER_DEFAULT_RPM,
            max_tpm: FREE_TIER_DEFAULT_TPM,
            max_rpd: FREE_TIER_DEFAULT_RPD,
            max_total_tokens: FREE_TIER_DEFAULT_TOTAL_TOKENS,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct BudgetSnapshot {
    pub rpm_used: u64,
    pub tpm_used: u64,
    pub rpd_used: u64,
    pub total_tokens_used: u64,
    pub limits: BudgetLimits,
}

#[derive(Debug)]
struct WindowState {
    minute_started: Instant,
    day_started: Instant,
    rpm_used: u64,
    tpm_used: u64,
    rpd_used: u64,
    total_tokens_used: u64,
}

/// Thread-safe sliding-window rate and token budget guard.
#[derive(Debug)]
pub struct BudgetGuard {
    limits: BudgetLimits,
    state: Mutex<WindowState>,
}

impl Default for BudgetGuard {
    fn default() -> Self {
        Self::new(BudgetLimits::free_tier())
    }
}

impl BudgetGuard {
    pub fn new(limits: BudgetLimits) -> Self {
        let now = Instant::now();
        Self {
            limits,
            state: Mutex::new(WindowState {
                minute_started: now,
                day_started: now,
                rpm_used: 0,
                tpm_used: 0,
                rpd_used: 0,
                total_tokens_used: 0,
            }),
        }
    }

    pub fn limits(&self) -> BudgetLimits {
        self.limits
    }

    pub fn snapshot(&self) -> BudgetSnapshot {
        let mut st = self.state.lock().expect("budget mutex poisoned");
        Self::roll_windows(&mut st, Instant::now());
        BudgetSnapshot {
            rpm_used: st.rpm_used,
            tpm_used: st.tpm_used,
            rpd_used: st.rpd_used,
            total_tokens_used: st.total_tokens_used,
            limits: self.limits,
        }
    }

    fn roll_windows(st: &mut WindowState, now: Instant) {
        if now.duration_since(st.minute_started) >= Duration::from_secs(60) {
            st.minute_started = now;
            st.rpm_used = 0;
            st.tpm_used = 0;
        }
        if now.duration_since(st.day_started) >= Duration::from_secs(86_400) {
            st.day_started = now;
            st.rpd_used = 0;
        }
    }

    /// Check and reserve `est_tokens` against all four caps via the verified kernel.
    pub fn reserve(&self, est_tokens: u64) -> Result<BudgetReservation<'_>> {
        let req_tokens = est_tokens.max(1);
        let mut st = self.state.lock().expect("budget mutex poisoned");
        Self::roll_windows(&mut st, Instant::now());
        match admit_budget(
            st.rpm_used,
            self.limits.max_rpm,
            st.tpm_used,
            self.limits.max_tpm,
            st.rpd_used,
            self.limits.max_rpd,
            st.total_tokens_used,
            self.limits.max_total_tokens,
            req_tokens,
        ) {
            Ok((rpm, tpm, rpd, total)) => {
                st.rpm_used = rpm;
                st.tpm_used = tpm;
                st.rpd_used = rpd;
                st.total_tokens_used = total;
                Ok(BudgetReservation {
                    guard: self,
                    reserved_tokens: req_tokens,
                })
            }
            Err(code) => {
                let reason = match code {
                    1 => format!(
                        "single request token estimate ({req_tokens}) exceeds per-minute cap ({})",
                        self.limits.max_tpm
                    ),
                    2 => format!(
                        "free-tier RPM cap reached ({}/{})",
                        st.rpm_used, self.limits.max_rpm
                    ),
                    3 => format!(
                        "free-tier TPM cap exceeded ({} + {req_tokens} > {})",
                        st.tpm_used, self.limits.max_tpm
                    ),
                    4 => format!(
                        "free-tier RPD cap reached ({}/{})",
                        st.rpd_used, self.limits.max_rpd
                    ),
                    _ => format!(
                        "cumulative token budget exceeded ({} + {req_tokens} > {})",
                        st.total_tokens_used, self.limits.max_total_tokens
                    ),
                };
                Err(DecideError::BudgetExceeded(reason))
            }
        }
    }

    fn reconcile(&self, reserved_tokens: u64, actual_tokens: u64) {
        if actual_tokens <= reserved_tokens {
            return;
        }
        let extra = actual_tokens - reserved_tokens;
        let mut st = self.state.lock().expect("budget mutex poisoned");
        st.tpm_used = st.tpm_used.saturating_add(extra);
        st.total_tokens_used = st.total_tokens_used.saturating_add(extra);
    }
}

pub struct BudgetReservation<'a> {
    guard: &'a BudgetGuard,
    reserved_tokens: u64,
}

impl BudgetReservation<'_> {
    /// Record actual provider-reported input+output tokens if higher than estimated.
    pub fn commit_actual(self, actual_tokens: u64) {
        self.guard.reconcile(self.reserved_tokens, actual_tokens);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_kernel_enforces_every_ceiling_and_avoids_overflow() {
        // Code 1: zero or > tpm_cap
        assert_eq!(admit_budget(0, 10, 0, 100, 0, 100, 0, 1000, 0), Err(1));
        assert_eq!(admit_budget(0, 10, 0, 100, 0, 100, 0, 1000, 101), Err(1));
        // Code 2: RPM full
        assert_eq!(admit_budget(10, 10, 0, 100, 0, 100, 0, 1000, 10), Err(2));
        // Code 3: TPM overflow / u64::MAX safety
        assert_eq!(admit_budget(0, 10, 95, 100, 0, 100, 0, 1000, 6), Err(3));
        assert_eq!(
            admit_budget(0, 10, u64::MAX, u64::MAX, 0, 100, 0, u64::MAX, 1),
            Err(3)
        );
        // Code 4: RPD full
        assert_eq!(admit_budget(0, 10, 0, 100, 50, 50, 0, 1000, 10), Err(4));
        // Code 5: Total cap exceeded
        assert_eq!(admit_budget(0, 10, 0, 100, 0, 50, 995, 1000, 6), Err(5));
        // Exact boundary admit
        assert_eq!(
            admit_budget(9, 10, 90, 100, 49, 50, 990, 1000, 10),
            Ok((10, 100, 50, 1000))
        );
    }
}
