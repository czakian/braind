---
title: Braind Improvement Milestones — Incremental Delivery Plan (M0–M12)
kind: source
topics: ["braind/improvements", "braind/token-efficiency", "braind/retrieval"]
---

# Braind Improvement Milestones — Incremental Delivery Plan

> Source: the deep-research report *Braind in context: comparable solutions,
> strengths, weaknesses, and where to double down* (11 claims verified against
> code, 1 claim — the ordered token-fix ranking — explicitly unresolved).
> This document turns its recommendations into landable milestones. It is a
> plan, not an implementation: no milestone here is authorised until picked up
> individually.
>
> Grounded in the code as of writing. Key anchors:
> [`crates/brain-core/src/chunk.rs`](/home/czakian/code/braind/crates/brain-core/src/chunk.rs) (`est_tokens`, chunker),
> [`crates/brain-search/src/envelope.rs`](/home/czakian/code/braind/crates/brain-search/src/envelope.rs) (`compute_cost`, `ENVELOPE_OVERHEAD_TOKENS`),
> [`crates/brain-search/src/think.rs`](/home/czakian/code/braind/crates/brain-search/src/think.rs) (`TOP_K`, blend weights),
> [`crates/brain-embed/src/lib.rs`](/home/czakian/code/braind/crates/brain-embed/src/lib.rs) (`embed_text`, `NaiveMaxSim`),
> [`crates/brain-embed/src/candle_embed.rs`](/home/czakian/code/braind/crates/brain-embed/src/candle_embed.rs) (bge-m3 dense + ColBERT),
> [`crates/braind/src/tools/mod.rs`](/home/czakian/code/braind/crates/braind/src/tools/mod.rs) (`schema_for`, `registry`, `schemas`),
> [`crates/brain-evals/`](/home/czakian/code/braind/crates/brain-evals) (eval harness, fixtures, gates).

---

## 1. How to read this plan

### 1.1 What "landable" means here

A milestone is landable when all of the following are true:

1. **Independently mergeable.** It ships behind its own change, passes the full
   gate set (§3) on its own, and leaves `main` in a releasable state.
2. **Independently revertible.** Reverting it does not strand data. Any
   milestone that writes persisted state (index format, chunk rows, record
   fields) must ship its migration *and* its downgrade/ignore-old-format path
   in the same change, or be gated so old daemons never see new data.
3. **Measured, not asserted.** Every milestone that claims a quality, latency,
   or token improvement merges with the measurement that proves it (§3.4).
   A milestone whose measurement shows no improvement does not land "for
   later tuning" — it is re-scoped or dropped, and the negative result is
   recorded (§3.7).
4. **No silent contract change.** Wire-visible changes (envelope shape, tool
   schema, budget semantics) are called out in the milestone, versioned where
   the existing contract allows, and covered by a contract test that fails on
   the *old* shape (§3.2).

### 1.2 Sequencing logic — read this before reordering

The research report's ordered token-fix ranking (schema → tokenizer → view
echo → dedupe → sparse) was **not verified**: no `tools/list` token
measurement, tokenizer-error measurement, or per-fix A/B was ever run on
braind. This plan therefore does **not** sequence by that ranking. It
sequences by *measurement dependency*:

```
M0  Measure everything (no behaviour change)
 ├── M1  Token-accounting honesty        (needs M0 tokenizer-error data)
 ├── M2  Schema-tax reduction            (needs M0 tools/list audit)
 └── M3  Envelope payload reduction      (needs M0 per-envelope echo cost)
M4  Breadcrumb in embedding             (independent; needs re-embed path)
 ├── M5  Sparse / lexical leg + fusion   (needs M4 baseline + M0 eval freeze)
 └── M6  Generated contextual prepend    (only if M4+M5 leave a measured gap)
M7  Per-stage ablation & blend tuning   (needs M5; defends W_MAXSIM=0.7)
M8  Scaling: IVF, MaxSim, compression   (needs M0 perf baseline at scale)
M9  Temporal validity (derived)         (independent; needs new eval suite)
M10 Consolidation & forgetting policy   (needs M9 validity model)
M11 Portability & optional extraction   (independent; last — adoption, not core)
M12 Public eval publication             (needs M0–M3 token numbers + M9/M10 suites)
```

Rules that follow from this graph:

- **M0 blocks M1, M2, M3, and M8.** Landing any of those without M0 repeats
  the original error: optimising against `est_tokens` estimates.
- **M4 blocks M5's evaluation, not its code.** Sparse fusion can be written
  before M4, but its A/B is meaningless until the breadcrumb baseline exists,
  because both change `embed_text` inputs.
- **M6 is conditional.** It exists only if M4+M5 measurements leave a
  retrieval-failure gap that generated context would plausibly close. If not,
  M6 is deleted from the plan, not deferred forever.
- **M9 blocks M10.** Consolidation/forgetting decisions need to know what
  "current" means at a point in time before they can safely summarise or fade.
- **M11 is deliberately last.** It is adoption surface, not retrieval core;
  it must not compete with M1–M8 for review attention.
- **M12 is the exit gate for the whole programme**, not a milestone among
  equals: it publishes the numbers M0–M10 produced.

### 1.3 What is explicitly out of scope

- Replacing bge-m3 or the ColBERT reranker model. All retrieval milestones
  work with the encoders already integrated (`BAAI/bge-m3` dense via
  `candle_embed.rs`, `answerdotai/answerai-colbert-small-v1` late interaction).
- Abandoning append-only storage, partitions, or the knowledge/state split.
  M9/M10 layer derived state *over* the immutable record; they never mutate it.
- Raising the default `think` budget (4096) as a substitute for retrieval
  quality. Research (§4.4 of the report) and the Lost-in-the-Middle result say
  spend on retrieval, not on bigger pages.
- A second wire protocol or a CLI replacement for MCP. M2 reduces schema cost
  *within* the MCP surface.

---

## 2. Milestone index

| ID | Milestone | Type | Depends on | Risk |
|----|-----------|------|-----------|------|
| M0 | Baseline & measurement harness | Measurement only | — | Low |
| M1 | Real-tokenizer envelope accounting | Correctness | M0 | Medium |
| M2 | Schema-tax reduction & progressive disclosure | Token efficiency | M0 | Medium |
| M3 | Envelope payload dedupe (view echo, repeated fields) | Token efficiency | M0, M1 | Low |
| M4 | Breadcrumb in `embed_text` (+ re-embed) | Retrieval quality | — | Medium |
| M5 | Sparse/lexical leg + hybrid fusion | Retrieval quality | M0, M4 | High |
| M6 | Generated per-chunk contextual prepend (conditional) | Retrieval quality | M4, M5 | High |
| M7 | Per-stage ablation & blend calibration | Retrieval quality | M5 | Low |
| M8 | Scaling: IVF verification, MaxSim, ColBERT compression | Scale/perf | M0 | High |
| M9 | Derived temporal validity & point-in-time | Correctness/feature | — | Medium |
| M10 | Scheduled consolidation & graded forgetting | Lifecycle | M9 | High |
| M11 | Markdown round-trip & optional local extraction | Adoption | — | Medium |
| M12 | Public eval suite & token audit publication | Evidence | M0–M3, M9 | Low |

