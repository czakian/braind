//! M9 derived temporal validity: `[valid_from, valid_to)` intervals
//! computed purely from a record's version chain (rev order + version
//! timestamps + tombstone flags). No persisted state, no mutation of the
//! append-only record — intervals are recomputable and never authoritative.

use chrono::{DateTime, Utc};
use serde::Serialize;

/// One version event in a chain: the input to the derivation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionEvent {
    pub version_id: String,
    pub rev: i64,
    pub created_at: DateTime<Utc>,
    pub tombstone: bool,
}

/// One derived interval. `valid_to: None` means open-ended (still current).
/// A tombstone version gets an empty interval `[t, t)`: it terminates the
/// chain at `t` without itself being valid content at any instant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ValidityInterval {
    pub version_id: String,
    pub rev: i64,
    pub valid_from: DateTime<Utc>,
    pub valid_to: Option<DateTime<Utc>>,
    pub tombstone: bool,
}

impl ValidityInterval {
    /// Whether `t` lies in `[valid_from, valid_to)`.
    pub fn contains(&self, t: DateTime<Utc>) -> bool {
        !self.tombstone && t >= self.valid_from && self.valid_to.is_none_or(|end| t < end)
    }
    pub fn is_open(&self) -> bool {
        self.valid_to.is_none()
    }
}

/// Derive intervals from an unordered event history. Sorted by
/// `(rev, created_at, version_id)` so the result is order-independent;
/// pure, so calling it twice on the same history is idempotent.
pub fn derive_validity(events: impl IntoIterator<Item = VersionEvent>) -> Vec<ValidityInterval> {
    let mut ev: Vec<VersionEvent> = events.into_iter().collect();
    ev.sort_by(|a, b| {
        a.rev
            .cmp(&b.rev)
            .then(a.created_at.cmp(&b.created_at))
            .then(a.version_id.cmp(&b.version_id))
    });
    // Duplicate revs are an index conflict upstream; keep the first by the
    // deterministic order so derivation stays total and non-overlapping.
    ev.dedup_by(|next, keep| next.rev == keep.rev);
    // Effective starts are clamped monotonic: a clock step-back or a
    // backdated migrated version must not invert an interval or make two
    // intervals overlap. Rev order remains the authority on succession.
    let mut starts: Vec<DateTime<Utc>> = Vec::with_capacity(ev.len());
    for e in &ev {
        let s = starts.last().map_or(e.created_at, |p| e.created_at.max(*p));
        starts.push(s);
    }
    let n = ev.len();
    ev.iter()
        .enumerate()
        .map(|(i, e)| {
            let valid_to = if i + 1 < n {
                Some(starts[i + 1])
            } else if e.tombstone {
                Some(starts[i])
            } else {
                None
            };
            ValidityInterval {
                version_id: e.version_id.clone(),
                rev: e.rev,
                valid_from: starts[i],
                valid_to,
                tombstone: e.tombstone,
            }
        })
        .collect()
}

/// The interval valid at `t`, if any: the highest-rev non-tombstone
/// version whose interval contains `t`. `None` before the first version,
/// at/after a tombstone, and for an empty chain — never an error.
pub fn version_at(intervals: &[ValidityInterval], t: DateTime<Utc>) -> Option<&ValidityInterval> {
    intervals.iter().rev().find(|i| i.contains(t))
}

