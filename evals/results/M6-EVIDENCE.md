# M6 evidence note — Generated per-chunk contextual prepend (conditional): BLOCKED, no code written

Milestone: M6 (docs/IMPROVEMENT-MILESTONES.md §4, lines 623-649), §3.7 recording.
Date: 2026-12-11. Outcome: **BLOCKED — gate to even start not met on current (hash-only) evidence, and the governing candle measurements do not yet exist. No code written.** This is not a terminal skip/delete: deletion is only justified once completed M4+M5 candle measurements leave no named gap (Gemini review gemini-20261211-103931-d688, high finding, confirmed).

## Gate check (§4 M6, lines 630-632)

> "M4/M5 evidence notes show a named residual failure class (e.g.
> pronoun/antecedent or document-topic failures on the seed corpus) with a
> count. No named class, no M6 — delete this milestone." (§1.2: "If not, M6
> is deleted from the plan, not deferred forever.")

Checked against `evals/results/M4-EVIDENCE.md` and `evals/results/M5-EVIDENCE.md`:

1. **No named residual failure class in the existing notes.** Neither
   note names a pronoun/antecedent, document-topic, or any other failure
   class that generated per-chunk context would plausibly close, and
   neither gives a count for such a class. Direct reading of both notes
   confirms this; a grep for
   `pronoun|antecedent|document-topic|residual|failure class` over
   `evals/results/M4-EVIDENCE.md`, `evals/results/M5-EVIDENCE.md`,
   `evals/queries.jsonl`, and `crates/brain-evals/fixtures/` returned
   zero matches (the terms occur in `docs/IMPROVEMENT-MILESTONES.md`
   itself, and in this note).
2. **What M4/M5 do name is not that class.** M4 (hash arm): paraphrase weak
   spots q006/q031 slightly regress, q001 improves, plus unclassified
   per-query regressions q012 −0.285, q028 −0.140, q020 −0.110. M5 (hash
   arm): exact-term slice q034–q036 already at the dense-only ceiling
   (R@10 1.000), full-set nDCG −0.0013, regressions q012/q016/q033 at an
   earlier fusion weight. Per-query deltas without a failure-class
   diagnosis do not satisfy "named class with a count", and on the hash
   embedder they cannot diagnose one: §3.1 states hash-path parity does
   not prove a real-encoder effect (weak spots q001/q006/q031 exist as
   paraphrase cases hash geometry cannot bridge).
3. **The governing measurement does not exist.** M6 acceptance is "beats
   the M5 arm on the named failure class". Both M4 and M5 pre-registered
   acceptances are candle-based (bge-m3 + ColBERT), both candle arms are
   NOT RUN, and neither milestone landed as accepted. Correction to the
   M4/M5 notes' blocker (Gemini high finding, verified on this host):
   the pinned weights ARE cached under `~/.braind/models` (the daemon's
   cache, `crates/braind/src/main.rs:98`) — `BAAI/bge-m3 @ 5617a9f…`
   (`pytorch_model.bin` 2.2G + `tokenizer.json` 17M) and
   `answerdotai/answerai-colbert-small-v1 @ c72aa89…`
   (`model.safetensors` 128M + `tokenizer.json` 695K), verified with
   `ls -lhL` on both snapshot dirs. What is missing is harness wiring:
   `crates/brain-evals/src/main.rs` hardcodes `HashEmbedder::new(64)`
   with no `--candle` mode (as M4-EVIDENCE.md:51-53 already notes);
   M4/M5 checked `~/.cache/huggingface` instead of `~/.braind/models`.
   M4's
   format stays `BRAIND_EMBED_BREADCRUMB` opt-in/Legacy-default, M5's leg
   stays `BRAIND_SPARSE` opt-in/default-off. There is therefore no
   accepted M5 baseline arm and no candle-measured gap for generated
   context to close.
4. **Pre-code decisions are also unmade.** M6 requires, before code, a
   pinned local generation model/revision, cache key, write-cost ceiling,
   and degrade-to-M4 rule; §6 open question 6 (generation model) is an
   owner decision and is not recorded as made. Guessing it would violate
   the milestone's own "decides before code" ordering.

## Decision

M6 is BLOCKED with no code written — not implemented now, and not yet
deletable. §1.2/§4 condition deletion on M4+M5 *measurements* leaving no
gap; absence of unrun candle measurements is not evidence of absence of
a gap. Unblocking, in order: (a) wire `--candle` in brain-evals and run
the M4 and M5 candle A/B (including combined M4+M5 if M4 is accepted)
plus M5's §3.4.5 independent re-run, deciding their acceptances;
(b) re-evaluate the §4 M6 gate against those candle results — delete M6
then if no named residual failure class with a count emerges, implement
it if one does; (c) the §6.6 generation-model/cost owner decision if a
class emerges. Plan item 7 stays open/blocked on items 5+6.

