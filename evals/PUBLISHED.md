# braind published eval results (M12)

Date: 2026-12-11. Machine class: x86_64 Linux, Intel i9-14900KF,
32 cores, 30 GiB RAM (same host class as the M0/M7 baselines).
Every number below states its command, fixture, and embedder.
Corrections are dated errata at the bottom of this file — published
numbers are never silently edited.

## Dataset decision (read first)

The plan asked for a LoCoMo or LongMemEval-S subset. **Neither external
dataset is published here.** No copy is vendored in this repository,
and redistributing either dataset's items would need its own licence
review. Instead the public suite (`fixtures/public/cases.jsonl`) is
**braind-authored synthetic data**, written for this repository
(MIT OR Apache-2.0, the workspace licence), with cases *mapped to*
LongMemEval's five abilities: information extraction, multi-session
reasoning, temporal reasoning, knowledge updates, and abstention.
It measures braind's deterministic memory behaviours; it is not a
LoCoMo/LongMemEval score and must not be cited as one. Wiring a real
LongMemEval-S subset (its own licence/attribution, download not
checked in) remains follow-up work.

## 1. Public memory-behaviour suite — accuracy and tokens-per-answer

Command:

```bash
cargo run -q -p brain-evals -- --fixtures --gate 0.746 --nav-gate 1.0 --route-gate 0.916
```

