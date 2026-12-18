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

## Non-ceiling exact fixture + prospective threshold re-registration (2026-12-17T20:11:10Z, this run)

This amendment is written BEFORE any sparse arm is run on the new
fixture (the only runs so far on it are the dense-only/full probe
below, `sparse=false`; sparse exact arms run only under the explicit
`--candle-exact` flag added this run, which has not been invoked yet).

**New frozen fixture** (separate from the 36-query set, whose SHA is
unchanged at `4a4b24ea…44950f`):
`crates/brain-evals/fixtures/evals/exact-queries.jsonl`, 16 queries
q037–q052. As expanded after the turn-2 probe its SHA-256 was
`563342379a388cc0a49e4f1485bce638ddeb7eb77cc02018b6d4bd2154cc504c`;
the turn-3 re-check correction of q052 (below) supersedes it — the
current SHA is recorded with the re-run judgement.
Grading follows `evals/README.md` (grade 2 = directly answers,
grade 1 = partially relevant); multi-mention identifiers (q047
`see_also` in 10 docs, q050 `suggest_brains` in 9) grade every
substantive body mention, which is what makes the fixture harder.
q040 (`brain:ulid`), q043 (`subagent_type braind-agent`) and q052
(`dev/junior_dev`) are kept deliberately as punctuation-split
cases: `brain_search::sparse::tokenize` splits on `:`/`-`/`/`, so
BM25 sees `brain`+`ulid` / `braind`+`agent` / `dev`+`junior_dev`.
Gate attribution, corrected at the turn-3 re-check: turn 2 of
`gemini-20261217-194710-b909` (19:54Z) audited only the 10-query
file q037–q046, SHA-256
`18e25dc97e03babd92e3eb23823ed569af3d6d553552534853598e77e752cc90`;
q047–q052 were added after that audit and were first audited at
turn 3, which found the q052 defect below. No earlier gate is
claimed for the expanded fixture.

**Dense headroom (measured, dense arms only, candle, same
models/fixtures as the M4 note):** `--fixtures
--candle-exact-probe` on the legacy partition:
dense-only R@5 0.7122, **R@10 0.8941**, MRR 0.8750, nDCG@10 0.7957;
full (dense+MaxSim+priors, no sparse) R@10 0.9938. So dense-only has
**0.1059 headroom** to the 1.0 ceiling (vs 0.0000 on q034–q036) —
the fixture is non-ceiling for the dense leg. The full blend is near
ceiling (ColBERT MaxSim is itself token-exact), which is recorded,
not hidden: sparse-vs-full margin is reported separately below the
threshold judgement.

**Re-registered threshold (prospective, labelled as such; the
original +10pt floor and non-regression clause are NOT loosened):**
on this frozen fixture, judged on the run that follows this
amendment, sparse acceptance requires ALL of:
(a) exact-fixture R@10 of a sparse arm (`full+sparse` or
    `full+sparse-tiebreak`, legacy partition) >= dense-only R@10
    + 0.10 (the original +10-point floor, against the dense-only
    baseline this fixture was built to expose);
(b) that arm's exact R@10 >= legacy-full R@10 (the sparse leg itself
    must not go backwards against its own base blend); and
(c) full-set (36-query) nDCG@10 of that arm >= legacy-full
    (non-regression; deterministic jitter on this host is 0.000000,
    so any negative delta fails).

**Turn-3 re-check correction (2026-12-18): clauses (a)–(c) as
judged below were confounded and are withdrawn.** Clause (a)
compared `full+sparse` (dense + ColBERT MaxSim + priors + BM25)
against `dense-only` (dense alone): the +0.1059 margin credits
MaxSim's +0.0997 (full alone is 0.9938 over dense-only 0.8941) to
sparse. The attribution-clean judgments are the two arms that
hold everything else constant, both now in `exact_defs`
(`crates/brain-evals/src/main.rs`): `full+sparse` vs `full`
(MaxSim held constant isolates the sparse leg over its own base
blend) and the newly added `dense+sparse`
(`BlendConfig::dense_sparse()`, dense+sparse with MaxSim/priors
at zero) vs `dense-only` (the §4 M5 three-arm specification,
which the earlier `exact_defs` omitted). What the already-run
numbers actually prove is therefore only the first of these:
sparse adds +0.00625 R@10 over `full` on the legacy partition
(0.99375 → 1.0000, a single document on q047) and +0.0000 on
`breadcrumb-scoped` (full already 1.0000) — 16× below the +10pt
floor. That is the sparse-attributable margin; no `MET` claim
survives it.
No default flip unless all three pass. The pre-existing table
mismatch noted by the reviewer (0.8167/0.8148 in the 2026-12-12 table
vs 0.8118/0.8089 in the later tie-breaker table) is an unexplained
between-run difference in the sparse arms (the dense/breadcrumb arms
reproduced exactly); both tables stand as run history and this run's
JSON supersedes them for the arms it reports.

