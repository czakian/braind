//! Free-tier and spend-ceiling sliding-window budget guard wrapping
//! [`crate::budget_kernel`].
//!
//! Important contract note: preflight reservations use conservative
//! **estimated** token counts (plus explicit completion allowance on generative
//! adapters) because tokenizers differ across upstream services. This prevents
//! accidental runaway or burst calls, while actual upstream billing ceilings
//! remain enforced by the provider account's spend cap.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::budget_kernel::admit_budget;
use crate::error::{DecideError, Result};

/// Conservative defaults staying strictly inside the Gemini Decision 2 Free Tier
/// (Google AI Studio Free Tier: 200 RPM, 50,000 TPM, 10,000 RPD).
pub const FREE_TIER_DEFAULT_RPM: u64 = 150;
pub const FREE_TIER_DEFAULT_TPM: u64 = 40_000;
pub const FREE_TIER_DEFAULT_RPD: u64 = 5_000;
/// Default cumulative token cap per shared quota scope (~$0.025 at $0.10/1M tokens).
pub const FREE_TIER_DEFAULT_TOTAL_TOKENS: u64 = 250_000;

const MINUTE_WINDOW: Duration = Duration::from_secs(60);
const DAY_WINDOW: Duration = Duration::from_secs(86_400);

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
        Self::unbounded()
    }
}

impl BudgetLimits {
    /// Default unthrottled mode: live spend/rate caps are enforced upstream by
    /// the user's OpenAI/Gemini account limits.
    pub const fn unbounded() -> Self {
        Self {
            max_rpm: u64::MAX,
            max_tpm: u64::MAX,
            max_rpd: u64::MAX,
            max_total_tokens: u64::MAX,
        }
    }

    pub const fn is_unbounded(&self) -> bool {
        self.max_rpm == u64::MAX
            && self.max_tpm == u64::MAX
            && self.max_rpd == u64::MAX
            && self.max_total_tokens == u64::MAX
    }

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
struct MinuteEntry {
    id: u64,
    at: Instant,
    tokens: u64,
}

#[derive(Debug)]
struct DayEntry {
    id: u64,
    at: Instant,
}

#[derive(Debug)]
struct WindowState {
    next_id: u64,
    minute_entries: VecDeque<MinuteEntry>,
    day_entries: VecDeque<DayEntry>,
    total_tokens_used: u64,
}

impl WindowState {
    fn prune(&mut self, now: Instant) {
        while let Some(front) = self.minute_entries.front() {
            if now.saturating_duration_since(front.at) >= MINUTE_WINDOW {
                self.minute_entries.pop_front();
            } else {
                break;
            }
        }
        while let Some(front) = self.day_entries.front() {
            if now.saturating_duration_since(front.at) >= DAY_WINDOW {
                self.day_entries.pop_front();
            } else {
                break;
            }
        }
    }

    fn rpm_used(&self) -> u64 {
        self.minute_entries.len() as u64
    }

    fn tpm_used(&self) -> u64 {
        self.minute_entries
            .iter()
            .fold(0u64, |acc, e| acc.saturating_add(e.tokens))
    }

    fn rpd_used(&self) -> u64 {
        self.day_entries.len() as u64
    }
}

/// Thread-safe true sliding-window rate and token budget guard.
///
/// Profiles sharing an upstream quota scope share one `Arc<BudgetGuard>`.
/// Unreconciled reservations (timeouts, transport errors) keep their
/// conservative estimated token charge rather than freeing quota blindly.
#[derive(Debug)]
pub struct BudgetGuard {
    limits: BudgetLimits,
    state: Mutex<WindowState>,
}

impl Default for BudgetGuard {
    fn default() -> Self {
        Self::new(BudgetLimits::unbounded())
    }
}

impl BudgetGuard {
    pub fn new(limits: BudgetLimits) -> Self {
        Self {
            limits,
            state: Mutex::new(WindowState {
                next_id: 1,
                minute_entries: VecDeque::new(),
                day_entries: VecDeque::new(),
                total_tokens_used: 0,
            }),
        }
    }

