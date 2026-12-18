# M1 evidence note — Real-tokenizer envelope accounting

Milestone: M1 (docs/IMPROVEMENT-MILESTONES.md §4), §3.7 recording.
Date: 2026-12-11.

## Design decision (recorded per M1 step)

Design (b) adopted: `est_tokens` plus measured per-content-type
correction factors (M0 primary worst ratios), not (a) an in-process
real tokenizer. Reasons: (1) the only vendored real tokenizer is the
embedder's bge-m3 XLM-R — M0 shows an LLM-side tokenizer prices the
same text very differently (GPT-2 CJK ratio 7.28 vs XLM-R 2.83), so
(a) would mean real tokens of the wrong tokenizer; (2) loading a
tokenizer file per envelope adds latency and a runtime file
dependency to every `think`; (3) the corrected counter is O(n),
zero-dependency, deterministic. Residual error published below.

## Implementation

- `TokenCounter` seam beside `est_tokens` in
  `crates/brain-core/src/chunk.rs` (chunker unchanged, still
  `est_tokens`/`DEFAULT_MAX_TOKENS=300`). Factors (M0 worst):
  prose 1.034, code 1.596, JSON 1.891, CJK 2.833, URL 1.778.
  Residual vs M0 mean: prose +5.6%, code +8.3%, JSON +5.7%,
  CJK +13.7%, URL +6.6%; on M0 samples counts are in
  [real, 1.35×real] and never under-count.
- Rewired: `Envelope::compute_cost` + `lead_cost`
  (`crates/brain-search/src/envelope.rs`), think budget loop via
  `compute_cost` (`think.rs`), follow/navigation budgets
  (`bridges/chunk.rs` page/outline, `bridges/view.rs` result cost),
  and the 600-token non-source body cap
  (`crates/brain-core/src/standards.rs`).
- `ENVELOPE_OVERHEAD_TOKENS` recalibrated 60 → 90 from M0 item 3
  (repeated ref/brain/follow fields averaged 18.5 est/envelope
  inside the old flat 60; fixed JSON keys price at the JSON factor).
- Flag: `BRAIND_TOKEN_ACCOUNTING=legacy` restores `est_tokens`
  accounting byte-for-byte (rollback); default is corrected.

## Tests added

- `brain-core`: `token_counter_matches_m0_known_tokenizations`
  (7 M0 samples, monotonicity, JSON/CJK p95 bound, legacy equality),
  `body_cap_uses_corrected_tokens_for_cjk`.
- `brain-search`: `cost_recounts_serialised_envelope_within_overhead`
  (prose/CJK/JSON envelopes, adversarial CJK), 
  `view_payload_json_is_priced_as_json`; existing envelope
  serialisation test unchanged and passing.

## Measurements

- Eval fixtures gate, legacy mode: nDCG@10 0.7465, navigated
  1.0000, routed 0.9167 — pass (0.746/1.0/0.916 floors).
- Eval fixtures gate, corrected mode: identical 0.7465 / 1.0000 /
  0.9167 — pass. Worst-case CJK/JSON budget-overflow class bounded:
  corrected counts ≥ real on every M0 sample, so a budget-respecting
  page cannot carry the ~2.5× CJK / ~1.8× JSON overflow that
  `est_tokens` allowed.
- Perf (token-audit perf, HashEmbedder, same harness as M0):
  10k chunks think p50/p95/p99 51.3/60.0/60.8 ms vs M0 baseline
  63.0/70.3/74.5 ms — no regression (≤10% ceiling met; faster here).
  1k: 36.5/43.4/43.4 vs 40.7/53.1/54.0. 50k: 122.6/136.4/142.6 vs
  142.4/171.8/181.4.
