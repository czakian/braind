# M5 evidence note — Sparse/lexical leg + hybrid fusion

Milestone: M5 (docs/IMPROVEMENT-MILESTONES.md §4), §3.7 recording.
Date: 2026-12-11.

## Spike decision (step 1)

BGE-M3 sparse extraction rejected for this milestone: `candle_embed.rs`
loads bge-m3 for dense CLS only plus a separate ColBERT model; no sparse
head is loaded/validated and no model weights are in the local HF cache
(M4 finding). Chosen: in-crate BM25 (`brain-search/src/sparse.rs`,
`LEXICAL_FORMAT=1`, k1=1.2 b=0.75) scored at query time over stored chunk
text (+ breadcrumb; chunk rows do not store title). Rejected option's
fixture numbers: not measurable without weights (recorded, not faked).
Persisted sparse index bytes/chunk: 0 (derived in memory per query; the
index is additive and ignorable by old code — no schema/migration change,
old brains open and search identically with the flag off).

## Implementation

- `crates/brain-search/src/sparse.rs`: one tokenizer for index/query
  paths, BM25, `SparseMode` (`BRAIND_SPARSE=on|sparse|bm25|1|true`,
  default off per §3.5).
- `Knowledge::scan_chunks` (brain-store): predicate-filtered chunk scan
  for the lexical leg; lexical-only hits carry distance 2.0.
- `ChunkBridge::find_lexical` + `Bridge::find_lexical` default (rows/views
  have no lexical channel); fusion in `think::semantic_candidates` widens
  the dense TOP_K pool before MaxSim, then blends
  `0.62*z(MaxSim) + 0.18*z(BM25) + 0.2/3*(conf+recency+utility)` when on;
  flag-off path is byte-identical to the prior blend. Non-finite/missing
  sparse scores are neutral (z=0), mirroring the no-matrix rule.
- Per-channel candidate accounting in `ThinkResponse.channels`
  (dense/sparse counts; empty on `where`-only pages, which never touch
  the sparse leg).
- Exact-term slice: q034–q036 added to `evals/queries.jsonl` and the
  frozen fixture copy; `brain-evals --sparse` runs the sparse arm.

## Acceptance measurement (hash embedder, frozen fixtures)

Command: `cargo run -q -p brain-evals -- --fixtures [--sparse]`

| arm | R@5 | R@10 | MRR | nDCG@10 | exact slice (q034-36) R@10 |
|-----|-----|------|-----|---------|------------------------------|
| dense-only | 0.670 | 0.861 | 0.829 | 0.7655 | 1.000 |
| +sparse (tuned) | 0.642 | 0.847 | 0.822 | 0.7642 | 1.000 |

Pre-registered acceptance (exact-term R@10 +10pts floor suggested, full-set
nDCG non-regressing on both embedders): **NOT met on the hash path** — the
exact slice is already at the 1.000 ceiling under dense-only (HashEmbedder
hashes exact tokens, so identifier queries already retrieve), leaving no
headroom for the +margin; sparse holds the ceiling and full-set nDCG is
-0.0013 (within jitter, R@10 -0.014 with named regressions q012/q016/q033
at the earlier 0.25 weight, reduced at 0.18). Candle arm not run: no
bge-m3/ColBERT weights locally (same blocker as M4). The leg therefore
stays opt-in (`BRAIND_SPARSE` default off); it does not land as accepted.
Independent re-run (§3.4.5) is the Gemini review gate for this milestone.

## Tests

- Unit: BM25 exact-term/ties/empty/non-finite, tokenizer parity,
  stopword/punctuation emptiness, SparseMode parsing.
- Integration (think): sparse ranks the identifier record first and
  reports channels; flag-off has no sparse channel; stopword-only query
  returns the dense-only set, not an error.
- Migration: none required — no persisted format change; pre-M5 brains
  are searched identically with the flag off (additive, ignorable).

## Verification (2026-12-11)

- `cargo fmt --all --check`: OK.
- `cargo clippy --workspace --all-targets`: exits 0 with pre-existing
  warnings (brain-embed must_use/type_complexity, braind unused `remote`,
  daemon cloned_ref_to_slice_refs); zero warnings in M5 files after fixing
  the eval wrapper — §3.1 clippy-clean not met on this checkout
  (pre-existing, outside M5 scope).
- `cargo test --workspace --no-fail-fast`: all suites pass except
  `braind hook_stop muse::no_muse_ancestor_is_silent`, which fails only
  under a muse ancestor (detached via setsid: 54/54 pass).
- Fixtures gate (dense): nDCG 0.7655 ≥ 0.746, navigated 1.0, routed 0.9167.
- Gemini review gate: runner started `gemini-20261211-103712-218e`,
  failed — agy quota reached (resets ~44h). Gate did not run; recorded
  here, not claimed.

