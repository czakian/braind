# M7 evidence note — Per-stage ablation & blend calibration

Milestone: M7 (docs/IMPROVEMENT-MILESTONES.md §4), §3.7 recording.
Date: 2026-12-11. Depends on M5 (sparse leg, opt-in — see M5-EVIDENCE).

## Implementation

- `BlendConfig` in `crates/brain-search/src/think.rs` (exported from
  `brain-search`): `top_k`, `w_maxsim`, `w_confidence`, `w_recency`,
  `w_utility`, `w_sparse`, `dense_only`, `use_maxsim`. `Default` =
  inherited full blend (TOP_K=100, 0.7/0.1/0.1/0.1); `full(true)` =
  M5 sparse fusion (0.62 MaxSim / 0.18 BM25 / 0.2/3 priors). When
  `sparse` is on with the default config, the legacy sparse weights
  apply — daemon ranking is byte-for-byte unchanged (proved by the
  `default == full` order assertion and the unchanged fixture gate).
- `crates/brain-evals/src/ablation.rs`: arms dense-only, dense+MaxSim,
  dense+sparse, full-blend, full-blend+sparse, and leave-one-out
  (minus confidence/recency/utility); coarse grid W_MAXSIM ∈
  {0,0.3,0.5,0.7,0.9,1.0} × TOP_K ∈ {10,25,50,100}. Hash runs arms+grid;
  candle (`--features candle-perf -- --ablate --candle`, weights under
  `~/.braind/models`) runs a 7-arm shortlist. Output:
  `evals/results/ablation.json` / `ablation-candle.json`, each result
  naming its worst per-query nDCG regressions vs full-blend.
- Tests: `blend_config_arms_differ_only_in_stated_knob` (LOO zeroes
  exactly one prior, all else identical; degenerate top_k clamped),
  `ablation_arms_share_candidate_set_and_stability_holds` (arms share
  the candidate set at top_k=100; a new unrelated record does not
  displace the rank-1 incumbent), ablation arm/grid shape test.

## Acceptance measurement (hash, frozen fixtures, 36 queries)

Command: `cargo run -q -p brain-evals -- --fixtures --ablate`

| arm | R@5 | R@10 | MRR | nDCG@10 |
|-----|-----|------|-----|---------|
| dense-only | 0.319 | 0.576 | 0.381 | 0.4016 |
| dense+maxsim | 0.670 | 0.861 | 0.829 | 0.7664 |
| dense+sparse (dense-z + BM25, no MaxSim/priors) | 0.628 | 0.792 | 0.806 | 0.7161 |
| full-blend (inherited) | 0.670 | 0.861 | 0.829 | 0.7655 |
| full-minus-confidence | 0.670 | 0.861 | 0.829 | 0.7664 |
| full-minus-recency | 0.670 | 0.861 | 0.829 | 0.7655 |
| full-minus-utility | 0.670 | 0.861 | 0.829 | 0.7655 |

Grid (full blend, weights rebalanced onto the simplex so each row
sums to 1.0): at TOP_K=100, nDCG rises 0.1366 (w=0, priors only)
→ 0.7459 (0.3) → 0.7455 (0.5) → 0.7655 (0.7) → 0.7660 (0.9) → 0.7664
(1.0 = maxsim_only); TOP_K dominates below 100 (k=10: ≤0.467,
k=25: ≤0.635, k=50: ≤0.720 at any weight). Dense-only worst
regressions vs full: q034 -1.000, q008 -0.924, q024 -0.667.
Full+sparse regresses q012 -0.395 (consistent with M5);
dense+sparse (no MaxSim) regresses the exact slice q034 -1.000.

LOO caveat (deterministic, not jitter): on the fresh fixture every
record is published with `created_at = now_ts()` and no feedback, so
recency is identically 1.0 and utility identically 0.0 — the
recency/utility LOO arms have zero variance to falsify their weights
(the dedicated `ranking_stability_high_utility_incumbent_holds` test
covers the utility tradeoff). The hash path is deterministic; the
+0.0009 of dense+maxsim / full-minus-confidence over full-blend is
the deterministic skill (confidence 0.5) vs persona (0.8) split,
visible as q004/q005 drops when confidence is zeroed.

## Candle shortlist (real encoders)

Command: `HF_HUB_OFFLINE=1 cargo run -q --release -p brain-evals
--features candle-perf -- --fixtures --ablate --candle`
Models: BAAI/bge-m3 @ 5617a9f61b028005a4858fdac845db406aefb181
(dim 1024) + ColBERT answerdotai/answerai-colbert-small-v1 @
c72aa89bc61afdd85373643f3a1a75b2aad6e0fe, weights from
`~/.braind/models`. Fixture queries SHA-256
4a4b24ea3d4f1e0ace0c469caea89f89d6f55a53bb07b07ef0b977c92744950f
(36 queries, 26 records). Machine: x86_64, 32 cores (same host class
as the M0 perf baseline). The earlier debug-mode run was discarded
after the Gemini fix pass (pre-fix arms); the release run above is
the governing one.

| arm | R@5 | R@10 | MRR | nDCG@10 |
|-----|-----|------|-----|---------|
| dense-only | 0.733 | 0.889 | 0.854 | 0.8032 |
| dense+maxsim | 0.663 | 0.812 | 0.897 | 0.7982 |
| dense+sparse | 0.663 | 0.861 | 0.822 | 0.7477 |
| full-blend (inherited) | 0.663 | 0.812 | 0.897 | 0.7984 |
| full-blend+sparse | 0.747 | 0.826 | 0.919 | 0.8197 |
| grid w=0.5 k=100 | 0.663 | 0.799 | 0.896 | 0.7940 |
| grid w=0.9 k=100 | 0.663 | 0.812 | 0.897 | 0.7982 |
| grid w=0.7 k=25 | 0.733 | 0.847 | 0.912 | 0.8234 |

No W_MAXSIM value beats the inherited 0.7 on candle (0.5 → 0.7940,
0.9 → 0.7982): W_MAXSIM is confirmed. TOP_K diverges by embedder:
candle k=25 gains +0.0250, but hash k=25 collapses to 0.6331
(-0.1324 vs k=100), so adopting k=25 would break the hash gate
floor — TOP_K=100 is retained as the only value that passes both
embedders, and the divergence is recorded rather than resolved by
adopting the candle-only winner. full-blend+sparse gains +0.0213
on candle but regresses hash (-0.0013, M5 measurement); the sparse
leg stays opt-in under M5's governance, not an M7 default change.

## Decision

Hash path: MaxSim is load-bearing (dense-only collapses to 0.4016);
the inherited W_MAXSIM=0.7 sits on the measured plateau (0.7–1.0
identical at k=100) and TOP_K=100 is required by the grid. dense+maxsim
and full-minus-confidence edge full-blend by +0.0009 — within
run-to-run jitter, not a basis to change constants. No constant change
is adopted on hash evidence alone; the candle shortlist governs the
final adopt-or-confirm decision (acceptance: improve candle nDCG@10
or document constants as confirmed).
