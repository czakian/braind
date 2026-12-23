use std::fs;
use std::time::Duration;

use brain_decide::{
    acquire_replay_slot, BudgetLimits, DecideConfig, DecisionRegistry, GeminiDecisionsConfig,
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