Fixture: `crates/brain-evals/fixtures/public/cases.jsonl`,
SHA-256 `d43915497aa7fc9d49a4850ea6f41d84387a1c00fa43e5e588d2fb492a3f7cce`
(13 cases). Embedder: `HashEmbedder(dim=64)` (deterministic floor —
see Caveats). Checked-in result: `evals/results/public-m12.json`
(assembled from that run's `evals/results/latest.json` plus the §4 token-audit output; assembly commands in `evals/results/M12-EVIDENCE.md`, machine-local tokenizer paths stripped).

| Ability | Cases | Accuracy |
|---|---|---|
| extraction | 3 | 1.000 |
| multi_session | 2 | 1.000 |
| knowledge_update | 3 | 1.000 |
| temporal | 2 | 1.000 |
| abstention | 3 | 1.000 |
| **all** | **13** | **1.000** |

Pre-registered gate: 1.000 (deterministic behaviours, as in M9).
The suite runs through the real daemon (`suites::public` in
`crates/brain-evals/src/suites.rs`), gated in `main.rs` alongside the
existing suites. All cases run with `BRAIND_ABSTENTION=on` (the M9 flag, restored
after the suite); answer cases additionally assert that no
abstention signal fires on a live answer.

**Tokens-per-answer.** Payload = sum of the M1-accounted envelope
`cost` of every `think` page issued to answer the case (temporal
cases issue three checked pages: current-time old query, as-of,
and current-new). Mean payload over the 13 cases: **354.0 accounted
tokens**. Schema cost
is the fresh `tools/list` audit below (secondary/GPT-2 count is the
LLM-facing one). Tokens-per-answer for a session answering N
questions = `5151 / N + 354.0`:

| Answers per session N | Schema share | + payload | Tokens/answer |
|---|---|---|---|
| 1 | 5151.0 | 354.0 | 5505.0 |
| 10 | 515.1 | 354.0 | 869.1 |
| 20 | 257.6 | 354.0 | 611.5 |
| 100 | 51.5 | 354.0 | 405.5 |

The N=20 row is an illustrative amortisation, not a measured session
length; the formula is the published claim, pick your own N.

## 2. M9 memory-behaviour suite (frozen temporal fixture)

Same command as §1. Fixture:
`crates/brain-evals/fixtures/temporal/cases.jsonl`, SHA-256
`b1b963527a474c744bf7378051bcfd08c91cdf48a061998c9ee71bfbb5d77397`
(8 cases, HashEmbedder).

| Suite | Rate | Gate |
|---|---|---|
| knowledge_update | 1.000 | 1.0 |
| abstention | 1.000 | 1.0 |
| temporal | 1.000 | 1.0 |

## 3. Retrieval, separated by conflict status and turn distance

From the §1 public run (same command/fixture/embedder). "Answer
cases" are extraction, multi-session, and knowledge-update cases;
abstention and temporal cases have no single relevant answer to rank
(temporal correctness is judged on the as-of page), so their
Recall/MRR/nDCG cells are null in `public-m12.json`, shown as —.
nDCG here is binary-relevance: one relevant record per
extraction/knowledge-update case, two for multi-session cases
(both markers required); a missed marker scores 0 in every
metric — it is never dropped from the denominator.

By conflict status (the target version's state at query time):

| Conflict | Cases | Accuracy | R@5 | R@10 | MRR | nDCG@10 | Mean payload |
|---|---|---|---|---|---|---|---|
| current | 5 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 348.0 |
| shadowed | 6 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 442.7 |
| tombstoned | 2 | 1.000 | — | — | — | — | 103.0 |

The shadowed R@5/R@10/MRR/nDCG rows cover the 3 knowledge-update
answer cases only; the other 3 shadowed cases are temporal (2) and
abstention (1), counted in Accuracy.

By turn distance (intervening records learned after the target,
before the query — by construction in the fixture):

| Turn distance | Cases | Accuracy | R@5 | R@10 | MRR | nDCG@10 | Mean payload |
|---|---|---|---|---|---|---|---|
| 0 | 5 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 141.6 |
| 1-2 | 4 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 434.8 |
| 3+ | 4 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 538.8 |

Payload grows with turn distance because more intervening records
enter the candidate page — that is the measured effect, at these
tiny corpus sizes (≤8 records per case) it says nothing about
ranking quality at scale.

Seed-corpus retrieval (for context, same run): Recall@5 0.670,
Recall@10 0.861, MRR 0.829, nDCG@10 0.7655 on
`crates/brain-evals/fixtures/evals/queries.jsonl` (36 queries,
SHA-256 `4a4b24ea3d4f1e0ace0c469caea89f89d6f55a53bb07b07ef0b977c92744950f`),
HashEmbedder. Navigation `navigated` 1.000 (14 queries), routing
`routed` 0.9167 (12 queries) — fixtures under
`crates/brain-evals/fixtures/{navigation,routing}/`.

## 4. tools/list audit (final post-M2 state, fresh)

Command:

```bash
cargo run -q -p brain-evals --bin token-audit -- schema --out <path>
```

Tokenizers: primary BAAI/bge-m3 XLM-R @
`5617a9f61b028005a4858fdac845db406aefb181` (tokenizer file SHA-256
`21106b6d7dab2952c1d496fb21d5dc9db75c28ed361a05f5020bbba27810dd08`);
secondary openai-community/gpt2 @ `main`, snapshot
`607a30d783dfa663caf39e06633721c8d4cfcd7e` (tokenizer file SHA-256
`8414cab924d8b9b33013f0d221c5862f365ee9be39c5c2bfae8a9e970478a6`),
the LLM-facing cross-check. Content tokens only. The gated suites'
embedder is `braind/hash-embed@v1` (`HashEmbedder(dim=64)`).

| Tool | Primary | Secondary |
|---|---|---|
| attach | 915 | 531 |
| detach | 123 | 63 |
| discover | 314 | 177 |
| delete | 145 | 74 |
| think | 1378 | 755 |
| learn | 1180 | 619 |
| relearn | 1192 | 632 |
| forget | 171 | 87 |
| plan | 1347 | 737 |
| state | 1066 | 568 |
| query | 274 | 149 |
| bus | 1323 | 768 |
| **total (whole array)** | **9441** | **5151** |

Vs the M0 baseline (12335 primary / 7648 secondary): −23.5% /
−32.6%. The §1 tokens-per-answer table uses the secondary total.
Per-tool entries need not sum to the array total (tokenisation
across serialisation boundaries): primary sums to 9428 vs the
9441 array total; secondary sums to 5160 vs 5151.

## 5. Reproduction (from these commands only)

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets
cargo test --workspace
cargo run -q -p brain-evals -- --fixtures --gate 0.746 --nav-gate 1.0 --route-gate 0.916
cargo run -q -p brain-evals --bin token-audit -- schema --out /tmp/schema.json
```

Expected: the eval command exits 0, prints `public 1.000` and
`gate passed: public 1.0000 >= 1.0000`, and writes
`evals/results/latest.json` whose `public`, `temporal`, aggregate,
navigation, and routing values match §§1–3 (the hash path is
deterministic). `cargo test --workspace` must be run from a
non-`muse` shell: one `hook_stop` test asserts silence when no
muse ancestor exists and therefore fails from inside a muse
session (see `crates/braind/tests/hook_stop.rs`).

## Caveats

- **Hash vs candle.** All gated numbers are the deterministic
  `HashEmbedder(dim=64)` floor. Recorded candle runs (BAAI/bge-m3 @
  `5617a9f…` + ColBERT `answerdotai/answerai-colbert-small-v1` @
  `c72aa89…`) exist in M0 (`evals/results/perf-candle.json`) and M7
  (`evals/results/ablation-candle.json`); M4, M5, and this public
  suite have **no candle arm** (their evidence notes record the
  candle arm as not run). Do not read §1/§3 as real-model accuracy.
- **Synthetic vs real.** The public and temporal fixtures are
  hand-authored synthetic cases with distinctive-token markers —
  they prove the deterministic behaviours (update, abstention,
  point-in-time, separation accounting), not paraphrase retrieval.
- **Token units.** Schema tokens are real-tokenizer counts; payload
  tokens are braind's M1 accounted costs (correction-factor
  accounting, design (b) — residual error published in
  `evals/results/M1-EVIDENCE.md`). They are added in §1 as the
  honest available approximation, not as identical units.
- **Clippy gate.** §3.1 asks for a clean clippy; this checkout has
  pre-existing warnings in non-M12 crates (brain-embed/brain-search
  must_use/type_complexity/chunks_exact, braind unused,
  daemon.rs cloned_ref_to_slice_refs) — zero in the M12 files, and
  not fixed here as unrelated scope.
- **Empty-page payload.** A tombstoned case with an empty result
  page records 0 payload tokens (`page_cost` sums envelope costs;
  the abstention/coverage JSON itself is uncharged), so
  tokens-per-answer slightly under-counts abstention answers.
- **Scale.** Public cases run on ≤8-record brains. Latency and
  payload at 10k/50k chunks are the M0/M8 perf baselines, not this
  suite.

## Errata

(none yet — dated entries will be appended here, never edited in
place.)