Effort is intentionally not estimated per milestone: until M0 exists, token
and latency numbers are estimates, and sizing the fixes from estimates would
repeat the unverified-ranking mistake. Re-estimate each milestone when its
dependency measurements land.

---

## 3. Testing & validation strategy (applies to every milestone)

This section is normative. A milestone is not done until its row in this
strategy is satisfied. The strategy exists because the research found braind's
largest evidentiary gap is not code quality — it is the absence of published,
braind-measured numbers for its own claims.

### 3.1 The gate set (run on every milestone, no exceptions)

From the workspace root:

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets   # must be clean, not merely passing
cargo test --workspace                   # the full gate, eval gate included; no -k / --skip narrowing
```

Notes on each gate:

- **`cargo test --workspace`** is the full gate. `grpc` is a default feature
  of `braind`, so it compiles and runs the gRPC, shim and `Session` stream
  tests; the `candle`/`cuda` model tests and `#[ignore]`d live drills run
  separately. It runs the existing unit/integration suite
  (~969 `#[test]`/`#[tokio::test]` at time of writing, including the daemon
  suites in `crates/brain-evals/src/suites.rs` that drive the real daemon
  in-process through `tools::dispatch`, and the eval gate:
  `crates/brain-evals/tests/cli_flags.rs` runs the frozen-fixture evaluation
  with its floors and fails when one is missed). A milestone that breaks an existing
  test treats that test as a contract to satisfy — it does not edit the
  assertion to fit the change without an explicit contract-change note in the
  milestone's PR description.
- **The eval gate numbers (nDCG@10 0.746, navigated 1.0, routed 0.916,
  decide 0.90) are floors, not targets.**
  They may only move *up* in a milestone that improves the measured metric,
  and the new floor is set to the measured value minus a small, stated jitter
  allowance — never rounded up to an aspirational number.
- **Hash-embedder determinism is the regression floor, candle is the claim.**
  The frozen-fixture suites run on `HashEmbedder(dim=64)` deterministically.
  Any milestone claiming real-model lift (M4–M7) must additionally report the
  candle (bge-m3 + ColBERT) numbers; hash-path parity alone does not prove a
  real-encoder improvement (see `evals/README.md` weak spots q001/q006/q031,
  which exist precisely as paraphrase cases hash geometry cannot bridge).

### 3.2 Test layers — what each milestone must add

| Layer | What it proves | Where it lives | Required for |
|-------|---------------|----------------|--------------|
| Unit | Pure function: chunking, `est_tokens`/tokenizer, fusion math, validity derivation | `#[cfg(test)]` beside the code (existing pattern in `chunk.rs`, `envelope.rs`, `brain-embed`) | Every milestone |
| Contract | Wire shape agents see: envelope JSON, tool schema, budget truncation behaviour | `crates/brain-search/src/envelope.rs` tests + a new `tools/list` snapshot test (M0) | M1, M2, M3, M9 |
| Daemon/integration | Real verbs end-to-end in-process, incl. citation resolution, projections, descriptors | `crates/brain-evals/src/suites.rs` pattern (`Daemon::call` via `tools::dispatch`) | M3, M5, M9, M10, M11 |
| Retrieval eval | Recall@k / MRR / nDCG@10 on frozen queries, per-stage and per-plane | `crates/brain-evals` (`metrics.rs`, `suites.rs`, `evals/queries.jsonl`) | M4, M5, M6, M7 |
| Memory-behaviour eval | Knowledge-update, abstention, temporal, multi-session behaviour | New suites (M9/M12) modelled on LongMemEval's five abilities | M9, M10, M12 |
| Token audit | Measured schema + per-envelope token cost, by content type | New audit binary/report (M0), re-run per milestone | M0, M1, M2, M3, M12 |
| Performance | Latency/throughput/storage at 1k / 10k / 50k+ chunks | New bench harness (M0), Criterion or equivalent, checked-in baseline file | M5, M8 |
| Migration | Old-format data survives upgrade; new daemon reads old brains; downgrade does not corrupt | Tempdir-brain fixtures copied from a pre-change snapshot | M4, M5, M8, M9 |
| Failure/chaos | Kill/restart mid-write, missing model, corrupt truncated input, empty attach set | Existing hardening pattern (DESIGN Phase 5) + milestone-specific cases | M8, M10, M11 |

Two cross-cutting rules:

1. **Every bug found during a milestone gets a regression test in that
   milestone**, following the committed-test convention (tests live with the
   code, not in `/tmp` probes; probes may be used during investigation but the
   durable check is committed).
2. **Negative cases are first-class.** For each milestone the test list must
   include: empty input, missing/unknown brain, shadowed-only matches,
   non-finite scores, oversized input, and (where relevant) CJK/code/JSON
   content — the exact classes `est_tokens = chars/4` is known to mis-price.

### 3.3 Fixtures & corpora

- **Frozen first.** New evals start as frozen fixtures under
  `crates/brain-evals/fixtures/` (the navigation/routing pattern) so runs are
  comparable across milestones. A fixture, once gated on, is never edited to
  make a failing milestone pass; adding *new* queries requires a stated reason
  and a re-baseline.
- **Three corpora, kept separate:** (a) the seed corpus (`skills/` +
  `personas/`, 33 queries in `evals/queries.jsonl`) for retrieval metrics;
  (b) synthetic scale corpora (generated, seeded, checked-in generator — not
  hand-grown) for M8 performance claims at 1k/10k/50k chunks; (c) a
  memory-behaviour corpus (multi-session, knowledge-update, temporal,
  abstention cases) built in M9 and published in M12. Mixing (a) and (c)
  would conflate IR metrics with agent-memory behaviour — the report's caveat
  that corpus benchmarks are not agent-memory benchmarks.
- **Real-model runs are recorded, not gated on jitter.** Candle-model evals
  are reported with model id + revision (`ModelId` in
  `crates/brain-embed/src/lib.rs`) and run-to-run variance; the *gate* stays
  on the deterministic hash path, the *claim* is judged on the candle path.

### 3.4 Measurement protocol (for any "improves X" claim)

1. **Baseline first, in the same PR or the immediately preceding one.** Run
   the metric on unmodified `main`, record the number, the command, the
   corpus/fixture hash, and the machine class in the milestone's evidence
   note. No baseline, no claim.
2. **A/B, not before/after anecdote.** Where a change is switchable (fusion
   weight, embed-text composition, disclosure mode), implement it behind a
   config/feature flag, run both arms on the identical fixture, and report
   both. Remove the flag only after the winning arm is chosen — or keep it if
   it is a genuine operator choice (e.g. forgetting policy per brain type).
3. **Report the distribution, not the mean.** Retrieval: per-query deltas and
   worst-regressed queries named (the `evals/README.md` weak-spot list is the
   model). Latency: p50/p95/p99. Tokens: per-tool and per-envelope-type
   breakdown, by content type (prose / code / JSON / CJK).
4. **Pre-register the acceptance threshold** in the milestone text (each
   milestone below states one). If the result misses it, the milestone does
   not land as-is — this prevents "ship and tune later" drift.
