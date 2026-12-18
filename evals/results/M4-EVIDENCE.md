# M4 evidence note — Breadcrumb in embedding (+ re-embed migration)

Milestone: M4 (docs/IMPROVEMENT-MILESTONES.md §4), §3.7 recording.
Date: 2026-12-11.

## Design

1. **Composition (format v2).** `brain_embed::embed_text(title, breadcrumb,
   chunk_text)` is `"{title} {breadcrumb} {chunk_text}"`; an empty/blank
   breadcrumb composes byte-identically to v1 `"{title} {chunk_text}"`, so
   headingless records embed exactly as before. All write paths compose
   through the one mode-aware definition `embed_text_current`:
   `tools/learn.rs::embed_chunks` (learn/relearn/corpus import/pin),
   `brain-evals::build_partition`, and token-audit synthetics (empty
   breadcrumb). Projections embed row text directly (no chunk/title/
   breadcrumb exists there) and are unchanged.
2. **A/B + rollback flag (corrected after Gemini review
   gemini-20261211-085040-c493).** Per §3.5 the unaccepted v2 format
   is opt-in only: `BRAIND_EMBED_BREADCRUMB=on|breadcrumb|1|true`
   selects Breadcrumb (format 2); the default is Legacy (format 1).
   The default flips only in a separate commit after candle
   acceptance. `embed_text_for_format` composes under an explicit
   stored format; rollback is a legacy-mode re-embed.
3. **Manifest stamp + loud refusal.** `Partition::embed_text_format` /
   `set_embed_text_format` store the format beside the model pin.
   `AppState::open_brain` requires stamp == running format: a fresh
   empty brain is stamped current; an absent stamp on a populated
   brain is legacy v1 (accepted and stamped only under legacy mode);
   any mismatch refuses with `embed-text format N (this build writes
   M) — rebuild it with braind reembed <brain>`, never silently
   searched. Downgrade refusal holds only for M4+ builds in legacy
   mode (a v2 brain under `BRAIND_EMBED_BREADCRUMB=off` refuses at
   open, tested in Phase 3 of the migration test); a genuinely
   pre-M4 binary does not know the stamp and would silently search
   v2 vectors as v1 — that is why v2 stays opt-in until acceptance.
4. **Re-embed.** The existing resumable swap machinery is unchanged;
   `reembed` re-embeds current versions via `embed_chunks` (new
   composition) and stamps the running format after the swap. Running
   it in the default legacy mode restores v1 vectors (rollback;
   no record data changes).

## Acceptance measurement (frozen fixtures, HashEmbedder dim=64)

Commands:

```bash
cargo run -q -p brain-evals -- --fixtures --gate 0.746 --nav-gate 1.0 --route-gate 0.916   # legacy (default)
BRAIND_EMBED_BREADCRUMB=on cargo run -q -p brain-evals -- --fixtures --gate 0.746 --nav-gate 1.0 --route-gate 0.916   # breadcrumb (opt-in)
```

Candle reproduction additionally requires a candle mode in
`crates/brain-evals/src/main.rs` (today it builds HashEmbedder
partitions only) plus bge-m3 + ColBERT weights in the HF cache.

| metric (hash) | legacy v1 | breadcrumb v2 | delta |
|---|---|---|---|
| recall@5 | 0.640 | 0.625 | −0.015 |
| recall@10 | 0.848 | 0.848 | 0.000 |
| MRR | 0.814 | 0.813 | −0.001 |
| nDCG@10 | 0.7465 | 0.7520 | +0.0055 |

Weak spots (nDCG@10): q001 0.110 → 0.340 (recall@10 0.5 → 1.0,
improved); q006 0.253 → 0.240; q031 0.252 → 0.243 (slight regressions).
Named hash regressions elsewhere: q012 −0.285, q028 −0.140, q020
−0.110, q008 −0.017, q011, q027 (full per-query table in
`evals/results/embed-ab-m4.json`). Named gains: q014 +0.281, q009
+0.264. Fixture gates pass in both arms (above; routed 0.9167,
navigated 1.0).

**Candle arm: NOT RUN.** The pre-registered acceptance is candle
nDCG@10 (improve/hold) plus a weak-spot gain without named regression.
The local HF cache holds only the bge-m3 tokenizer (17 MB, no
weights) and no ColBERT model, so the candle A/B cannot be measured
in this environment. The hash arm alone — aggregate nDCG up but with
named regressions (q012/q028/q020) and only q001 of the weak spots
improving — does not satisfy "without a named regression elsewhere"
either. **M4 therefore does not claim acceptance**; the format change
ships opt-in behind the flag with the migration machinery, and the candle
A/B (same two commands once the candle mode at lines 51-53 exists) is the
remaining gate before the milestone can be marked landed.