**Gemini gate (this code stage):** review
`gemini-20261217-194710-b909`. Turn 2 (`ready_with_nits` after
fixes) audited the 10-query fixture q037–q046 only (high then:
exact-fixture grading corrected — q042 swapped to
relearn=2/reground=1, q041 +synthesize=1, q044 +orchestrator=1,
q040 +orchestrator=1/relearn=1, q045 replaced by
`brain_status`->brains, each grep-verified; mediums: dedicated
ExactArm + exact deltas, `--candle-exact` guard so M4-only runs
cannot leak sparse results, fixtures/empty guards). Turn 3 then
audited the expanded 16-query fixture and returned
`needs_changes` with the three highs corrected in this file:
confounded `MET`, gate attribution (above), and q052 grading.
`--candle-exact` is no longer inert: turn 3 fixed the flag guard
in `main.rs` (standalone `--candle-exact` without `--candle-ab`
exits 2), so the earlier "inert" note in this file and in
M4-EVIDENCE.md is superseded.

## Sparse judgement on the non-ceiling fixture (2026-12-17, this run — after the re-registration above)

Full candle run: `HF_HUB_OFFLINE=1 cargo run --release -p
brain-evals --features candle-perf -- --fixtures --candle-ab
--candle-exact` (same models as M4 note; raw
`evals/results/candle-ab-m4m5.json`, exact SHA
`56334237…504c` in-file). Exact fixture (legacy partition):

| exact arm | R@5 | R@10 | MRR | nDCG@10 |
|---|---|---|---|---|
| dense-only | 0.7122 | 0.8941 | 0.8750 | 0.7957 |
| full | 0.9410 | 0.9938 | 1.0000 | 0.9259 |
| full+sparse | 0.9410 | 1.0000 | 1.0000 | 0.9361 |
| full+sparse-tiebreak | 0.9410 | 1.0000 | 1.0000 | 0.9363 |

36-query full-set for clause (c): legacy-full nDCG@10 0.7984;
legacy-full+sparse 0.8118 (+0.0134); tiebreak 0.8067 (+0.0083).

**Judgement, corrected at the turn-3 re-check (2026-12-18):
NOT met; the `MET` / "NOT loosened" claim above is withdrawn.**
The attribution-clean sparse margin — `full+sparse` vs `full`
with MaxSim held constant — is +0.00625 R@10 on the legacy
partition (one document, q047) and +0.0000 on
`breadcrumb-scoped`, i.e. the sparse leg does not clear, or come
near, the +10pt floor against the baseline that isolates it;
clause (a)'s 0.1059 was MaxSim's margin, not sparse's. The
remaining §4 M5 acceptance clauses are also unmet on this
evidence: the hash-embedder full set regressed −0.0013 nDCG
(above, hash table) against the non-regression clause, and no
§3.4.5 independent re-run of the (corrected) 16-query run exists
yet — the Gemini gate is the review of this correction, not a
re-run of the corrected fixture. What the numbers prove, stated
plainly: on this fixture ColBERT MaxSim, not BM25 sparse, is what
lifts exact-term recall over dense-only; sparse's isolated
contribution is a single-document rescue on q047. **No default
flip**: `BRAIND_SPARSE` remains opt-in/default-off. On the
36-query set sparse still regresses q001/q006 at the 0.18 weight;
the tiebreak arm recovers q001 to +0.0000 vs legacy-full on the
legacy partition and +0.0155 on the breadcrumb-scoped partition
(the earlier "+0.0000 on the scoped partition" label was wrong:
+0.0000 is the legacy arm).

**q052 correction (turn-3 high, grep-verified like q040–q045):**
q052 (`dev/junior_dev`) graded `junior_dev=2` on a frontmatter-only
hit (`personas/dev/junior_dev.md:3`, discarded by
`corpus::parse_frontmatter`) and omitted `dev`, which contains
`dev/junior_dev` literally in its body (`skills/dev.md:23`).
Corrected grading grades every substantive body mention and no
frontmatter-only doc — `dev=1` added, `junior_dev` removed
(architect/orchestrator/agentic already grade 1 and are literal
body hits) — matching the body-only rule q047 applied to
frontmatter-only hits. All q040–q052 grades were re-verified by
grep against the frozen corpus bodies: q047–q051 match every
literal body hit; q052 is the only correction. Corrected fixture
SHA-256: `a0d8636a4e7e6fc662327dd49e01123b988391dec8ca6394849d511fe52613da`.
A re-run on the corrected fixture with the new `dense+sparse`
arm was attempted 2026-12-18 (debug candle build, 30 min, no
completion; terminated) — its numbers are therefore **pending**,
not recorded, and no acceptance claim rests on them. The NOT-met
judgement above rests on the already-run attribution-clean
margin (`full+sparse` vs `full`, MaxSim held constant), which
the corrected q052 (one query of 16, all grade-1 after the fix)
cannot raise to the +10pt floor.