5. **Independent check.** For M5, M8, and M10 (the high-risk milestones), the
   measurement must be re-run by someone other than the implementer (or by a
   reviewer agent) from the checked-in instructions before merge.

### 3.5 Rollout & rollback

- **Flags before defaults.** Behaviour-changing milestones (M2 disclosure, M5
  fusion, M10 forgetting) ship flag-off or flag-opt-in, run the eval suite in
  both modes, then flip the default in a *separate, trivially revertible*
  commit whose only content is the default + updated baselines.
- **Re-embed is a migration, not a side effect.** M4/M5 change what is stored.
  They must go through the existing re-embed/reconcile machinery
  (`crates/braind/src/reembed.rs`, projection reconcile in
  `crates/braind/src/tools/mod.rs`) with: a dry-run count, a resumable run,
  old vectors readable until the swap, and a recorded `ModelId`/format version
  so a mixed-format brain is detected loudly, never silently searched.
- **Daemon compatibility window.** A new daemon must open brains written by
  the previous release without migration for read paths; write-path migration
  is explicit and logged. Test: snapshot a tempdir brain pre-change, open it
  post-change, run `think`/`plan get`/`state get`, assert identical answers
  (modulo the milestone's stated change).

### 3.6 Performance & resource guardrails

- Disk: ColBERT storage is ~57 KB per 300-token chunk (96-d f16/token) vs
  ~4 KB dense — every storage-affecting milestone reports bytes/chunk and
  total at 50k chunks, and the workspace 90%-disk rule applies to bench runs
  (clean `target/`/scratch after scale tests).
- Latency budget (to be confirmed by M0 baseline, then treated as a ceiling):
  no milestone may regress p95 `think` latency on the 10k-chunk corpus by
  more than 10% without an explicit, recorded trade-off decision.
- Memory: MaxSim over 100 candidates is the known hot spot; M8 must report
  peak RSS during rerank at 50k chunks, not just wall time.

### 3.7 Recording results (so the next research pass can verify)

Each milestone appends an evidence note (in the PR and, for durable findings,
via `learn` into the `braind` brain) containing: baseline number, new number,
command, fixture/corpus identifier, model id+revision where relevant, the
acceptance threshold, and pass/fail. Negative results are recorded with the
same fidelity. This is what converts this plan's claims from "transferred
from other systems' benchmarks" (the report's moderate-confidence category)
into braind-measured facts.

---

## 4. Milestones in detail

### M0 — Baseline & measurement harness (measurement only)

**Objective.** Replace every estimated number in the research report with a
braind-measured one, without changing any runtime behaviour.

**Research basis.** Report §4.1 caveat (6.6k–16.8k schema band is an
extrapolation, not a measured `tools/list` dump), §4.2 (`est_tokens=chars/4`
mis-pricing unquantified), §5 (no published braind eval), Unresolved section
(ranking unverifiable without these measurements).

**Scope — in:**
1. A token-audit command (new binary in `crates/brain-evals/src/bin/` or a
   `braind` debug verb — implementer's choice, but it must run against the
   real registry): serialises `tools::schemas()` from
   [`crates/braind/src/tools/mod.rs:482`](/home/czakian/code/braind/crates/braind/src/tools/mod.rs:482),
   counts tokens per tool and in total with a real tokenizer
   (`tokenizers` crate, using the bge-m3 XLM-R tokenizer already vendored for
   candle; cross-check with a second tokenizer and report the spread), and
   emits a checked-in JSON baseline (`evals/results/schema-tokens.json` —
   note `evals/results/latest.json` is gitignored today, so this file needs
   an explicit gitignore exception or a new checked-in location).
2. Tokenizer-error study: for a fixed sample set (English prose, Rust code,
   JSON view results, CJK text, URLs — drawn from checked-in fixtures),
   report `est_tokens` vs real tokens: mean ratio, p95 ratio, worst case.
   Output: a table that M1 will use to choose its accounting design.
3. Per-envelope echo cost: instrument (test-only) the share of a `think`
   page's cost attributable to (a) excerpt, (b) view query+result echo in
   `Envelope::compute_cost` ([`envelope.rs:158`](/home/czakian/code/braind/crates/brain-search/src/envelope.rs:158)),
   (c) leads, (d) repeated `ref`/`brain`/`follow.ref` fields. Measured on the
   routing fixture, which exercises chunk/row/view envelopes.
4. Perf baseline harness: seeded synthetic corpora at 1k / 10k / 50k chunks
   (generator checked in, corpus generated on demand, never committed as
   data), reporting `think` p50/p95/p99, MaxSim time share, bytes/chunk
   (dense vs ColBERT), peak RSS. Runs on `HashEmbedder` for determinism plus
   one recorded candle run.
5. Freeze current eval baselines: record hash-path recall@5/10, MRR,
   nDCG@10 (the table `evals/README.md` then carried: 0.731 / 0.909 / 0.872 / 0.820) and the
   fixture gates as the M0 baseline in the evidence note (§3.7).

**Scope — out:** any change to `est_tokens`, schemas, retrieval, or storage.
M0 must produce a zero-behaviour-change diff; the only new runtime code
allowed is the audit/bench tooling itself.

**Steps:**
1. Add the audit command; unit-test its counting on known strings.
2. Add a `tools/list` snapshot contract test (golden JSON, normalised for
   key order) so M2 has a tripwire.
3. Run and check in the three baselines (schema tokens, tokenizer error,
   envelope cost shares) + perf baseline.
4. Write the M0 evidence note; update §1.2 estimates in this document if the
   measured schema total falls outside the 6.6k–16.8k band.

**Tests (§3.2 rows: Unit, Contract, Token audit, Performance):**
- Audit output is deterministic across two runs (assert byte-identical JSON).
- Snapshot test fails if a tool is added/removed or a description changes
  (intentionally — M2 will update it deliberately).
- Tokenizer-error table covers all five content classes; CJK/code/JSON ratios
  are reported even if unflattering.
- Perf harness completes at 50k chunks within the disk guardrail (§3.6);
  clean up generated corpora and `target/` artefacts after the run.

**Acceptance:** all three baselines checked in and reproducible from the
documented commands by a second runner. **Rollback:** delete tooling; no
runtime state exists to roll back.

---

### M1 — Real-tokenizer envelope accounting

**Objective.** Make the 4096/2048 budgets mean real LLM tokens at envelope
assembly, while keeping `est_tokens` where consistency is what matters
(chunking).

**Research basis.** Report §4.2 (verified): `est_tokens` is `chars/4`
([`chunk.rs:28`](/home/czakian/code/braind/crates/brain-core/src/chunk.rs:28)),
used for chunking, envelope cost, the 600-token body cap, and both budgets;
it mis-prices code, JSON (notably the stringified view query+result counted in
full at [`envelope.rs:169`](/home/czakian/code/braind/crates/brain-search/src/envelope.rs:169)),
and CJK; envelope overhead beyond the flat 60 tokens
([`envelope.rs:15`](/home/czakian/code/braind/crates/brain-search/src/envelope.rs:15))
is uncounted.

