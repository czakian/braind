# M10 evidence — ratified disposition implemented (forgetting OFF)

Spec: docs/IMPROVEMENT-MILESTONES.md §4 M10, §6 Disposition. Ledger:
plan/braind_impromevents_12072026 item 11. Owner decision RATIFIED
2026-12-11 (§6 Disposition; decision record
braind:01M9MB8JZ07XF4EB1MD350BVEW): Q3 — forgetting OFF for all brain
classes (no time-based fading anywhere); Q6 — consolidation stays
offline/explicit, no scheduler built. This note supersedes the
pre-ratification "partial (owner decision absent)" note; the graded
APIs it described (`retention_score`, `RetentionFloor`,
`ForgettingMode::Graded`) have been removed from the code.

## Implemented (as decided)

- `crates/brain-core/src/lifecycle.rs`: `evaluate_forgetting` is a
  pure selection report that fades nothing — every candidate returns
  `faded: false`, `retention: None`, with reasons
  tombstoned/superseded/cited_or_referenced/seed_tier/
  kind_not_auto_prunable/time_based_forgetting_disabled, sorted by
  id. Age, confidence and utility do not influence the outcome.
  `plan_consolidation` remains an offline, explicit, non-destructive
  helper: a draft for one new record citing every source; nothing is
  persisted by constructing it and no source is mutated.
- `crates/brain-core/src/record.rs`: every `Kind` has
  `decay_half_life = None`; `effective_confidence` returns the
  asserted confidence at any `now` (no time decay).
- No daemon wiring of `evaluate_forgetting`, no consolidation
  scheduler, no in-daemon consolidation exists or is claimed
  (explicitly UNBUILT per Q6).
- `crates/brain-evals/fixtures/lifecycle/cases.jsonl` +
  `suites::lifecycle` gated in `crates/brain-evals/src/main.rs`.

## Gates

- Pre-ratification run (same fixture loop): `cargo run -q -p
  brain-evals -- --fixtures --gate 0.746 --nav-gate 1.0 --route-gate
  0.916` exit 0: nDCG@10 0.7655, navigated 1.000, routed 0.9167,
  lifecycle 1.000 (5/5). Post-ratification lifecycle tests:
  `cargo test -p brain-core lifecycle` — see the stage-4 re-check
  reply for the fresh count on this checkout.
- Full workspace gates recorded in the milestone return; the known
  environmental `hook_stop` muse-ancestor failure is not M10 scope.