/// Whether the chain's current (highest-rev) version is tombstoned.
pub fn chain_tombstoned(intervals: &[ValidityInterval]) -> bool {
    intervals.last().is_some_and(|i| i.tombstone)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn ts(s: i64) -> DateTime<Utc> {
        Utc.timestamp_opt(s, 0).unwrap()
    }
    fn ev(version: &str, rev: i64, at: i64, tomb: bool) -> VersionEvent {
        VersionEvent {
            version_id: version.into(),
            rev,
            created_at: ts(at),
            tombstone: tomb,
        }
    }

    #[test]
    fn intervals_never_overlap_and_chain_properties_hold() {
        let iv = derive_validity([
            ev("v1", 1, 100, false),
            ev("v2", 2, 200, false),
            ev("v3", 3, 300, false),
        ]);
        assert_eq!(iv.len(), 3);
        for w in iv.windows(2) {
            assert_eq!(w[0].valid_to, Some(w[1].valid_from));
            assert!(w[0].valid_from < w[1].valid_from);
        }
        // Current version open-ended iff not tombstoned.
        assert!(iv.last().unwrap().is_open());
        // Boundaries: [from, to) — start inclusive, end exclusive.
        assert_eq!(version_at(&iv, ts(99)), None);
        assert_eq!(version_at(&iv, ts(100)).unwrap().version_id, "v1");
        assert_eq!(version_at(&iv, ts(199)).unwrap().version_id, "v1");
        assert_eq!(version_at(&iv, ts(200)).unwrap().version_id, "v2");
        assert_eq!(version_at(&iv, ts(10_000)).unwrap().version_id, "v3");
    }

    #[test]
    fn tombstone_terminates_and_is_never_valid_content() {
        let iv = derive_validity([ev("v1", 1, 100, false), ev("v2", 2, 200, true)]);
        assert!(chain_tombstoned(&iv));
        assert!(
            !iv.last().unwrap().is_open(),
            "tombstone interval must not be open"
        );
        assert_eq!(iv.last().unwrap().valid_to, Some(ts(200)));
        assert_eq!(version_at(&iv, ts(150)).unwrap().version_id, "v1");
        assert_eq!(version_at(&iv, ts(200)), None);
        assert_eq!(version_at(&iv, ts(999)), None);
        // Single live version: open-ended.
        let live = derive_validity([ev("v1", 1, 100, false)]);
        assert!(live[0].is_open() && !chain_tombstoned(&live));
    }

    #[test]
    fn randomized_skewed_histories_never_overlap() {
        // Deterministic LCG — no external property-test dependency.
        let mut seed = 0x9e3779b97f4a7c15u64;
        let mut next = move || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            (seed >> 33) as u32
        };
        for _ in 0..200 {
            let n = (next() % 6 + 1) as i64;
            let mut events: Vec<VersionEvent> = (1..=n)
                .map(|rev| {
                    ev(
                        &format!("v{rev}"),
                        rev,
                        (next() % 5) as i64 * 100,
                        rev == n && next() % 2 == 0,
                    )
                })
                .collect();
            // Shuffle deterministically (Fisher-Yates on the LCG).
            for i in (1..events.len()).rev() {
                let j = (next() as usize) % (i + 1);
                events.swap(i, j);
            }
            let iv = derive_validity(events);
            for w in iv.windows(2) {
                assert!(w[0].valid_from <= w[0].valid_to.unwrap_or(DateTime::<Utc>::MAX_UTC));
                assert_eq!(
                    w[0].valid_to,
                    Some(w[1].valid_from),
                    "contiguous, non-overlapping"
                );
            }
            for t in (0..600).step_by(50) {
                let hits = iv.iter().filter(|i| i.contains(ts(t))).count();
                assert!(hits <= 1, "t={t} hits={hits}");
            }
        }
        // Explicit clock step-back: rev2 backdated before rev1.
        let iv = derive_validity([ev("v1", 1, 300, false), ev("v2", 2, 100, false)]);
        assert!(iv[0].valid_from <= iv[0].valid_to.unwrap());
        assert_eq!(version_at(&iv, ts(300)).unwrap().version_id, "v2");
    }

    #[test]
    fn derivation_is_idempotent_and_order_independent() {
        let a = derive_validity([ev("v2", 2, 200, false), ev("v1", 1, 100, false)]);
        let b = derive_validity([ev("v1", 1, 100, false), ev("v2", 2, 200, false)]);
        assert_eq!(a, b);
        assert_eq!(
            a,
            derive_validity(a.iter().map(|i| ev(
                &i.version_id,
                i.rev,
                i.valid_from.timestamp(),
                i.tombstone
            )))
        );
        assert!(derive_validity([] as [VersionEvent; 0]).is_empty());
        assert_eq!(version_at(&[], ts(0)), None);
        // Same-timestamp revisions: highest rev wins at that instant.
        let same = derive_validity([ev("v1", 1, 100, false), ev("v2", 2, 100, false)]);
        assert_eq!(version_at(&same, ts(100)).unwrap().version_id, "v2");
        for w in same.windows(2) {
            assert!(w[0].valid_to.unwrap() <= w[1].valid_to.unwrap_or(DateTime::<Utc>::MAX_UTC));
        }
    }
}