**Design decision to make in this milestone (pick one, record why):**
- (a) Real tokenizer in `compute_cost` and budget assembly only; or
- (b) `est_tokens` plus a measured per-content-type correction factor, and a
  recalibrated `ENVELOPE_OVERHEAD_TOKENS` covering observed serialisation.
(a) is preferred unless M0 shows tokenizer cost per envelope is material to
`think` latency; (b) is the fallback and must publish its residual error.

**Scope — in:** envelope cost + budget truncation + follow/navigation budgets
(2048) + the 600-token non-source body cap accounting. **Out:** chunk target
size (stays `est_tokens`-based, `DEFAULT_MAX_TOKENS=300`), ranking, payload
shape (that is M3).

**Steps:**
1. Introduce a `TokenCounter` seam beside `est_tokens` (do not rename or
   remove `est_tokens` — chunker and its tests depend on its consistency).
2. Rewire `Envelope::compute_cost` and the `think` assembler
   ([`think.rs:199`](/home/czakian/code/braind/crates/brain-search/src/think.rs:199) budget loop)
   to the new counter; recalibrate the overhead constant from M0 item 3 data.
3. Keep the *charged* `cost` field in the envelope truthful under the new
   counting — contract test asserts `cost` equals a recount of the serialised
   envelope within the stated overhead allowance.
4. Flag-gate the new accounting for one release (§3.5); eval both modes.

**Tests (Unit, Contract, Token audit, Negative):**
- Unit: counter vs known tokenizations for prose/code/JSON/CJK fixtures from
  M0; property — new count is monotonic in input length and never *under*-
  counts the old estimate for the JSON/CJK classes by more than the M0 p95
  error (state the bound in the test).
- Contract: a budget-respecting page's real-token total (recounted externally)
  never exceeds the budget by more than the recalibrated overhead — tested on
  routing + navigation fixtures and on an adversarial CJK+JSON fixture.
- Regression: existing envelope serialisation test
  ([`envelope.rs:220`](/home/czakian/code/braind/crates/brain-search/src/envelope.rs:220))
  still passes unchanged; gate set (§3.1) green in both flag modes.

**Acceptance:** M0's worst-case budget-overflow class is eliminated or
bounded to the published figure; p95 `think` latency regression ≤ 10% (§3.6)
or the fallback design (b) is adopted with its residual error published.
**Rollback:** flag off restores `est_tokens` accounting byte-for-byte.

---

### M2 — Schema-tax reduction & progressive disclosure

**Objective.** Cut the fixed per-session MCP schema cost measured in M0,
without removing any capability.

**Research basis.** Report §4.1 (verified mechanism): design intent was 11
tools because "every tool schema rides in every session's context"; the
registry now ships 12 with `inline_subschemas=true`
([`tools/mod.rs:456`](/home/czakian/code/braind/crates/braind/src/tools/mod.rs:456))
and paragraph-length descriptions. Field direction is progressive disclosure.

**Scope — in, in this order, each sub-step separately measurable:**
1. **Description diet.** Shorten each tool description to what disambiguates
   the call; move long-form guidance to `discover`/help surfaces. Snapshot
   test (M0) updated per tool with the token delta recorded.
2. **Stop inlining where the client supports `$ref`.** Make
   `inline_subschemas` conditional on negotiated client capability; fall back
   to inlined for clients that need it. Both shapes validated against the
   args structs (schemars-derived, so schema/handler cannot drift — preserve
   that property).
3. **Deferred loading (only if steps 1–2 leave the total above the M2
   target).** Rarely used verbs (`delete`, `forget`, `state declare` class)
   move behind on-demand disclosure. This is a client-visible behaviour
   change: it needs the contract test in step 4 and a compatibility note for
   each supported harness (muse, claude, codex, agy).

**Scope — out:** removing tools, renaming verbs, changing argument semantics.

**Steps:**
1. Baseline from M0: per-tool token table.
2. Sub-step 1, measure, update snapshot + baselines.
3. Sub-step 2 behind capability detection; test with an inlined-only client
   fixture and a `$ref`-capable fixture.
4. If needed, sub-step 3: deferred set, discovery round-trip test (agent can
   reach every deferred verb), then default-on in a separate commit (§3.5).

**Tests (Contract, Token audit, Daemon/integration, Negative):**
- Snapshot/contract: every tool's schema still validates the same argument
  corpora as before (reuse existing tool tests; add a schema-equivalence
  check that parses sample args against old and new schemas).
- Unknown-verb and unknown-field refusals still loud (`deny_unknown_fields`
  behaviour in `tools/mod.rs` must not regress).
- Token audit re-run: report per-tool and total delta vs M0.
- Integration: a scripted session exercising all 12 verbs succeeds in both
  disclosure modes.

**Acceptance (pre-registered, fill from M0 numbers):** total schema tokens
reduced by ≥ 30% vs M0 baseline with zero capability loss, or the milestone
records why the remainder is irreducible. **Rollback:** per sub-step; the
snapshot makes any accidental capability loss a test failure, not a surprise.

---

### M3 — Envelope payload dedupe

**Objective.** Stop paying repeatedly for the same bytes on multi-view
`think` pages.

**Research basis.** Report §4.3 (verified): every view envelope echoes the
full `ViewQuery` (≤32 scalar params / 4 KiB) and counts it in cost
([`envelope.rs:162`](/home/czakian/code/braind/crates/brain-search/src/envelope.rs:162));
repeated `ref`/`brain`/`follow.ref` fields and per-lead prose are the
remaining payload cost. Leads are already capped (5 backlinks / 3 neighbours,
[`envelope.rs:20`](/home/czakian/code/braind/crates/brain-search/src/envelope.rs:20)) — do not re-litigate the caps.

**Scope — in:**
1. View query referenced by stable hash/ref on the search envelope; full
   query echoed only on `follow` (view/record) and on `braind:query` rerun.
   The bounded live preview (result rows) stays inlined — that is the
   bridge's value (report §2.4); only the *query echo* moves.
2. Dedupe repeated pointer/brain fields within one `ThinkResponse` where the
   wire shape allows without breaking pointer parsing (`brain_core::Pointer`).
3. Trim lead `note` prose to a bounded form (state the bound; keep `kind` and
   `target` untouched).

**Scope — out:** envelope field renames that break existing clients without a
compatibility shim; any change to preview bounds (10 rows / 8 KiB / 240
chars / 500 ms).

**Steps:**
1. Add the query-hash reference; keep echoing the full query behind a
   compatibility flag for one release.
2. Contract-test old clients: a consumer that only understands the old shape
   must either still work (shim) or fail loudly with a version signal —
   never silently receive a partial view.
3. Dedupe + lead trim; re-run token audit (M0 tooling) on the routing fixture.

**Tests (Unit, Contract, Daemon/integration, Token audit):**
- Unit: hash stable across serialisation round-trips; dedupe never merges
  pointers from different brains.
- Contract: old-shape and new-shape envelopes both parse; `follow` on a
  hashed view returns the identical `QueryResult` as the pre-change echo
  path (compare on routing fixture views).