## Tests

- Unit (brain-embed): `embed_text_includes_breadcrumb_unless_empty` —
  empty/blank breadcrumb == v1, deep `›` breadcrumb verbatim, format
  dispatch, empty-title negative.
- Caller audit + migration + negative (braind/tests/reembed.rs):
  `m4_stored_vectors_match_the_breadcrumb_composition` (stored vector
  == independently composed breadcrumb embedding at cosine distance
  < 1e-4, != legacy for a headed chunk; headingless record == legacy
  exactly; new brain stamped v2) and
  `m4_legacy_brain_refuses_until_reembed_then_answers` (legacy stamp
  refuses at open naming `braind reembed`, re-embed stamps v2, think
  returns the same top record). Interrupted-swap resume remains
  covered by the pre-existing reembed tests.
- Gate set: see the milestone report (fmt/clippy/test/fixtures run on
  this checkout).

## Fresh verification (2026-12-11, second runner)

Re-ran end-to-end (implementation untouched except the migrate fix
below): fmt clean; fixtures breadcrumb nDCG@10 0.7520 / legacy 0.7465,
both arms pass 0.746/1.0/0.916 gates; reembed suite 5/5.

Found and fixed one real M4 regression: a freshly `braind migrate`d
populated partition carried no embed-text stamp (migrate embeds fresh
via `embed_chunks` but bypasses `open_brain`'s empty-brain stamping),
so it read as legacy v1 and refused at first open —
`braind/tests/migrate.rs::v0_brains_import_as_entities_with_aliases_and_canonical_links`
failed. Fix: `crates/braind/src/migrate.rs` stamps
`brain_embed::current_embed_text_format()` at `Partition::create`.
After the fix the full detached (setsid, non-muse ancestor)
`cargo test --workspace` exits 0 (40 suites, 0 failed).

Candle arm remains NOT RUN (weights absent, tokenizer only) and the
hash arm retains named regressions (q012 −0.285, q028 −0.140,
q020 −0.110; q006/q031 slight), so pre-registered acceptance is still
not claimed.

## Gemini re-check fixes (same runner session)

Confirmed high: v2 default-on violated §3.5 — fixed (Legacy default,
Breadcrumb opt-in, `EmbedTextMode::parse` unit-tested). Confirmed
high (tests): migration test now uses genuine v1 vectors with the
stamp erased (`Partition::clear_embed_text_format`), asserts the
re-embedded vector matches breadcrumb (<1e-4) and not legacy
(>1e-3), covers legacy-mode downgrade refusal + rollback re-embed,
and a `reembed --dry-run` count (new `reembed_dry_run`, wired in
main.rs) that creates no staging. Confirmed medium: token-audit
synthetics now compose via `embed_text_current`;
`evals/.gitignore` un-ignores this note + `embed-ab-m4.json`.
Rejected as out-of-scope: bumping KNOWLEDGE_FORMAT to make pre-M4
binaries refuse v2 (no pre-M4 binary exists to test against; risk
mitigated by opt-in default, limitation stated above), and
splitting/committing the shared dirty tree (no-commit instruction
governs this session).

## Correction (2026-12-12, candle follow-through)

The statements above that the candle arm was "NOT RUN" because "the
local HF cache holds only the bge-m3 tokenizer (17 MB, no weights) and
no ColBERT model" and that weights were "absent" are **incorrect**.
The pinned weights ARE cached in the daemon's cache `~/.braind/models`
(not `~/.cache/huggingface`): `BAAI/bge-m3 @
5617a9f61b028005a4858fdac845db406aefb181` (`pytorch_model.bin` 2.2G +
`tokenizer.json`) and `answerdotai/answerai-colbert-small-v1 @
c72aa89bc61afdd85373643f3a1a75b2aad6e0fe` (`model.safetensors` 128M).
What was missing was harness wiring, since fixed by M7's
`--ablate --candle` and this run's `--candle-ab` (see below). The
original text is retained above unedited as history; this correction
supersedes its blocker claim.

## Candle A/B (2026-12-12, this follow-through)

Command: `HF_HUB_OFFLINE=1 cargo run -q --release -p brain-evals
--features candle-perf -- --fixtures --candle-ab` (new `--candle-ab`
mode in `crates/brain-evals/src/main.rs`: builds legacy-format-1 and
breadcrumb-format-2 partitions via `build_partition_enc_fmt` with
explicit `embed_text_for_format`, identical fixtures otherwise).
Models: `BAAI/bge-m3 @ 5617a9f61b028005a4858fdac845db406aefb181`
(dim 1024) + ColBERT `answerdotai/answerai-colbert-small-v1 @
c72aa89bc61afdd85373643f3a1a75b2aad6e0fe`, weights from
`~/.braind/models`. Fixtures: 36 queries, SHA-256
`4a4b24ea3d4f1e0ace0c469caea89f89d6f55a53bb07b07ef0b977c92744950f`,
26 records. Raw: `evals/results/candle-ab-m4m5.json`.

| arm (candle) | R@5 | R@10 | MRR | nDCG@10 |
|---|---|---|---|---|
| legacy-full (fmt1, full blend) | 0.6632 | 0.8125 | 0.8975 | 0.7984 |
| breadcrumb-full (fmt2, full blend) | 0.6910 | 0.8125 | 0.9345 | 0.8211 |

Delta nDCG@10 **+0.0227**. Weak spots: q001 0.8801→0.8869 (+0.0068),
q006 0.8701→0.8801 (+0.0100), q031 0.3904→0.2463 (**−0.1441**).
Named regressions elsewhere (breadcrumb vs legacy): q028 −0.1637,
q026 −0.1144, q005 −0.0167, q004 −0.0155. Named gains: q014 +0.4328,
q023 +0.2542, q012 +0.2262, q032 +0.1825.

**Acceptance (§4 M4, as written): NOT met.** The text requires candle
nDCG improves/holds *and* at least one weak spot improves *without a
named regression elsewhere*. nDCG improves and q001/q006 improve
marginally, but q031 (itself a named weak spot) regresses −0.1441 and
q028/q026 regress −0.1637/−0.1144, so the no-regression clause fails.
(Under the looser "nDCG improves OR weak-spot improves" paraphrase
the first clause alone would pass; the milestone text's conjunctive
form governs, and §3.5 forbids flipping on a partial pass.)
**Decision: no default flip.** `BRAIND_EMBED_BREADCRUMB` remains
opt-in, Legacy remains default. No separate flip commit is made.

Independent re-run: the identical command was re-run once; all five
arms reproduced with aggregate delta 0.000000 and max per-query
nDCG delta 0.000000 vs run 1 (deterministic on this host).

Gate set (2026-12-12, this checkout): `cargo fmt --all --check` OK;
`cargo clippy --workspace --all-targets` exits 0 with only
pre-existing warnings outside touched files (zero in
`crates/brain-evals/src/main.rs`); detached (setsid) `cargo test
--workspace` 933 passed / 0 failed across 40 suites;
`cargo run -q -p brain-evals -- --fixtures --gate 0.746 --nav-gate
1.0 --route-gate 0.916` passes (nDCG@10 0.7563, navigated 1.0,
routed 0.9167). Disk 76% after runs (target/ growth noted, <85%).

## Variant follow-through (2026-12-12, this run)

Diagnosis of the named candle regressions (fixture corpus
`crates/brain-evals/fixtures`, 36 queries): every relevant doc for
q026 (`brains`), q028 (`forget`), q031 (`reground`/`prune`/`dream`/
`synthesize`) is a single-H1 skill whose breadcrumb is a near-duplicate
of its title (`Brains — attachment and registry management` vs
`/brains — attach, detach, status, list, widen`; `Forget — retire a
record` vs `/forget — locate, confirm, tombstone`). Prepending that
redundant heading to every chunk dilutes the chunk's distinctive terms:
for q028 the answering text is `forget` step 5 (dangling `links` edge),
for q026 the first sentence (`registry … working set`). q031 is
different: its regression (-0.1441) is identical under prepend, append
and conditional compositions of the relevant docs, which implicates
breadcrumb *boosting of competitors* (deep-breadcumb docs such as
`agentic`/`plan`) rather than dilution of the relevant docs themselves.

Two principled variants were added as A/B-only compositions in
`brain-embed` (`embed_text_append`, `embed_text_conditional`; pseudo-
formats 3/4 in `brain-evals`, never stamped on a real brain) and run
through the full `--candle-ab` comparison (same command/models as
above; legacy/breadcrumb arms reproduced the prior aggregates exactly).
Full results remain in `evals/results/candle-ab-m4m5.json`.

| arm | nDCG@10 | q001 | q006 | q026 | q028 | q031 |
|---|---|---|---|---|---|---|
| legacy-full (base) | 0.7984 | — | — | — | — | — |
| breadcrumb-full (v2) | 0.8211 | +0.0068 | +0.0100 | -0.1144 | -0.1637 | -0.1441 |
| breadcrumb-append-full | 0.8094 | 0.0000 | -0.1099 | 0.0000 | -0.3040 | -0.1441 |
| breadcrumb-conditional-full | 0.8179 | +0.0068 | -0.1099 | -0.0045 | -0.0642 | -0.1441 |

(deltas vs legacy-full; prior runs were deterministic at 0.000000
jitter, so any negative named delta is a regression.)

Append fixes q026 but worsens q028; conditional nearly fixes q026
(-0.0045) and softens q028 (-0.0642) but regresses q006 and leaves
q031 untouched. **Neither variant satisfies the full conjunctive
criterion** (aggregate nDCG improves AND no named regression on
q001/q006/q026/q028/q031), so **no default flip**: `BRAIND_EMBED_BREADCRUMB`
remains opt-in, Legacy remains default, and no separate flip change
is made. The variant compositions stay as tested A/B code only.

## Breadcrumb-scoping follow-through (2026-12-17, this run)

Variant (ONE principled rule, A/B-only pseudo-format 5, never stamped
on a real brain): `brain_embed::embed_text_scoped` /
`scope_breadcrumb` embeds only breadcrumb segments that are
*distinctive* — not shared by sibling records. The harness
(`shared_breadcrumb_segments` in `brain-evals`) computes segments
appearing in the breadcrumbs of >= 2 distinct records (by record
index, two-pass over pre-chunked records) and drops exactly those;
surviving segments keep order, and an all-dropped breadcrumb composes
byte-identically to legacy v1. Justification from the diagnosis
above: q031's identical -0.1441 under prepend/append/conditional
implicates competitor boosting from deep breadcrumbs; sibling-shared
segments (the 9 personas' `Mandate`/`Constraints`/`Focus &
priorities`/`Quality bar`/`Links` — the only 5 shared segments in
the frozen corpus, logged by the harness) are repeated on every
chunk of every sibling and carry no record-distinctive signal, so
they are the segments a scoping rule should remove first. Corpus
dependence caveat: promotion of this rule to a real format would
need the shared set at write time (a corpus-wide state the current
write path does not have); it remains an A/B experiment.

Full candle comparison (13 prior arms + 3 scoped arms; same command
as above plus `--candle-exact` for the M5 fixture, same models,
36 queries SHA-256 `4a4b24ea…44950f` unchanged; raw
`evals/results/candle-ab-m4m5.json`; legacy/breadcrumb arms
reproduced the prior aggregates exactly):

| arm | nDCG@10 | q001 | q006 | q026 | q028 | q031 |
|---|---|---|---|---|---|---|
| legacy-full (base) | 0.7984 | — | — | — | — | — |
| breadcrumb-full (v2) | 0.8211 | +0.0068 | +0.0100 | -0.1144 | -0.1637 | -0.1441 |
| breadcrumb-scoped-full | 0.8216 | +0.0068 | +0.0100 | -0.1144 | -0.1637 | -0.1441 |
| breadcrumb-scoped-full+sparse-tiebreak | 0.8277 | +0.0155 | +0.0045 | -0.1144 | -0.0642 | -0.1441 |

(deltas vs legacy-full; deterministic jitter 0.000000.)

Scoped improves aggregate nDCG (+0.0232, marginally above v2's
+0.0227) but leaves every named regression byte-identical to
breadcrumb-full: the dropped persona segments were not the
competitors driving q026/q028/q031, and the relevant docs' unique
H1 segments (kept by this rule) remain the dilution/boost source.
**Judgement against the ORIGINAL conjunctive criterion (candle
nDCG improves AND q001/q006/q031/q026/q028 no named regression
beyond jitter): NOT met** — q026 -0.1144, q028 -0.1637, q031
-0.1441 all persist. **No default flip**: `BRAIND_EMBED_BREADCRUMB`
remains opt-in, Legacy remains default, no separate flip change is
made. The scoped composition stays as tested A/B code only.

Gemini gate (shared with the M5 stage this run): review
`gemini-20261217-194710-b909`. The M4 stage's verdict was
`ready_with_nits` at turn 2 (needs_changes round fixed: misleading
test renamed to `embed_text_scoped_drops_only_shared_segments`
with all-dropped/whitespace/order assertions, shared-set
computation extracted to a tested helper keyed on record index,
dropped segments logged). Turn 3 audited the expanded M5 fixture
and returned `needs_changes` on M5-EVIDENCE only (no M4 critical/
high); `--candle-exact` is not inert — turn 3's `main.rs` guard
makes standalone `--candle-exact` exit 2. See M5-EVIDENCE for the
turn-3 disposition.
