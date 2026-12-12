# M8 evidence note — Scaling: IVF verification, MaxSim, compression

Milestone: M8 (docs/IMPROVEMENT-MILESTONES.md §4), §3.7 recording.
Date: 2026-12-11. Depends on M0 (perf baseline). Machine: x86_64
Linux, 32 cores (same host class as M0/M7). Deterministic floor:
HashEmbedder(dim=64), seed 42, synthetic 48-word chunks (M0
generator, unchanged). All M8 latency numbers are release-profile
(`--release`) same-run pairs; the M0 baseline in
`perf-baseline.json` was recorded without a recorded build profile
and is cited only as context, never as the A/B denominator.

## Step 1 — IVF verification (finding: ABSENT before M8)

Code inspection: no `create_index` call existed anywhere in the
workspace; `Knowledge::search_chunks` issued `nearest_to` against an
unindexed Lance table (flat/exact scan) at every scale. The design
statement "Lance IVF built at compaction" was not implemented. This
milestone implements it as the first sub-step, with the exact scan as
correctness oracle, per plan step 1.

Implemented (opt-in, §3.5):
- `Knowledge::build_vector_index` (IVF-Flat, cosine, on
  `chunks.dense`, `target_partition_size=256` so partitions
  genuinely prune: ≈39 at 10k, ≈195 at 50k),
  `Knowledge::rebuild_vector_index`, `Knowledge::has_vector_index`,
  `Knowledge::vector_index_stats`; `crates/brain-store/src/knowledge.rs`.
- Wired maintenance command: `braind index (<brain>... | --all)
  [--rebuild]` (daemon stopped, no models loaded;
  `braind::reembed::index_at`), so the daemon operator can actually
  build/refresh indexes. `BRAIND_ANN=on` in the daemon then uses them.
- `AnnMode` (`BRAIND_ANN=on|ann|ivf|1|true`, default Exact) via
  `Knowledge::search_chunks_with_mode`: ANN probes
  `ANN_NPROBES=100` partitions of the existing index and falls back
  to exact when no index exists; exact mode uses Lance
  `bypass_vector_index()` — the same projected flat scan as the
  pre-index path — so the exact rollback costs what it cost before
  any index was built. `search_chunks_bruteforce` remains only as
  the test/harness oracle.
- Index files live inside the existing Lance dataset; no stored
  format change, no manifest bump — old daemons ignore index files,
  and reopening a brain with an index answers identically in exact
  mode (tested, incl. rows appended after the build and a rebuild
  over the grown table).

## Step 2 — ANN-vs-exact agreement (floor ≥0.98 of exact top-100)

Command: `cargo run -q --release -p brain-evals --bin token-audit --
scale --sizes 10000,50000` → `evals/results/scale-m8.json`
(20 synthetic queries/size, brute-force oracle sets; the oracle
agrees with the Lance flat scan at 1.000, validating itself).

nprobes sweep at 50k (in the checked-in JSON): 20 → recall
0.821 mean, 50 → 0.966, **100 → 0.997 mean / 0.970 min**, 200 →
1.000. `ANN_NPROBES=100` is the smallest swept value clearing the
floor on mean recall. (An earlier sweep build measured 0.999/0.99
at the same setting; index training is not seed-stable across
builds, so the checked-in run governs.) Lance's `index_stats`
exposes index segments (1 per build here), not the IVF partition
count, so the partition count itself is not recorded — the
target_partition_size and the sweep are the recorded settings.

Production-constant run:

| chunks | ANN recall@100 mean | min | think p95 exact → ANN | stage-1 p95 exact → ANN |
|--------|--------------------|-----|-----------------------|-------------------------|
| 10k    | 1.000              | 1.000 | 13.5 → 9.9 ms       | 6.0 → 5.0 ms            |
| 50k    | 0.997              | 0.970 | 29.6 → 23.3 ms (−21%) | 16.0 → 10.2 ms        |

Disposition: the 0.98 floor is met on mean recall at both sizes;
one 50k query recalled 0.97 in the production-constant run.
Per-query-min ≥0.98 on every build is therefore NOT claimed. Peak RSS (scale process incl. corpus
build): 1.30 GB at 50k; perf-harness 50k RSS 307 MB (M0: 397 MB).

## Step 3 — MaxSim optimisation