- Integration: routing suite (`routed` gate 0.916) unchanged; a multi-view
  page fixture asserts total tokens drop by the M0-measured echo share.
- Negative: tampered/unknown query hash on follow refuses loudly, never runs
  a substituted query.

**Acceptance:** per-page token cost on the routing fixture drops by at least
the M0-measured view-echo share, with `routed`/`navigated` gates unmoved.
**Rollback:** compatibility flag restores full echo.

---


### M4 — Breadcrumb in embedding (+ re-embed migration)

**Objective.** Embed what the chunker already knows: change the embedded text
from `"{title} {chunk_text}"` to include the heading breadcrumb, and migrate
stored vectors safely.

**Research basis.** Report §3.2 (verified): `embed_text` is
`format!("{title} {chunk_text}")`
([`brain-embed/src/lib.rs:143`](/home/czakian/code/braind/crates/brain-embed/src/lib.rs:143));
the breadcrumb is carried on the `Chunk`
([`chunk.rs:16`](/home/czakian/code/braind/crates/brain-core/src/chunk.rs:16))
but not embedded. Anthropic Contextual Retrieval: contextual embeddings alone
cut retrieval failures ~35% (transferred effect size — moderate confidence on
braind corpora, hence A/B below). This is the cheap half of contextual
retrieval: no LLM generation, the context string already exists.

**Scope — in:** `embed_text` signature change to accept the breadcrumb
(all write paths must compose through the one definition — the comment at
`lib.rs:140` warns divergence silently mismatches stored vectors); version
bump of the embedded-text format; re-embed of existing brains.
**Out:** generated per-chunk context (M6), chunker changes, model changes.

**Steps:**
1. Change `embed_text(title, breadcrumb, chunk_text)`; grep-audit every
   caller (learn, corpus import, evals, projections in
   `crates/braind/src/projection.rs`) — one missed caller is a silent
   mixed-format index.
2. Stamp the embed-text format version alongside `ModelId` in the partition
   manifest; `think` refuses (loudly) or auto-schedules re-embed on a
   mixed-format brain, never silently searches it.
3. Re-embed through existing machinery (§3.5): dry-run count, resumable,
   old index readable until swap.
4. A/B on frozen fixtures with the flag: old vs new embed text, identical
   everything else.

**Tests (Unit, Retrieval eval, Migration, Negative):**
- Unit: `embed_text` composition (empty breadcrumb, deep breadcrumb,
  breadcrumb with `›` separators); caller-audit test that learns a record
  and asserts the stored vector equals an independently composed embedding.
- Eval: seed-corpus recall@5/10, MRR, nDCG@10 both arms (hash + candle);
  per-query deltas with worst regressions named (§3.4.3). Paraphrase weak
  spots q001/q006/q031 reported individually — they are the cases this
  change exists for.
- Migration: pre-change tempdir brain opened post-change → `think` answers
  identical post-re-embed; interrupted re-embed (kill mid-run) resumes and
  completes; old daemon binary refuses the new format loudly if downgraded.
- Negative: record with no headings (empty breadcrumb) embeds and retrieves
  exactly as before.

**Acceptance (pre-registered):** candle nDCG@10 improves or holds within
jitter on the seed corpus *and* at least one named paraphrase weak spot
improves without a named regression elsewhere; otherwise the A/B result is
recorded and the format change does not land. **Rollback:** format version
lets the previous embed text be restored by re-embed; no record data changes.

---

### M5 — Sparse/lexical leg + hybrid fusion

**Objective.** Add the missing lexical channel and fuse it with dense +
ColBERT, so exact-term and identifier queries stop depending on dense
geometry alone.

**Research basis.** Report §3.2 (verified absence): braind runs only bge-m3
dense (CLS) plus ColBERT rerank; BEIR calls BM25 a robust baseline braind
lacks; BGE-M3 natively supports sparse retrieval — *but note the local
implementation detail*: [`candle_embed.rs`](/home/czakian/code/braind/crates/brain-embed/src/candle_embed.rs)
loads bge-m3 for dense CLS only and a *separate* ColBERT model. The sparse
head/weights must be extracted and validated; if that proves impractical on
candle, the fallback is a local BM25 index (tantivy or an in-crate inverted
index — implementer's evaluated choice), not abandonment of the leg.

**Scope — in:** sparse scoring at query time over chunk text (+ title +
breadcrumb, consistent with M4); fusion into the existing candidate pool
*before* MaxSim rerank (sparse widens recall; MaxSim still adjudicates);
per-channel candidate accounting in `coverage`/telemetry.
**Out:** replacing dense, changing `TOP_K=100` semantics without an ablation
(M7), learned sparse (SPLADE-style) models.

**Steps:**
1. Spike + decision record: BGE-M3 sparse extraction vs BM25, judged on
   (a) fixture recall lift on exact-term queries, (b) index bytes/chunk,
   (c) query latency. Record the decision and the rejected option's numbers.
2. Index build at write/re-embed time (same migration discipline as M4);
   sparse index versioned beside the vector format.
3. Fusion behind a flag: start with reciprocal-rank fusion or a weighted
   z-score consistent with the existing blend style
   ([`think.rs:367`](/home/czakian/code/braind/crates/brain-search/src/think.rs:367));
   the dense-only arm must remain reproducible for A/B.
4. Extend the eval query set with an exact-term/identifier slice (new queries
   in `evals/queries.jsonl` format, frozen once gated) — the current 33
   queries underweight the failure class this milestone fixes.

**Tests (Unit, Retrieval eval, Daemon/integration, Performance, Migration):**
- Unit: fusion math (ties, missing channel, non-finite sparse scores score
  neutrally — mirroring the existing no-matrix-candidate rule); sparse
  tokenizer parity between index and query paths.
- Eval: three arms (dense-only / +sparse / +sparse+MaxSim) × (hash, candle);
  per-slice reporting (paraphrase slice vs exact-term slice vs full set).
- Integration: routing/navigation gates unmoved; a `where`-only exact query
  still answers from SQL, never from the sparse leg.
- Performance: sparse index bytes/chunk and p95 latency delta at 10k chunks
  (M0 harness); ≤ 10% p95 regression guardrail (§3.6) unless the recorded
  trade-off decision says otherwise.
- Migration + negative: same re-embed/rollback discipline as M4; query of
  pure punctuation/stopwords returns the dense-only result set, not an error.

**Acceptance (pre-registered):** exact-term slice recall@10 improves by a
stated margin (set from the step-1 spike, suggested floor +10 points) with
full-set nDCG@10 non-regressing on both embedders. Independent re-run
required (§3.4.5). **Rollback:** flag off = dense-only path byte-identical;
sparse index is additive and ignorable by old code.

---

### M6 — Generated per-chunk contextual prepend (conditional)

**Objective.** *Only if M4+M5 leave a measured gap:* prepend short generated
document-context to each chunk before embedding (full Anthropic Contextual
Retrieval), using a local model — braind's daemon has no LLM today, so this
milestone first decides where generation runs.

**Gate to even start:** M4/M5 evidence notes show a named residual failure
class (e.g. pronoun/antecedent or document-topic failures on the seed corpus)
with a count. No named class, no M6 — delete this milestone.

**Research basis.** Report §3.2: contextual embeddings ~35% failure reduction
on Anthropic's corpora (transferred, moderate confidence); braind currently
has none of the generated-context leg.

**Scope decisions required before code:** generation model (local, pinned
`ModelId`-style revision), cost per chunk at write time, cache key
(chunk hash + model revision), and the rule that context generation failure
degrades to M4 behaviour (title+breadcrumb only), never blocks `learn`.

**Tests:** as M4 (A/B both embedders, migration, negative) plus: generation
determinism/cache-hit test, cost ceiling test (learn latency at 1k chunks),
and a faithfulness spot-check protocol — sampled generated contexts reviewed
against source chunks, with the sample size and disagreement rate reported.
**Acceptance:** beats the M5 arm on the named failure class without full-set
regression; per-chunk write cost published. **Rollback:** contexts are a
prepend at embed time only; re-embed without them restores M5 state.

---

### M7 — Per-stage ablation & blend calibration

**Objective.** Defend or replace the inherited ranking constants with
braind-measured ablations.

**Research basis.** Report §2.2: pipeline is dense → `TOP_K=100` global pool
→ MaxSim → blend `0.7*z(MaxSim) + 0.1*confidence + 0.1*recency(30d
half-life) + 0.1*utility`
([`think.rs:24`](/home/czakian/code/braind/crates/brain-search/src/think.rs:24),
[`think.rs:378`](/home/czakian/code/braind/crates/brain-search/src/think.rs:378));
the 0.7 weight is currently inherited, not measured.

**Scope — in:** an ablation mode in `brain-evals` that runs, on identical
fixtures: dense-only, dense+MaxSim, dense+sparse (post-M5), full blend, and
blend-minus-each-prior (confidence/recency/utility leave-one-out). Sweep
`W_MAXSIM` and `TOP_K` on a coarse grid. **Out:** per-query adaptive weights,
learning-to-rank training infrastructure.

**Steps:** 1) ablation harness + baseline table; 2) grid sweep (hash path for
the full grid, candle for the shortlist — state the compute budget and disk
cleanup per §3.6); 3) adopt winners as new constants in a separate commit
with the table as its evidence; 4) if the inherited constants win, record
that and close the milestone — a defended status quo is a valid outcome.