    pub fn limits(&self) -> BudgetLimits {
        self.limits
    }

    pub fn snapshot(&self) -> BudgetSnapshot {
        self.snapshot_at(Instant::now())
    }

    pub fn snapshot_at(&self, now: Instant) -> BudgetSnapshot {
        let mut st = self.state.lock().expect("budget mutex poisoned");
        st.prune(now);
        BudgetSnapshot {
            rpm_used: st.rpm_used(),
            tpm_used: st.tpm_used(),
            rpd_used: st.rpd_used(),
            total_tokens_used: st.total_tokens_used,
            limits: self.limits,
        }
    }

    /// Check and reserve `est_tokens` against all four caps at `Instant::now()`.
    pub fn reserve(&self, est_tokens: u64) -> Result<BudgetReservation<'_>> {
        self.reserve_at(Instant::now(), est_tokens)
    }

    /// Check and reserve `est_tokens` against all four caps at an explicit clock `now`.
    pub fn reserve_at(&self, now: Instant, est_tokens: u64) -> Result<BudgetReservation<'_>> {
        let (entry_id, reserved_tokens) = self.admit_entry_at(now, est_tokens)?;
        Ok(BudgetReservation {
            guard: self,
            entry_id,
            reserved_tokens,
        })
    }

    /// Check and reserve `est_tokens`, returning an `'static` owned handle used
    /// by multi-provider `prepare()` so un-dispatched reservations can be rolled
    /// back cleanly if another provider fails pre-dispatch preparation.
    pub fn reserve_owned(self: &Arc<Self>, est_tokens: u64) -> Result<OwnedBudgetReservation> {
        let (entry_id, reserved_tokens) = self.admit_entry_at(Instant::now(), est_tokens)?;
        Ok(OwnedBudgetReservation {
            guard: Arc::clone(self),
            entry_id,
            reserved_tokens,
        })
    }

    fn admit_entry_at(&self, now: Instant, est_tokens: u64) -> Result<(u64, u64)> {
        let req_tokens = est_tokens.max(1);
        let mut st = self.state.lock().expect("budget mutex poisoned");
        st.prune(now);
        if self.limits.is_unbounded() {
            let id = st.next_id;
            st.next_id = st.next_id.wrapping_add(1).max(1);
            st.minute_entries.push_back(MinuteEntry {
                id,
                at: now,
                tokens: req_tokens,
            });
            st.day_entries.push_back(DayEntry { id, at: now });
            st.total_tokens_used = st.total_tokens_used.saturating_add(req_tokens);
            return Ok((id, req_tokens));
        }
        let rpm_used = st.rpm_used();
        let tpm_used = st.tpm_used();
        let rpd_used = st.rpd_used();
        match admit_budget(
            rpm_used,
            self.limits.max_rpm,
            tpm_used,
            self.limits.max_tpm,
            rpd_used,
            self.limits.max_rpd,
            st.total_tokens_used,
            self.limits.max_total_tokens,
            req_tokens,
        ) {
            Ok((_rpm, _tpm, _rpd, total)) => {
                let id = st.next_id;
                st.next_id = st.next_id.wrapping_add(1).max(1);
                st.minute_entries.push_back(MinuteEntry {
                    id,
                    at: now,
                    tokens: req_tokens,
                });
                st.day_entries.push_back(DayEntry { id, at: now });
                st.total_tokens_used = total;
                Ok((id, req_tokens))
            }
            Err(code) => {
                let reason = match code {
                    1 => format!(
                        "single request token estimate ({req_tokens}) exceeds per-minute cap ({})",
                        self.limits.max_tpm
                    ),
                    2 => format!(
                        "free-tier RPM cap reached ({rpm_used}/{})",
                        self.limits.max_rpm
                    ),
                    3 => format!(
                        "free-tier TPM cap exceeded ({tpm_used} + {req_tokens} > {})",
                        self.limits.max_tpm
                    ),
                    4 => format!(
                        "free-tier RPD cap reached ({rpd_used}/{})",
                        self.limits.max_rpd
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

    fn rollback_entry(&self, entry_id: u64, reserved_tokens: u64) {
        let mut st = self.state.lock().expect("budget mutex poisoned");
        let mut removed = false;
        if let Some(pos) = st.minute_entries.iter().position(|e| e.id == entry_id) {
            st.minute_entries.remove(pos);
            removed = true;
        }
        if let Some(pos) = st.day_entries.iter().position(|e| e.id == entry_id) {
            st.day_entries.remove(pos);
            removed = true;
        }
        if removed {
            st.total_tokens_used = st.total_tokens_used.saturating_sub(reserved_tokens);
        }
    }

    fn reconcile_at(&self, entry_id: u64, reserved_tokens: u64, actual_tokens: u64, now: Instant) {
        let mut st = self.state.lock().expect("budget mutex poisoned");
        st.prune(now);
        // Always adjust cumulative total_tokens_used to reflect provider-reported actuals
        // (never refund below 0 and never drop excess even if the minute window already expired).
        if actual_tokens > reserved_tokens {
            let extra = actual_tokens - reserved_tokens;
            st.total_tokens_used = st.total_tokens_used.saturating_add(extra);
        } else if actual_tokens < reserved_tokens {
            let refund = reserved_tokens - actual_tokens;
            st.total_tokens_used = st.total_tokens_used.saturating_sub(refund);
        }
        // Update the reservation's OWN minute entry if it is still within its 60s window
        // (leaving unrelated windows untouched).
        if let Some(entry) = st.minute_entries.iter_mut().find(|e| e.id == entry_id) {
            entry.tokens = actual_tokens;
        }
    }
}

pub struct BudgetReservation<'a> {
    guard: &'a BudgetGuard,
    entry_id: u64,
    reserved_tokens: u64,
}

impl BudgetReservation<'_> {
    /// Record provider-reported input+output tokens against this reservation's
    /// original window entry (and always against cumulative total usage).
    pub fn commit_actual(self, actual_tokens: u64) {
        self.commit_actual_at(actual_tokens, Instant::now());
    }

    pub fn commit_actual_at(self, actual_tokens: u64, now: Instant) {
        self.guard
            .reconcile_at(self.entry_id, self.reserved_tokens, actual_tokens, now);
    }
}

/// Owned reservation handle with explicit pre-send rollback only.
pub struct OwnedBudgetReservation {
    guard: Arc<BudgetGuard>,
    entry_id: u64,
    reserved_tokens: u64,
}

impl OwnedBudgetReservation {
    pub fn commit_actual(self, actual_tokens: u64) {
        self.guard.reconcile_at(
            self.entry_id,
            self.reserved_tokens,
            actual_tokens,
            Instant::now(),
        );
    }

    pub(crate) fn rollback_before_send(self) {
        self.guard
            .rollback_entry(self.entry_id, self.reserved_tokens);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_kernel_enforces_every_ceiling_and_avoids_overflow() {
        assert_eq!(admit_budget(0, 10, 0, 100, 0, 100, 0, 1000, 0), Err(1));
        assert_eq!(admit_budget(0, 10, 0, 100, 0, 100, 0, 1000, 101), Err(1));
        assert_eq!(admit_budget(10, 10, 0, 100, 0, 100, 0, 1000, 10), Err(2));
        assert_eq!(admit_budget(0, 10, 95, 100, 0, 100, 0, 1000, 6), Err(3));
        assert_eq!(
            admit_budget(0, 10, u64::MAX, u64::MAX, 0, 100, 0, u64::MAX, 1),
            Err(3)
        );
        assert_eq!(admit_budget(0, 10, 0, 100, 50, 50, 0, 1000, 10), Err(4));
        assert_eq!(admit_budget(0, 10, 0, 100, 0, 50, 995, 1000, 6), Err(5));
        assert_eq!(
            admit_budget(9, 10, 90, 100, 49, 50, 990, 1000, 10),
            Ok((10, 100, 50, 1000))
        );
    }

    #[test]
    fn sliding_window_prevents_boundary_burst_and_reconciles_own_entry() {
        let guard = BudgetGuard::new(BudgetLimits {
            max_rpm: 1,
            max_tpm: 100,
            max_rpd: 10,
            max_total_tokens: 200,
        });
        let t0 = Instant::now();
        // Call at t = 59.9s occupies the sliding 60s window.
        let r1 = guard
            .reserve_at(t0 + Duration::from_millis(59_900), 60)
            .unwrap();
        // Call at t = 60.1s MUST still be blocked (true sliding window, not fixed reset!).
        assert!(matches!(
            guard.reserve_at(t0 + Duration::from_millis(60_100), 10),
            Err(DecideError::BudgetExceeded(_))
        ));
        // Late reconciliation after t0 + 120s must NOT charge the new minute window,
        // while still updating cumulative total_tokens_used.
        r1.commit_actual_at(90, t0 + Duration::from_secs(125));
        let snap = guard.snapshot_at(t0 + Duration::from_secs(125));
        assert_eq!(snap.rpm_used, 0);
        assert_eq!(snap.tpm_used, 0);
        assert_eq!(snap.total_tokens_used, 90);
        // After 60s have elapsed since the first call, a new reservation fits cleanly.
        let r2 = guard.reserve_at(t0 + Duration::from_secs(125), 80).unwrap();
        // Unreconciled reservation keeps its conservative charge when dropped.
        let _unreconciled = r2;
        let snap2 = guard.snapshot_at(t0 + Duration::from_secs(126));
        assert_eq!(snap2.tpm_used, 80);
        assert_eq!(snap2.total_tokens_used, 170);
    }

    #[test]
    fn concurrent_reservations_cannot_overshoot_estimate_cap() {
        use std::sync::Arc;
        let guard = Arc::new(BudgetGuard::new(BudgetLimits {
            max_rpm: 100,
            max_tpm: 100,
            max_rpd: 100,
            max_total_tokens: 100,
        }));
        let mut handles = Vec::new();
        for _ in 0..8 {
            let g = Arc::clone(&guard);
            handles.push(std::thread::spawn(move || g.reserve(40).is_ok()));
        }
        let admitted = handles
            .into_iter()
            .map(|h| h.join().unwrap())
            .filter(|&ok| ok)
            .count();
        assert_eq!(admitted, 2);
        let snap = guard.snapshot();
        assert_eq!(snap.tpm_used, 80);
        assert_eq!(snap.total_tokens_used, 80);
    }

    #[test]
    fn reconcile_refunds_overestimated_reservation_in_window_and_total() {
        let guard = BudgetGuard::new(BudgetLimits {
            max_rpm: 10,
            max_tpm: 100,
            max_rpd: 10,
            max_total_tokens: 100,
        });
        let t0 = Instant::now();
        let r1 = guard.reserve_at(t0, 80).unwrap();
        r1.commit_actual_at(30, t0 + Duration::from_secs(1));
        let snap = guard.snapshot_at(t0 + Duration::from_secs(1));
        assert_eq!(snap.tpm_used, 30);
        assert_eq!(snap.total_tokens_used, 30);
        // The refunded 50 tokens are immediately reusable within the same window and total budget.
        let _r2 = guard.reserve_at(t0 + Duration::from_secs(2), 70).unwrap();
        let snap2 = guard.snapshot_at(t0 + Duration::from_secs(2));
        assert_eq!(snap2.tpm_used, 100);
        assert_eq!(snap2.total_tokens_used, 100);
    }
}