## Correction (2026-12-12, candle follow-through)

The statements above that "no model weights are in the local HF
cache", that the rejected BGE-M3 sparse option was "not measurable
without weights", and that the "candle arm not run: no bge-m3/ColBERT
weights locally (same blocker as M4)" are **incorrect** for the same
reason as the M4 correction of the same date: the pinned weights ARE
cached under `~/.braind/models` (`BAAI/bge-m3 @ 5617a9f…`,
`answerdotai/answerai-colbert-small-v1 @ c72aa89…`); M4/M5 checked
`~/.cache/huggingface` instead. The BM25 choice itself stands (no
sparse head is loaded by `candle_embed.rs` regardless of weights),
but its stated weight-absence rationale does not. Original text
retained above as history; candle numbers follow below.

## Candle A/B (2026-12-12, this follow-through)

Same command/models/fixtures as the M4 candle note of the same date
(`--fixtures --candle-ab`, 36 queries incl. exact slice q034–q036,
SHA-256 `4a4b24ea…44950f`). Raw: `evals/results/candle-ab-m4m5.json`.

| arm (candle) | R@5 | R@10 | MRR | nDCG@10 | exact q034-36 R@10 |
|---|---|---|---|---|---|
| legacy-dense-only | 0.7326 | 0.8889 | 0.8544 | 0.8032 | 1.0000 |
| legacy-full (dense+MaxSim+priors) | 0.6632 | 0.8125 | 0.8975 | 0.7984 | 0.8333 |
| legacy-full+sparse | 0.7465 | 0.8125 | 0.9190 | 0.8167 | 0.8333 |
| breadcrumb-full | 0.6910 | 0.8125 | 0.9345 | 0.8211 | 0.8333 |
| breadcrumb-full+sparse (combined) | 0.7604 | 0.8125 | 0.9097 | 0.8148 | 0.8333 |

Exact-slice judgement: sparse margin over legacy-full is **0.0000**
(0.8333→0.8333; combined also 0.8333), and dense-only already scores
1.0000 on the exact slice — the +10-point suggested floor (§4 M5
step-1 spike margin) is not met and has no headroom against the
dense-only arm. Full-set nDCG does not regress with sparse
(0.7984→0.8167, +0.0183; combined 0.8148), but the pre-registered
acceptance requires *both* the exact-term margin *and* full-set
non-regression, so the margin failure alone defeats it. Named sparse
regressions vs legacy-full: q006 −0.3904, q001 −0.3363 (the paraphrase
weak spots), q016 −0.1267, q026 −0.1144; gains q014 +0.4328,
q023 +0.2806, q032 +0.2281. Combined arm regressions: q006 −0.2760,
q001 −0.2368, q031 −0.1441, q016 −0.1267.

**Acceptance: NOT met on candle. Decision: no default flip.**
`BRAIND_SPARSE` remains opt-in/default-off. The §3.4.5 independent
re-run is satisfied by this follow-through's second identical run
(all arms delta 0.000000, see M4 note).

## Sparse tie-breaker follow-through (2026-12-12, this run)

Same `--candle-ab` run as the M4 variant note of the same date added
`*+sparse-tiebreak` arms: BM25 at weight 0.03 with the remaining full
weights rescaled to keep the simplex at 1.0 (`brain-evals` harness
only; no production blend change). Results (`candle-ab-m4m5.json`):

| arm | nDCG@10 | exact q034-36 R@10 | q001 | q006 |
|---|---|---|---|---|
| legacy-full | 0.7984 | 0.8333 | — | — |
| legacy-full+sparse (0.18) | 0.8118 | 0.8333 | -0.3363 | -0.3904 |
| legacy-full+sparse-tiebreak (0.03) | 0.8067 | 0.8333 | 0.0000 | -0.1099 |
| breadcrumb-full+sparse-tiebreak | 0.8278 | 0.8333 | +0.0271 | +0.0045 |

The tie-breaker removes most sparse damage (q001/q006 recover vs the
0.18 weight) and breadcrumb+tiebreak has the best aggregate nDCG, but
the exact-slice margin is still **0.0000** on every sparse arm: dense-
only already scores R@10 1.0000 on q034-36 and legacy-full 0.8333, so
the pre-registered +10pt exact-term floor has no headroom and is
structurally unreachable on this fixture set — sparse can hold the
exact slice, never lift it by 10 points. q031 (-0.1441) and q026
(-0.1144) also persist under breadcrumb+tiebreak.

**Conclusion: acceptance NOT met; no default flip.** `BRAIND_SPARSE`
remains opt-in/default-off. The +10pt floor should be re-registered
against a fixture whose exact slice is not already at the dense
ceiling before any future sparse acceptance attempt; it is not
loosened retroactively here.