**Tests:** eval-harness unit tests (ablation arms differ only in the stated
knob — assert candidate sets identical where they should be); full gate set
at the adopted constants; ranking-stability check from `evals/README.md`
(new records must not displace high-utility incumbents — add a fixture if
none covers it). **Acceptance:** published ablation table; adopted constants
either improve nDCG@10 on candle or are documented as confirmed.
**Rollback:** constants are one commit; revert restores prior ranking exactly.

---
### M8 — Scaling: IVF verification, MaxSim optimisation, ColBERT compression

**Objective.** Remove the known scaling ceiling before real brains hit it:
exact brute-force scan, naive MaxSim, and ~14× ColBERT-vs-dense storage.

**Research basis.** Report §3.1 (verified): flat scan until ~50k chunks then
Lance IVF built at compaction (design statement — *implemented status
unconfirmed*, hence step 1); `NaiveMaxSim` is a triple loop over f16-decoded
matrices for up to 100 candidates per `think`
([`brain-embed/src/lib.rs:106`](/home/czakian/code/braind/crates/brain-embed/src/lib.rs:106));
ColBERT ≈57 KB/chunk vs ≈4 KB dense. ColBERTv2's residual compression is the
referenced direction if storage must shrink.

**Steps:**
1. **Verify before optimising.** Determine, by code inspection + a 50k-chunk
   harness run, whether the IVF-at-compaction path exists and is exercised.
   Record the finding either way. If absent, implementing it *is* the first
   sub-milestone, with exact-scan as the correctness oracle.
2. ANN-vs-exact agreement harness: at 10k/50k chunks, assert ANN candidate
   recall against the exact scan (pre-registered floor, suggested ≥ 0.98
   recall of the exact top-100 pool) — approximate retrieval ships only with
   its measured approximation error.
3. MaxSim optimisation behind the existing `Reranker` trait (the trait
   docstring already demands interface/score parity): blocked/SIMD or
   Lance-native multivector, chosen by benchmark. `NaiveMaxSim` stays as the
   reference oracle in tests.
4. ColBERT compression spike (residual/quantised storage in the spirit of
   ColBERTv2): measure MaxSim score drift vs f16 storage on fixtures; adopt
   only within a stated drift bound.
5. Session-stable attach-set caching (query embedding + candidate pool) only
   if profiling shows repeated identical work; cache key must include brain
   versions so a `learn` invalidates correctly.

**Tests (Performance, Unit, Daemon/integration, Failure/chaos, Migration):**
- Oracle parity: optimised `maxsim` matches `NaiveMaxSim` within float
  tolerance on randomised matrices incl. empty docs, non-finite entries
  (existing behaviour: non-finite candidates dropped — preserve), and
  single-token docs.
- Scale eval: full retrieval gate at 50k chunks (synthetic corpus, §3.3b);
  report p50/p95/p99, RSS, bytes/chunk before/after each sub-step.
- Chaos: kill -9 during compaction/IVF build → restart → brain answers
  identically to pre-kill exact scan (degraded-mode pattern, DESIGN Phase 5).
- Migration: index-format change follows §3.5 (old daemon reads old index;
  mixed format detected loudly).

**Acceptance (pre-registered):** at 50k chunks, p95 `think` latency and
bytes/chunk both improve by stated margins vs M0 baseline at equal
(measured) retrieval quality; any quality delta is published, not hidden in
the latency win. Independent re-run required (§3.4.5). **Rollback:** exact
scan and `NaiveMaxSim` remain selectable by flag for one release.

---

### M9 — Derived temporal validity & point-in-time queries

**Objective.** Answer "what was true at time T?" and "what superseded this,
when?" from the existing shadow/tombstone history — as derived state, with
no mutation of the append-only record.

**Research basis.** Report §3.3a: braind versioning is record-level;
Graphiti-style edge validity windows win on temporal truth; LoCoMo and
LongMemEval both identify temporal reasoning as where memory systems fail
first. Report §1.1: shadow-correction is testable as a LongMemEval
*knowledge-updates* claim, SQL fallback as an *abstention* claim.

**Scope — in:**
1. Validity derivation: from each record's version chain + shadow links +
   tombstones, compute `[valid_from, valid_to)` intervals. Pure function of
   existing data; unit-testable without a daemon.
2. Point-in-time surface: `think` gains an optional as-of parameter (and
   `follow` record view shows the chain with intervals). Default (no as-of)
   behaviour byte-identical to today.
3. Abstention contract: when only shadowed/tombstoned versions match,
   `think` can say so explicitly (typed signal in the envelope) instead of
   returning stale text as if current. This changes envelope content — M1/M3
   contract-test discipline applies.