- Verification re-run (2026-12-11, second session): added page-level
  contract test `cjk_page_respects_budget_under_corrected_accounting`
  (brain-search think tests: 4 CJK records, budget 1000, charged total
  ≤ budget, corrected cost > legacy + overhead, external recount within
  allowance) — passes. Fresh eval gate (both modes): nDCG@10 0.7520,
  navigated 1.0000, routed 0.9167 — pass. Fresh perf A/B at 10k chunks
  (token-audit perf, HashEmbedder): corrected p95 64.5 ms vs legacy
  68.8 ms (−6.3%, ≤10% ceiling met).
- Gates: `cargo fmt --all --check` pass; `cargo clippy --workspace
  --all-targets` exit 0 with only pre-existing warnings (identical
  class as M0 note: braind/brain-embed double_must_use etc., none in
  M1 files after fixing one `unsigned_abs` lint);
  `cargo test --workspace` — all suites pass except pre-existing
  environmental `braind/tests/hook_stop muse::no_muse_ancestor_is_silent`
  (documented in M0 evidence: fails only when run under a muse
  process; untouched by M1).
- Gemini retrospective re-check (2026-12-11, review gemini-20261211-173626-2c86):
  bound named — zero-under-count/residual claims are calibrated to the
  primary tokenizer BAAI/bge-m3 XLM-R only; the M0 secondary GPT-2 BPE
  spread (e.g. CJK 7.28x) is NOT covered by design (b). Fixes applied:
  legacy overhead restored to flat 60 (mode-aware, byte-for-byte parity
  asserted in tests), ENVELOPE_OVERHEAD_TOKENS recalibrated 90 -> 140
  from the measured 127-token serialised-recount diff on a CJK chunk
  envelope, TokenCounter rewritten additive/monotonic (property test
  added), contract-test slack `+recount/2+32` removed, view follow
  (2048) now trims rows to the corrected budget, and unit suites pass
  in BOTH BRAIND_TOKEN_ACCOUNTING modes.

## Turn-4 re-check amendment (2026-12-18, review gemini-20261211-173626-2c86)

- The three braind 600-cap sites now price with
  `TokenCounter::count_accounted`: `corpus.rs` (`body_fits_cap` +
  counted error), `migrate.rs` (`oversize_body`, tagging only),
  `tools/descriptors.rs` (`within_cap` binary-searches the largest
  counted-fitting cut). Band regression tests (est 600 /
  accounted >600, legacy-mode branches asserting parity) pass in
  both `BRAIND_TOKEN_ACCOUNTING` modes. `bridges/view.rs` row
  popping no longer sets `clipped`.
- Real-tokenizer contract (`crates/brain-evals/tests/real_tokenizer_contract.rs`,
  pinned bge-m3 snapshot 5617a9f…, tokenizer SHA-256 asserted):
  realistic serialised pages recount, with the external XLM-R
  tokenizer, at routing +181/envelope, navigation +217 (single
  envelope incl. wrapper), CJK+JSON +100/envelope above charged
  cost. **The normative bound `real <= budget + recalibrated
  overhead` therefore does NOT hold at
  `ENVELOPE_OVERHEAD_TOKENS = 140`** — this is a measured
  per-envelope structural overflow (XLM-R prices JSON structure
  denser than the heuristic overhead), not a test artifact.
  Closing it needs an owner decision: recalibrate the overhead
  constant from these real measurements (with its retrieval A/B
  cost) or amend the M1 contract in
  `docs/IMPROVEMENT-MILESTONES.md`. The contract test pins the
  measured drift (185/envelope + 40/page) and fails if it grows,
  and legacy pricing fails the same bound on routing and
  CJK+JSON pages; it does not claim the normative bound passes.
  Remaining named gap: pages are constructed envelopes, not
  driven through `think()` with budget truncation, and a
  tight-budget `ViewBridge::follow("result")` test is still
  missing.

## Owner decision amendment (2026-12-17)
ENVELOPE_OVERHEAD_TOKENS recalibrated 140 -> 224 per the decision recorded
in docs/IMPROVEMENT-MILESTONES.md (M1): covers the worst F5-measured
real-minus-charged class (+217/envelope navigation). Drift pin unchanged.
