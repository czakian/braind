use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use brain_decide::{
    acquire_replay_slot, BudgetGuard, BudgetLimits, DecideConfig, DecideError, DecisionProvider,
    DecisionQuestion, DecisionRegistry, DecisionRequest, GeminiDecisionsConfig, InputBlock,
    OpenAiCompatConfig, OpenAiDecisionsConfig, ProviderProfileConfig,
};
use tempfile::tempdir;

#[test]
fn replay_pool_refuses_conflicting_per_home_override_and_serializes_slots() {
    let coord = tempdir().unwrap();
    fs::write(
        coord.path().join("coord.toml"),
        "max_concurrent_replays = 1\n",
    )
    .unwrap();

    // Conflicting per-home override (4 vs authoritative 1) refused before lock acquisition.
    let err = acquire_replay_slot(
        coord.path(),
        Some((4, std::path::Path::new("/home-b/prove-rs.toml"))),
        Duration::from_millis(200),
    )
    .unwrap_err();
    assert!(err.contains("/home-b/prove-rs.toml"));
    assert!(err.contains("coord.toml"));

    // Matching override acquires slot 0; second caller times out while slot 0 is held.
    let guard = acquire_replay_slot(
        coord.path(),
        Some((1, std::path::Path::new("/home-a/prove-rs.toml"))),
        Duration::from_millis(200),
    )
    .unwrap();
    assert_eq!(guard.slot, 0);
    let timeout_err =
        acquire_replay_slot(coord.path(), None, Duration::from_millis(80)).unwrap_err();
    assert!(timeout_err.contains("timed out"));
    drop(guard);

    // After release, slot 0 is immediately reusable.
    let reacquired = acquire_replay_slot(coord.path(), None, Duration::from_millis(200)).unwrap();
    assert_eq!(reacquired.slot, 0);
}

#[test]
fn default_decision_registry_and_providers_are_unthrottled() {
    assert!(BudgetLimits::default().is_unbounded());
    assert!(ProviderProfileConfig::default().budget.is_unbounded());
    assert!(GeminiDecisionsConfig::default().budget.is_unbounded());
    assert!(OpenAiDecisionsConfig::default().budget.is_unbounded());
    assert!(OpenAiCompatConfig::default().budget.is_unbounded());

    let reg = DecisionRegistry::from_config(&DecideConfig::default(), None).unwrap();
    assert!(reg.get(Some("gemini")).is_ok());
    assert!(reg.get(Some("openai")).is_ok());
    assert!(reg.get(Some("fixture")).is_ok());

    // Unbounded guard never throttles regardless of request count or token size.
    let guard = brain_decide::BudgetGuard::default();
    for _ in 0..500 {
        let r = guard.reserve(1_000_000).unwrap();
        r.commit_actual(1_000_000);
    }
    assert_eq!(guard.snapshot().total_tokens_used, 500_000_000);
}

fn guard(coord: &Path, limits: BudgetLimits, scope: &str) -> Arc<BudgetGuard> {
    Arc::new(BudgetGuard::persistent(
        limits,
        Some(coord.to_path_buf()),
        scope,
    ))
}

fn caps(max_rpm: u64, max_total_tokens: u64) -> BudgetLimits {
    BudgetLimits {
        max_rpm,
        max_total_tokens,
        ..BudgetLimits::unbounded()
    }
}

#[test]
fn persisted_guards_of_one_scope_share_windows_and_totals() {
    let coord = tempdir().unwrap();
    let limits = caps(1, 100);
    let start = Instant::now();
    guard(coord.path(), limits, "a")
        .reserve_at(start, 60)
        .unwrap()
        .commit_actual_at(10, start);

    let later = guard(coord.path(), limits, "a");
    let seen = later.snapshot_at(start);
    assert_eq!(
        (
            seen.rpm_used,
            seen.tpm_used,
            seen.rpd_used,
            seen.total_tokens_used
        ),
        (1, 10, 1, 10)
    );
    assert!(later
        .reserve_at(start + Duration::from_secs(59), 1)
        .is_err());
    // The minute window slides; the cumulative total does not.
    let refused = later
        .reserve_at(start + Duration::from_secs(61), 91)
        .err()
        .unwrap();
    assert!(
        matches!(refused, DecideError::BudgetExceeded(ref m)
            if m.contains("(10 + 91 > 100)") && m.contains(&coord.path().display().to_string())),
        "{refused}"
    );
    assert!(later
        .reserve_at(start + Duration::from_secs(61), 90)
        .is_ok());

    let other_scope = guard(coord.path(), limits, "b");
    assert_eq!(other_scope.snapshot().total_tokens_used, 0);
}

#[test]
fn concurrent_persisted_guards_cannot_overshoot_a_cap() {
    let coord = tempdir().unwrap();
    let limits = caps(u64::MAX, 100);
    let admitted: usize = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..8)
            .map(|_| scope.spawn(|| guard(coord.path(), limits, "s").reserve(40).is_ok()))
            .collect();
        workers
            .into_iter()
            .map(|w| usize::from(w.join().unwrap()))
            .sum()
    });
    assert_eq!(admitted, 2);
    assert_eq!(
        guard(coord.path(), limits, "s")
            .snapshot()
            .total_tokens_used,
        80
    );
}

#[test]
fn unsent_reservation_is_returned_to_the_shared_ledger() {
    let coord = tempdir().unwrap();
    let cfg: DecideConfig = toml::from_str(
        "[providers.local]\nkind = \"openai_compat\"\n\
         endpoint = \"http://127.0.0.1:1/v1\"\nbudget = { max_rpd = 1 }\n",
    )
    .unwrap();
    let request = DecisionRequest {
        blocks: vec![InputBlock::Prose {
            role: None,
            title: None,
            text: "evidence".into(),
        }],
        questions: BTreeMap::from([(
            "q".into(),
            DecisionQuestion::Boolean {
                instructions: "ok?".into(),
                true_description: None,
                false_description: None,
            },
        )]),
        render_format: None,
    };
    let provider = || -> Arc<dyn DecisionProvider> {
        DecisionRegistry::from_config_in(&cfg, None, Some(coord.path()))
            .unwrap()
            .get(Some("local"))
            .unwrap()
    };
    let held = provider().prepare(&request).unwrap();
    assert!(matches!(
        provider().prepare(&request),
        Err(DecideError::BudgetExceeded(_))
    ));
    drop(held);
    assert!(provider().prepare(&request).is_ok());
}

#[test]
fn unreadable_ledger_refuses_calls_and_unbounded_guards_write_nothing() {
    let coord = tempdir().unwrap();
    guard(coord.path(), BudgetLimits::unbounded(), "s")
        .reserve(5)
        .unwrap();
    assert_eq!(fs::read_dir(coord.path()).unwrap().count(), 0);

    let limited = guard(coord.path(), caps(10, 100), "s");
    limited.reserve(5).unwrap();
    let ledger = fs::read_dir(coord.path())
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|x| x == "json"))
        .unwrap();
    fs::write(&ledger, "{").unwrap();
    let refused = limited.reserve(5).err().unwrap();
    assert!(
        matches!(refused, DecideError::Config(ref m)
            if m.contains(&ledger.display().to_string())),
        "{refused}"
    );
}