**Scope — out:** edge-level (fact-triple) validity (Graphiti's full model)
unless the derivation shows record-level intervals insufficient for the M9
eval suite; backfilling timestamps that history does not contain.

**Steps:** 1) derivation + property tests; 2) as-of plumbing through
`resolve_read_set`/window logic in
[`tools/mod.rs`](/home/czakian/code/braind/crates/braind/src/tools/mod.rs)
(windows already exist — reuse, do not parallel-build); 3) abstention signal
behind a flag; 4) the memory-behaviour eval suite (below) — this suite is a
deliverable of M9, not an afterthought, and becomes M12's publication base.

**Tests (Unit, Contract, Daemon/integration, Memory-behaviour eval):**
- Property: intervals for a chain never overlap; the current version's
  interval is open-ended iff not shadowed/tombstoned; derivation is
  idempotent and order-independent over the same event history.
- Suite (new frozen fixture, LongMemEval-mapped): knowledge-update cases
  (learn → relearn → think returns current; think as-of-before returns the
  old version *labelled as such*), abstention cases (forget → think signals
  no-current-record rather than surfacing the tombstoned text), temporal
  cases (two versions, query asks about the earlier period).
- Contract: default `think` responses unchanged (golden comparison on
  navigation/routing fixtures); as-of responses carry their timestamp.
- Negative: as-of before any record existed → empty page, not an error;
  malformed timestamp → loud refusal.