`BlockedMaxSim` in `crates/brain-embed/src/lib.rs`: 4-lane blocked
dot behind the existing `Reranker` trait; `think` uses it by
default, `BRAIND_MAXSIM=naive` selects `NaiveMaxSim` (kept as
oracle + rollback). Oracle parity tests cover randomised matrices
at dims 1/3/5/7/13/16/96, empty docs, single-token docs, and
non-finite entries (NaN dots fold to 0 via `f32::max` in both
kernels; +inf propagates in both — the existing non-finite
candidate drop in `think` is preserved).

Measured (release, 100 candidates, perf harness 50k): naive p95
0.59 ms → blocked p95 0.22 ms (~2.7×); max abs score diff vs naive
9.5e-07 (scale harness). `think` p95 at 50k with blocked kernel and
flat scan: 31.8 ms (`perf-m8.json`). Step 5 (attach-set caching)
not implemented: MaxSim is ≤1 ms of a ~25–32 ms `think` at 50k;
profiling shows no repeated-identical-work dominance — recorded as
the step-5 gate outcome, no cache built.

## Step 4 — ColBERT compression spike (NOT adopted)

`colbert_to_i8_bytes`/`colbert_from_i8_bytes` (per-matrix int8
scalar quantisation, 4-byte scale header; decoder refuses
non-finite/negative scales) in `crates/brain-embed/src/codec.rs`.
Measured on the scale corpus (20 queries × 100 hash-embedder
matrices, drift vs the f32 matrices): f16 6400 B/chunk → i8
3204 B/chunk (−49.9%); MaxSim relative drift max 1.7e-03, p95
7.3e-04, mean 2.8e-04 — inside the stated 2% bound. Drift on frozen
fixtures and on candle ColBERT matrices was NOT measured (the M7
candle arm is the place to add it). NOT adopted as the stored
format: the blob has no format-version marker, so adopting i8
safely needs a codec version stamp + migration/downgrade path
(§3.5), deliberately separated from this spike.

## Tests

- `brain-embed`: `blocked_maxsim_matches_naive_oracle`,
  `i8_spike_halves_bytes_with_bounded_maxsim_drift` (incl.
  invalid-scale refusals).
- `brain-store`: `vector_index_ann_agrees_with_exact_oracle` —
  build/idempotent, exact (bypass) and ANN set equality at a
  non-tie pool boundary, append-after-build visibility, rebuild,
  reopen-identical (the migration-compat shape).
- Scale eval at 50k: synthetic corpus (b) per §3.3; the frozen
  retrieval gate below is unchanged.
- Not done: kill-9-during-IVF-build chaos test (Lance index build
  is a dataset-version commit and completes in ~0.1 s at 50k in
  this harness, so the kill window needs a dedicated subprocess
  harness); daemon-level `think` integration over an indexed
  partition beyond the scale harness's in-process `think` calls.

## Gate set (§3.1)

- `cargo fmt --all --check`: clean.
- Fixtures gate (BlockedMaxSim default): nDCG@10 0.7655 ≥ 0.7460,
  navigated 1.0000 ≥ 1.0000, routed 0.9167 ≥ 0.9160 — floors
  unchanged, none lowered.
- Full workspace tests and clippy: see the session report
  (pre-existing clippy warnings on this checkout, per M0–M7 notes;
  zero warnings in M8-touched code).

## Acceptance disposition

Pre-registered (§4 M8): at 50k, p95 `think` latency AND bytes/chunk
improve by stated margins vs M0 baseline at equal measured
quality; independent re-run required (§3.4.5).

- Latency: same-profile release A/B at 50k — ANN arm 23.3 ms p95
  vs exact 29.6 ms p95 (−21%, stated margin ≥20% met) at mean
  recall@100 0.997. But ANN is `BRAIND_ANN` opt-in default-off, so
  this does not land as the accepted default.
- Bytes/chunk: NOT met. Stored bytes/chunk unchanged (7283
  B/chunk with index at 50k vs 7021 without; index overhead). The
  −50% ColBERT compression is a proven spike, not adopted.
- Independent re-run (§3.4.5): the external Gemini review
  reproduced the 10k scale numbers and falsified the first draft's
  latency claim (see git-visible review record in the session
  report); that re-run is what produced the corrected harness and
  constants above. A second full independent re-run of the final
  numbers was not performed.

Therefore M8 is implemented-but-not-accepted, following the M4/M5
pattern: code + harness + measurements land; the ANN default flip,
per-query-min recall guarantee, and compression adoption are
separate, evidenced follow-ups.