## Verification (this checkout, no M6 code)

- `cargo fmt --all --check`: OK.
- `cargo run -q -p brain-evals -- --fixtures --gate 0.746 --nav-gate 1.0
  --route-gate 0.916`: gate passed — nDCG@10 0.7655 ≥ 0.746, navigated
  1.000 ≥ 1.0, routed 0.9167 ≥ 0.916 (dense/hash arm, flag-off defaults;
  unchanged by this note).
- `cargo clippy --workspace --all-targets`: exits 0 with pre-existing
  warnings only (brain-embed/brain-search must_use/type_complexity,
  braind `main.rs` unused remote, `daemon.rs:6565`
  cloned_ref_to_slice_refs); §3.1 clippy-clean not met on this checkout
  (pre-existing, outside M6 scope, documented identically in M0–M5).
- `cargo test --workspace`: fails solely `braind hook_stop
  muse::no_muse_ancestor_is_silent`, which fails only under a muse
  ancestor process (documented in M0–M5 evidence; passes detached via
  setsid); no M6 code exists to add tests for.
- Gemini review gate: `gemini-20261211-103931-d688` verdict
  needs_changes — 2 high (premature SKIPPED/delete disposition; false
  missing-weights blocker), 1 medium (this note gitignored), 1 low
  (verification/grep wording). All four verified and fixed in this
  note + `evals/.gitignore` (`!results/M6-EVIDENCE.md`); re-check
  requested via review reply. The same inaccurate HF-cache note in
  M4/M5 evidence was NOT edited here (prior milestones' files, outside
  M6 scope) — follow-up correction owed there.
- No source, test, fixture, or gate files were modified for M6; the
  only additions are this evidence note and its `.gitignore` exception.

## Candle re-evaluation (2026-12-12, this follow-through): DELETABLE

The BLOCKED disposition above is superseded by the candle evidence
now existing (same `--candle-ab` run as the M4/M5 notes of this date;
five arms, 36 queries, models `BAAI/bge-m3 @ 5617a9f…` + ColBERT
`answerdotai/answerai-colbert-small-v1 @ c72aa89…`, reproduced
bit-identically on re-run). Re-evaluating the §4 M6 gate ("a named
residual failure class with a count that generated context would
plausibly close; no named class, no M6 — delete"):

Residuals observed on the best candle arm (breadcrumb-full,
nDCG@10 0.8211), none of which is a pronoun/antecedent or
document-topic class:

1. **Second-relevant-doc dilution (count 13/36 at recall@10<1.0 on
   breadcrumb-full; 3/36 in every arm).** q002/q011/q012/q014/q015/
   q017/q022/q026/q027/q029/q033 sit at recall@10 0.5 (one of two
   graded docs in top-10) and q031 at 0.25; only q017, q022, q033 are
   below 1.0 in *all five* arms. These are multi-relevant ranking
   discriminations between self-contained skill/persona documents
   (e.g. reviewer vs debugger personas) — each chunk already embeds
   its title, most corpus records are single-chunk with empty
   breadcrumb, and no chunk is uninterpretable without its parent
   document. A generated per-chunk prepend has no missing context
   to supply here.
2. **Sparse-leg paraphrase regression (count 2 named).** Adding
   sparse regresses q001 (−0.3363) and q006 (−0.3904) — a fusion
   cost already recorded under M5, addressed by leaving sparse
   opt-in, not by generated context.
3. **Abstract grade-1-only query (count 1).** q031 ("keep knowledge
   fresh and trustworthy", four grade-1 docs) scores nDCG 0.2463 on
   breadcrumb-full vs 0.5479 dense-only: the MaxSim/blend ranking,
   not missing chunk context, is the failure, and it is a single
   query, not a class.

No query in the frozen set exhibits pronoun/antecedent or
document-topic failure, and the corpus structure (26 self-contained
records, title already in the embed text) leaves generated prepends
nothing to disambiguate. **Verdict: M6 is DELETABLE per §1.2/§4 —
no named generated-context-plausible residual class with a count
emerges after the candle A/B.** The §6.6 generation-model owner
decision is therefore not needed. No M6 code was written; deletion
means removing M6 from the plan, not implementing it. If a future
corpus of long, multi-chunk documents shows orphaned-chunk failures,
that is a new milestone proposal, not a revival of this gate.