**Acceptance:** the new suite passes at a pre-registered rate (suggested:
knowledge-update and abstention at 1.0 on the frozen fixture — these are
deterministic behaviours, not model judgements; temporal graded by the
fixture's judgements). **Rollback:** as-of is additive; removing it restores
current behaviour. Derived intervals are recomputable, never authoritative.

---

### M10 — Scheduled consolidation & graded forgetting

**Objective.** Make the lifecycle default-and-evaluated instead of
possible-but-optional: periodic distillation of raw episodes into higher-
level records, and (for personal brains) significance-weighted fading —
while plan/project brains keep today's binary, auditable behaviour.

**Research basis.** Report §3.3b/c: Generative Agents' reflection layer is
load-bearing; braind consolidation is offline/optional today. MemoryBank's
Ebbinghaus-style graded forgetting vs braind's binary windows — report's
position: graded for personal, binary for plan brains is a defensible split,
and it is a *policy* decision the owner must ratify, not an engineering
default (see Open Questions in §6).

**Precondition (owner decision, blocking):** ratify (a) which brain classes
get graded forgetting, (b) whether consolidation runs in-daemon (new LLM
dependency — see M6's model question) or stays an offline job, (c) the
retention floor nothing may fade below (e.g. `decision`/`fact` kinds with
evidence are never auto-forgotten). Do not start code before this is recorded.
**RATIFIED 2026-12-11 (§6 Disposition): (a) no brain class gets graded
forgetting — forgetting is OFF uniformly; (b) consolidation stays
offline/explicit, no scheduler built; (c) moot — nothing fades, so cited/
ledger-referenced records are trivially safe.**

**Scope — in:** consolidation job that writes *new* derived records citing
their sources via `record` evidence (existing citation machinery — the
navigation fixture's summary layer is the working prototype); forgetting as
window/significance policy evaluated at `think` (selection, never deletion —
tombstones stay the only destructive act, and they stay explicit).
**Out:** mutating or deleting source records during consolidation; any
forgetting that applies to evidence-cited or ledger-referenced records.

**Tests (Daemon/integration, Memory-behaviour eval, Failure/chaos):**
- Consolidation cites every source; following any citation reaches the raw
  record (reuse citation-resolution tests); a consolidated record that cites
  a since-forgotten source is labelled, not silently dangling.
- Forgetting suite: graded policy fades low-significance episodes before
  high-significance ones (constructed fixture with known ordering); binary
  policy brains byte-identical to pre-M10 behaviour.
- Safety: forgetting never removes the last current version of a cited
  fact (adversarial fixture: cite it, then run the policy, then think).
- Chaos: consolidation killed mid-run leaves no partial derived record
  visible (write is atomic at record granularity or rolled back).
- Long-run simulation: replay a synthetic multi-week learn stream; report
  storage growth and retrieval quality (M9 suite) with/without the policies.

**Acceptance:** M9 suite non-regressing with policies on; consolidation
produces a measured improvement (or documented null result) on multi-session
queries; zero safety-test violations. Independent re-run (§3.4.5).
**Rollback:** policies are flags per brain class; derived records are
ordinary records and can be forgotten explicitly.

---

### M11 — Markdown round-trip & optional local extraction

**Objective.** Reduce adoption friction without touching the retrieval core:
human-editable Markdown import/export, and an optional, local, off-by-default
extraction pass that proposes records for agent/owner approval.

**Research basis.** Report §3.4: Basic Memory wins on plain-Markdown
portability; Mem0/Cognee win on automatic extraction; braind authoring is
agent-manual today. The constraint from the report: neither feature may
compromise the "agent-authored, evidence-typed" core — extraction *proposes*,
it never silently learns.

**Scope — in:**
1. Export: brain (or brain subset by topic/window) → Markdown files with
   frontmatter preserving kind/topics/evidence pointers; Import: the inverse,
   through the normal `learn` path (standards checks, evidence resolution,
   chunking all apply — no side door into storage).
2. Extraction (off by default, local model only, model+revision recorded):
   given a document/session transcript, emit *candidate* records in the same
   shape a `learn` call takes; a human/agent must invoke `learn` to persist.
   Candidates carry `needs_evidence` until grounded (§8.4 standards unchanged).

**Scope — out:** two-way live sync with an editor (round-trip is
export/edit/import, with conflicts refused loudly on changed-since-export
hashes); cloud extraction APIs; auto-learning without approval.

**Tests (Daemon/integration, Unit, Failure/chaos):**
- Round-trip property: export → import into a fresh brain → `think` answers
  the fixture queries equivalently (compare envelope refs modulo new entity
  ids); export → edit one file → import updates exactly that record
  (shadow chain shows it).
- Conflict: import of a file whose source changed since export refuses with
  the conflicting ref named; never last-write-wins silently.
- Standards: imported record missing required evidence is flagged
  `needs_evidence` (or refused under `strict`), identical to a direct learn.
- Extraction: golden-input test (fixed document → candidate set contains the
  seeded facts, contains no persisted records — assert the brain is empty
  until an explicit learn); extraction with the model unavailable degrades to
  a loud refusal, not an empty success.
- Negative/security: Markdown carrying pointer-like text cannot forge
  citations — imported evidence must re-resolve (§8.4) or be flagged.

**Acceptance:** round-trip fixture green; extraction precision/recall on its
golden set published (it is a proposal tool — precision matters more than
recall; pre-register the floor). **Rollback:** features are additive verbs/
flags; exported files are plain data with no daemon dependency.

---

### M12 — Public eval suite & token-audit publication

**Objective.** Publish the numbers that let anyone — including the next
research pass — verify braind's claims without reading its code.

**Research basis.** Report §5: braind has no counterpart to Mem0's published
"score at ~N tokens" claim. Recommended set maps to LongMemEval's five
abilities: extraction, multi-session, temporal, knowledge-updates, abstention.

**Scope — in (a docs + evals deliverable, minimal new runtime code):**
1. A reproducible public suite: LoCoMo or LongMemEval-S subset (state which,
   and the licence/attribution) runnable from `crates/brain-evals`, reported
   as accuracy **and** tokens-per-answer — where tokens-per-answer includes
   the M2-reduced schema cost amortised per session plus per-call payload
   (M1 accounting makes this number honest; that is why M12 depends on M0–M3).
2. The M9 memory-behaviour suite results (knowledge-update, abstention,
   temporal) at their frozen fixtures.
3. Retrieval separation table: Recall@k and MRR/nDCG reported separately,
   split by conflict status (current vs shadowed) and turn distance.
4. The `tools/list` audit table (per tool, total) from M0 tooling at its
   final post-M2 state.
5. A results document (`evals/PUBLISHED.md` or docs equivalent) stating for
   every number: command, fixture/corpus id, model id+revision, machine
   class, date, and the known caveats (hash-vs-candle, synthetic-vs-real).

**Tests:** the suite itself *is* the test; additionally — a clean-checkout
reproduction run by a second person/agent from the published commands only,
with any undocumented step treated as a defect in this milestone.
**Acceptance:** all five artifacts published and reproduced independently.
**Rollback:** none needed (publication only); corrections are issued as dated
errata, never silent edits to published numbers.

---

## 5. Suggested execution order (one pass through the graph)

1. **M0** — everything else is sized by it. *(Unblocks the programme.)*
2. **M1 → M3** — token-accounting correctness, then payload (M3's savings are
   only provable under M1's counting). **M2** in parallel with M1/M3 (different
   surface: schema vs envelope; one owner each to avoid snapshot conflicts).
3. **M4 → M5 → M7** — retrieval quality chain; M6 only on M5's evidence.
4. **M8** — in parallel with the retrieval chain once M0 perf baselines exist
   (disjoint code: `Reranker`/index vs `embed_text`/fusion), but land it
   *after* M5 so scale tests run the final candidate pipeline.
5. **M9 → M10** — temporal model, then lifecycle (M10 blocked on its owner
   decision; start that conversation during M9).
6. **M11** — any time after M3 by a separate owner; do not let it jump the
   queue.
7. **M12** — last; publishes M0–M10's numbers.

Per-milestone checklist (copy into each PR):

- [ ] Baseline measured and recorded (§3.4.1) before the change
- [ ] Flag/default-flip separated where required (§3.5)
- [ ] Gate set green (§3.1): fmt, clippy, full tests, eval fixtures
- [ ] New tests at every required layer (§3.2) incl. negative cases
- [ ] Token/perf/retrieval deltas reported as distributions (§3.4.3)
- [ ] Migration + downgrade test if persisted state changed (§3.5)
- [ ] Evidence note written (§3.7); durable findings learned to `braind`
- [ ] This document updated (milestone marked landed, numbers linked)

---

## 6. Open questions the research left for the owner

These block or shape specific milestones; they are decisions, not research
gaps, and each milestone above refuses to guess them silently.

1. **Measured schema total** (M0 answers this) — then: what total justifies
   M2's deferred-loading sub-step 3, given its client-compatibility cost?
2. **Scale ceiling** (M0/M8): at what chunk count does MaxSim latency become
   user-visible on target hardware, and is the 50k IVF threshold right?
3. **Forgetting policy split** (blocks M10): graded significance for personal
   brains while plan brains stay binary — ratified, or uniform?
   **ANSWERED 2026-12-11 (see Disposition below): uniform — forgetting OFF
   for all brain classes.**
4. **Temporal ceiling** (shapes M9): derived record-level validity, or is
   edge-level (Graphiti-style) validity in scope?
5. **Headline claim** (shapes M12): which LongMemEval ability does braind
   lead with — knowledge updates, abstention, or multi-session reasoning?
6. **Generation model** (gates M6, shapes M10): if contextual generation or
   in-daemon consolidation is wanted, which local model, and what write-time
   cost ceiling is acceptable?
   **ANSWERED for M10 2026-12-11 (see Disposition below): consolidation,
   if ever scheduled, stays offline/explicit; no in-daemon scheduler is
   built in this stage.**

### Disposition — owner decision 2026-12-11 (M10)

Owner directive: *"let's not forget information as time goes on (turn
that off)"*. Ratified policy, recorded 2026-12-11:

- **Q3 answered: forgetting OFF for all brain classes.** No time-based
  forgetting/fading anywhere — no graded MemoryBank-style decay and no
  window-driven fading of knowledge, as a default or as an opt-in
  daemon behaviour. The graded retention-scoring path has been removed
  from `crates/brain-core/src/lifecycle.rs` (`evaluate_forgetting` now
  returns no fades for time/age/significance reasons, structurally —
  there is no flag to flip silently), and per-kind passive confidence
  decay is `None` for every kind in `Kind::semantics`.
- **Explicit acts stay.** Tombstones via the `forget` verb (an explicit
  owner/agent act), shadow supersession, and attach-time retrieval
  windows remain. Retrieval windows are retrieval scoping only: they
  must not delete or fade stored knowledge.
- **Q6 (for M10): consolidation stays offline/explicit.** If
  consolidation is ever scheduled, it remains an offline, explicit,
  non-destructive helper (`plan_consolidation` cites every source and
  never deletes sources). **No scheduler is built in this stage** —
  that is explicitly left unbuilt.
- Hard safety properties already tested (cited/ledger-referenced
  records never fade) remain trivially true under the invariant.

---

*Companion documents: [DESIGN-v1.md](/home/czakian/code/braind/docs/DESIGN-v1.md) (the contract this
plan must not break), [evals/README.md](/home/czakian/code/braind/evals/README.md) (current baselines
and gate semantics), [docs/research/fragmentation.md](/home/czakian/code/braind/docs/research/fragmentation.md)
(chunking evidence — read its UNVERIFIED header before citing it).*

**Owner decision (2026-12-17, M1 normative bound):** the F5 real-tokenizer
contract measured real-minus-charged overhead up to +217/envelope
(navigation), +181 (routing), +100 (CJK+JSON), refuting the 140 charge as
the normative bound. Decision: recalibrate `ENVELOPE_OVERHEAD_TOKENS`
140 -> 224 (worst measured class + margin) rather than amend the contract
bound downward; the contract test's 185/envelope + 40/page drift pin stays
as the regression guard. Recorded here per review gemini-20261211-173626-2c86.

**Correction (2026-12-31):** the measured figures are drift above a charge
that already included 140, so raising the charge to 224 leaves residuals of
about +133 (navigation), +97 (routing) and +16 (CJK+JSON) per envelope. The
M1 bound `real <= budget + ENVELOPE_OVERHEAD_TOKENS` remains the normative
one and is not met by a multi-envelope page of the routing class. The
contract test's drift pin is now `325 - ENVELOPE_OVERHEAD_TOKENS` per
envelope (101 at 224) + 40/page. The figures at 224 are derived, not
measured: re-run `cargo test -p brain-evals --test real_tokenizer_contract
-- --ignored --nocapture` with the pinned tokenizer to confirm them.
