//! A replay owns one slot through the baseline, audit and negative phase.
//! Extra workers borrow a separate host slot for one mutant at a time.
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;

use brain_decide::ReplaySlotGuard;

use crate::error::{Result, VerifyError};

/// Settings for CLI and MCP callers that already hold a host replay slot.
pub struct ReplayWorkers<'a> {
    pub slot: &'a ReplaySlotGuard,
    /// Upper bound including the primary slot. By default use idle host slots.
    pub jobs: Option<NonZeroUsize>,
    /// Allow local reuse of successful negative controls for identical inputs.
    pub memoize: bool,
    /// Discard matching cached checks and replace them with fresh results.
    pub refresh: bool,
}

pub(super) fn run(
    workers: Option<&ReplayWorkers<'_>>,
    count: usize,
    check: impl Fn(usize) -> Result<()> + Sync,
) -> Result<()> {
    let Some(workers) = workers else {
        return (0..count).try_for_each(check);
    };
    let limit = crate::classify_kernel::worker_limit(
        workers.jobs.map_or(workers.slot.max_slots, NonZeroUsize::get),
        workers.slot.max_slots,
        count,
    );
    if limit <= 1 {
        return (0..count).try_for_each(check);
    }

    // Claim indices in manifest order. A failure stops new claims. Every
    // earlier index has already been assigned and will finish before return.
    let next = AtomicUsize::new(0);
    let work = |primary: bool| -> Option<(usize, VerifyError)> {
        while next.load(Ordering::Relaxed) < count {
            let permit = if primary {
                None
            } else {
                match workers.slot.try_acquire_sibling() {
                    Ok(Some(slot)) => Some(slot),
                    Ok(None) => {
                        // The primary can always make progress. Try again if a
                        // sibling replay finishes while this one is running.
                        thread::sleep(Duration::from_millis(100));
                        continue;
                    }
                    Err(e) => {
                        next.store(count, Ordering::Relaxed);
                        return Some((count, VerifyError::Toolchain(e)));
                    }
                }
            };
            let index = next.fetch_add(1, Ordering::Relaxed);
            if index >= count {
                break;
            }
            if let Err(e) = check(index) {
                next.store(count, Ordering::Relaxed);
                return Some((index, e));
            }
            drop(permit);
            if !primary && next.load(Ordering::Relaxed) < count {
                // Give queued primary replays a polling interval to take a slot.
                thread::sleep(Duration::from_millis(25));
            }
        }
        None
    };

    thread::scope(|scope| {
        let mut handles = Vec::new();
        for _ in 1..limit {
            handles.push(thread::Builder::new().spawn_scoped(scope, || work(false))?);
        }
        let mut first = work(true);
        for handle in handles {
            let error = handle
                .join()
                .map_err(|_| VerifyError::Toolchain("negative-control worker panicked".into()))?;
            first = first.into_iter().chain(error).min_by_key(|(i, _)| *i);
        }
        first.map_or(Ok(()), |(_, error)| Err(error))
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use brain_decide::acquire_replay_slot;
    use std::sync::{Condvar, Mutex};

    fn pool(size: usize) -> (tempfile::TempDir, ReplaySlotGuard) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("coord.toml"),
            format!("max_concurrent_replays = {size}\n"),
        )
        .unwrap();
        let slot = acquire_replay_slot(dir.path(), None, Duration::ZERO).unwrap();
        (dir, slot)
    }

    #[test]
    fn limit_handles_empty_work_and_machine_bounds() {
        for jobs in [0, 1, 8, usize::MAX] {
            for slots in [1, 3, 8, 64] {
                for count in [0, 1, 46, usize::MAX] {
                    let limit = crate::classify_kernel::worker_limit(jobs, slots, count);
                    assert_eq!(limit, jobs.min(slots).min(count));
                }
            }
        }
    }

    #[test]
    fn overlaps_but_respects_other_replays_and_job_limit() {
        for (jobs, other_replays, expected) in [
            (None, 1, 3),
            (Some(2), 0, 2),
            (Some(1), 0, 1),
            (Some(12), 3, 1),
        ] {
            let (_dir, slot) = pool(4);
            let others: Vec<_> = (0..other_replays)
                .map(|_| slot.try_acquire_sibling().unwrap().unwrap())
                .collect();
            let workers = ReplayWorkers {
                slot: &slot,
                jobs: jobs.and_then(NonZeroUsize::new),
                memoize: false,
                refresh: false,
            };
            let active = AtomicUsize::new(0);
            let started = Mutex::new(Vec::new());
            let cv = Condvar::new();
            run(Some(&workers), 12, |i| {
                assert!(active.fetch_add(1, Ordering::SeqCst) < expected);
                let mut order = started.lock().unwrap();
                order.push(i);
                cv.notify_all();
                // Hold the first jobs until the expected overlap is observed.
                // A serial implementation fails with a bounded wait.
                let (guard, _) = cv
                    .wait_timeout_while(order, Duration::from_secs(5), |s| s.len() < expected)
                    .unwrap();
                assert!(guard.len() >= expected);
                active.fetch_sub(1, Ordering::SeqCst);
                Ok(())
            })
            .unwrap();
            let mut indices = started.into_inner().unwrap();
            indices.sort_unstable();
            assert_eq!(indices, (0..12).collect::<Vec<_>>());
            drop(others);
            let _released: Vec<_> = (0..3)
                .map(|_| slot.try_acquire_sibling().unwrap().unwrap())
                .collect();
            assert!(slot.try_acquire_sibling().unwrap().is_none());
        }
    }

    #[test]
    fn reports_first_manifest_failure_even_when_later_job_fails_first() {
        let (_dir, slot) = pool(2);
        let workers = ReplayWorkers {
            slot: &slot,
            jobs: None,
            memoize: false,
            refresh: false,
        };
        let later = Mutex::new(false);
        let cv = Condvar::new();
        let err = run(Some(&workers), 8, |i| {
            if i == 0 {
                let (done, _) = cv
                    .wait_timeout_while(later.lock().unwrap(), Duration::from_secs(5), |v| !*v)
                    .unwrap();
                assert!(*done);
                thread::sleep(Duration::from_millis(25));
            } else {
                assert_eq!(i, 1);
                *later.lock().unwrap() = true;
                cv.notify_all();
            }
            Err(VerifyError::NegativeSurvived {
                name: i.to_string(),
                file: "proof".into(),
            })
        })
        .unwrap_err();
        assert!(matches!(err, VerifyError::NegativeSurvived { name, .. } if name == "0"));
    }
}
