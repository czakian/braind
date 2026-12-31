# braind retrieval evals (PLAN 2.10)

Methodology per the Chroma report (docs/research/fragmentation.md, source [2]/[5]):
graded relevance judgements over a hand-authored query set against the checked-in seed
corpus (`skills/` + `personas/`), scored with standard IR metrics so chunker and encoder
configs are directly comparable across runs. `crates/brain-evals` publishes the corpus
into a temporary partition and searches it with the daemon's `think`.

## The gate

```
cargo test --workspace
```

`crates/brain-evals/tests/cli_flags.rs` runs the evaluation over the frozen fixtures with
the floors below and fails when any of them is missed. The floors live in that test.

| Gate | Flag | Floor |
|------|------|-------|
| nDCG@10, graded queries | `--gate` | 0.746 |
| navigated rate | `--nav-gate` | 1.0 |
| routed rate | `--route-gate` | 0.916 |
| decision and triage pass rate | `--decide-gate` | 0.90 |
| knowledge_update, abstention, temporal, lifecycle, portability, public | always on | 1.0 |

The same run by hand, with its tables:

```
cargo run -q -p brain-evals -- --fixtures --gate 0.746 --nav-gate 1.0 --route-gate 0.916 --decide-gate 0.90
```

## Running

```
cargo run -p brain-evals                      # live corpus, report only
cargo run -p brain-evals -- --gate 0.70       # exit 1 if nDCG@10 < 0.70
cargo run -p brain-evals -- --fixtures        # frozen corpus and queries
cargo run -p brain-evals -- --out /tmp/e.json # write the result file elsewhere
```

Run from the **workspace root** (the nearest ancestor holding `skills/` and `evals/`),
which is where `cargo run -p brain-evals` puts it. The result file is
`evals/results/latest.json` (gitignored) unless `--out` names another path. It is written
before the gates are applied, so a failing run still leaves its figures behind.

## Metrics

| Metric | Definition |
|--------|-----------|
| **recall@k** | Fraction of relevant docs (grade ≥ 1) appearing in the top k results |
| **MRR** | Reciprocal rank of the first relevant result on the page, averaged over queries |
| **nDCG@10** | Normalised discounted cumulative gain, graded (grade 2 = directly answers, grade 1 = partially relevant), at k=10 |

Ranking metrics are measured at depth k: each query asks for 10 results with an explicit
budget of 1,000,000 tokens, so a relevant document is missed because of its rank and not
because the page ran out of tokens. Every query row records `returned` (results on the
page) and `truncated` (more matched than the page holds; with fewer than 10 returned, the
budget or the candidate pool cut it).

The **agent view** (`aggregate.agent_view`, rows in `agent_view_per_query`) is a separate
figure: the same queries asking for 10 results and naming no budget, so the page is cut by
the default budget, which `think` derives from `n`. It equals the depth-k figure unless
results are large enough to overflow that budget. It is not gated.

The embedder is `HashEmbedder` (dim=64): deterministic and model-free. It is a regression
floor for the retrieval code, not a measurement of the production encoders. Its two legs
are the reverse of production: hashed tokens make MaxSim an exact-token match, the strong
leg here, while its pooled dense vector is mostly cross-talk between unrelated tokens
(dense score alone: nDCG@10 0.458). It has no measured share of the relevance weight, so
these runs rank on the rerank and the priors, and no blend weight is chosen on them.

## Baseline — frozen fixtures, HashEmbedder, 2026-12-31

36 queries over 26 corpus documents:

| Figure | recall@5 | recall@10 | MRR | nDCG@10 |
|--------|----------|-----------|-----|---------|
| depth k (gated) | 0.628 | 0.785 | 0.840 | 0.746 |
| agent view | 0.628 | 0.785 | 0.840 | 0.746 |

Suites in the same run: navigated 1.000 (14 queries), routed 0.917 (12 queries), decision
and triage 28/28, knowledge_update / abstention / temporal 1.000 (8 cases), lifecycle and
portability 1.000, public 1.000 (13 cases).

Weak spots on the hash path (kept deliberately — they are the paraphrase cases the
production encoders exist to fix):

- **q033** "when should an agent write back to memory instead of just searching": no
  relevant result in the top 10.
- **q001** "how do I capture something I just learned in a session": few surface tokens
  shared with `learn`; first relevant result at rank 9 (nDCG@10 0.114).
- **q031** (grade-1-only flywheel query): first relevant result at rank 8 (recall@10
  0.250); the hash geometry cannot bridge "fresh and trustworthy" to reground/prune
  wording.
- **q006** "manage brain attachment for a session": first relevant result at rank 6
  (recall@10 0.500, nDCG@10 0.271).

## Daemon suites (DESIGN-v1 §11, P5)

These run on frozen fixtures under `crates/brain-evals/fixtures/` on every default run
(with or without `--fixtures`), driving the real daemon in-process through its wire verbs —
so citation resolution, projections and generated descriptors are what is measured,
exactly as an agent meets them:

- **navigation** (`fixtures/navigation/`): a seven-chapter manual learned as a `source`, a
  chapter-summary layer grounded by `record` evidence on chunk ranges, and a book summary
  grounded in the chapter summaries. Each detail question must land in the right chapter by
  the path an agent takes: the first book snippet in the top 5 sits in the gold chapter
  (`snippet`), its `context` view shows the detail (`context`), and its first backlink is
  that chapter's summary (`summary`). `navigated` (all three) is gated with `--nav-gate`.
- **routing** (`fixtures/routing/`): knowledge records, ledger items, a collection, a
  hand-written view and the generated descriptors in two brains. Each mixed question must be
  answered from the right plane: the top result is a record chunk (`knowledge`) or a row /
  view (`exact`), and the answer is in the top 3 — as an envelope, or in a view's live
  result. `routed` (both) is gated with `--route-gate`. Known miss: r06 ("who owns the
  staging environment") — the hash geometry cannot bridge "owns" to the `owner` value; a
  paraphrase case for the real encoders.
- **temporal**, **lifecycle**, **portability** (`fixtures/temporal/`, `lifecycle/`,
  `portability/`): knowledge updates, abstention and as-of answers; forgetting selection and
  consolidation drafts; markdown round-trip and extraction.
- **public** (`fixtures/public/`): the cases published in `PUBLISHED.md`. Each case's brain
  also holds at least 20 topically similar distractors (`distractors.jsonl`), and a ranked
  answer must come first (a two-part answer: in the top two).

## Ablation and encoder modes

`--ablate`, `--candle-ab` and `--candle-exact-probe` replace the default run. In them
`--gate` applies to the arm that ships (`full-blend`, `legacy-full` and `full`
respectively). `--nav-gate`, `--route-gate`, `--decide-gate`, `--live-decide` and
`--sparse` are refused: those modes run none of the suites, and their arms set the lexical
leg themselves. The `--candle` modes load the production encoders and are refused by a
binary built without the `candle-perf` feature; `--candle` requires `--ablate`.

Hash-embedder smoke run of the arm matrix (arms, pools and weights are wired; the numbers
do not choose anything):

```
cargo run -q -p brain-evals -- --fixtures --ablate --out /tmp/ablation.json
```

**Production encoders** (bge-m3 dense + ColBERT, weights under `~/.braind/models`):

```
cargo run --release -p brain-evals --features candle-perf -- \
  --fixtures --ablate --candle --out /tmp/ablation-candle.json
```

Without `--out`, an ablation overwrites the checked-in record
`evals/results/ablation.json` or `ablation-candle.json`.

The result file holds, per arm, Recall@5, Recall@10, MRR and nDCG@10, the same four per
query, and the arm's configuration. Arms are rows of data in
`crates/brain-evals/src/ablation.rs`. The ones ranking defaults are chosen between:

| Arm | Pool | Dense weight | Lexical | Breadcrumb |
|-----|------|--------------|---------|------------|
| `full-blend` (shipped) | 100 | shipped | off | off |
| `pool-25` | 25 | shipped | off | off |
| `pool-50` | 50 | shipped | off | off |
| `dense-0.00` | 100 | 0 | off | off |
| `dense-0.15` | 100 | 0.15 | off | off |
| `dense-0.30` | 100 | 0.30 | off | off |
| `dense-0.45` | 100 | 0.45 | off | off |
| `dense-0.60` | 100 | 0.60 | off | off |
| `breadcrumb` | 100 | shipped | off | on |
| `full-blend+sparse` | 100 | shipped | on | off |
| `dense-0.00+sparse` | 100 | 0 | on | off |
| `dense-0.30+sparse` | 100 | 0.30 | on | off |
| `pool-25+sparse` | 25 | shipped | on | off |
| `pool-25+sparse+breadcrumb` | 25 | shipped | on | on |
| `dense-0.15+pool-25+sparse` | 25 | 0.15 | on | off |
| `dense-0.15+pool-50+sparse` | 50 | 0.15 | on | off |

The dense weight is taken from the 0.70 the blend gives relevance (0.62 with the lexical
leg); MaxSim holds the rest. "Shipped" is the share of the run's dense model
(`brain_embed::dense_rank_share`): 0.30 for bge-m3, none for the hash embedder. A run
leaves out the arm that names its own shipped weight, since it would repeat `full-blend`.

Both runs also include the `dense-only`, `dense+maxsim` and `dense+sparse` baselines. The
hash run adds the `full-minus-*` prior leave-outs and a `W_MAXSIM` × pool grid; the
production run adds MaxSim weights 0.5 and 0.9 from that grid.

### Ranking defaults (production encoders, 2026-12-31)

The dense share of bge-m3 and the other defaults were chosen from
`evals/results/ablation-candle.json` (36 graded queries) and
`evals/results/candle-ab-m4m5.json` (16 exact-term queries):

| Arm | recall@5 | recall@10 | MRR | nDCG@10 |
|-----|----------|-----------|-----|---------|
| `dense-only` | 0.7396 | 0.8611 | 0.9097 | 0.8281 |
| `dense+maxsim` (rerank, no priors) | 0.6910 | 0.8125 | 0.9167 | 0.8164 |
| `dense-0.00` (rerank alone) | 0.6910 | 0.8125 | 0.9167 | 0.8169 |
| `dense-0.15` | 0.7326 | 0.8125 | 0.9491 | 0.8387 |
| `full-blend` (shipped, dense 0.30) | 0.7465 | 0.8542 | 0.9593 | 0.8555 |
| `dense-0.45` | 0.7326 | 0.8819 | 0.9454 | 0.8571 |
| `dense-0.60` | 0.7257 | 0.8611 | 0.9236 | 0.8314 |
| `pool-50` | 0.7465 | 0.8542 | 0.9593 | 0.8545 |
| `pool-25` | 0.7535 | 0.8472 | 0.9623 | 0.8529 |
| `full-blend+sparse` | 0.7326 | 0.8472 | 0.9167 | 0.8260 |
| `breadcrumb` | 0.7257 | 0.8472 | 0.9757 | 0.8625 |

- **Dense share 0.30.** Reranking alone ranked below the dense stage it reranks. The
  curve over the dense weight is smooth with a plateau from 0.30 to 0.45; 0.30 is its
  lower edge. Against the rerank alone 14 queries improve and 4 worsen (largest loss
  0.135 nDCG@10). The exact-term set, where the dense score alone is weakest (nDCG@10
  0.7408), is level: 0.9316 without the dense share, 0.9307 with it, one query's first
  hit moving from rank 1 to rank 2. The share is not raised further for that reason.
- **Pool 100.** Smaller pools are level or slightly lower.
- **Lexical leg off.** It lowers the graded set and raises the exact-term set (0.9560);
  `BRAIND_SPARSE` remains the opt-in.
- **Breadcrumb embedding off.** Level within the noise of 36 queries (two metrics up, two
  down), and switching it means re-embedding every brain.

Thirty-six queries over 26 documents is a small set: differences of a few thousandths
between neighbouring arms do not rank them.

## Token accounting check

`crates/brain-evals/tests/real_tokenizer_contract.rs` holds the real-tokenizer drift pin
and states the normative page bound. Its recount needs the pinned bge-m3 `tokenizer.json`
in the local cache and is ignored by default:

```
cargo test -p brain-evals --test real_tokenizer_contract -- --ignored --nocapture
```

## What these gates decide (DESIGN §14)

1. **Chunking policy** — recursive ~200–300 token / zero-overlap default vs alternatives.
2. **MaxSim kernel** — in-process NaiveMaxSim vs Lance-native (when `lance` feature lands).
3. **Encoder lift** — the hash figures are the floor the production encoders (candle bge-m3
   dense + ColBERT) are measured against.
4. **Ranking stability** — new records must not displace high-utility incumbents.

## Query sets

- `evals/queries.jsonl` — the live corpus: 26 queries.
- `crates/brain-evals/fixtures/evals/queries.jsonl` — the frozen set the gate runs: 36
  queries.
- `crates/brain-evals/fixtures/evals/exact-queries.jsonl` — 16 exact-term queries for the
  `--candle-exact` arms.

One JSON object per line:

```json
{"id": "q001", "query": "...", "relevant": [{"doc": "<stem>", "grade": 2}, ...]}
```

`doc` is the corpus file stem (e.g. `learn` for `skills/learn.md`, `analyst` for
`personas/research/analyst.md`). The queries cover exact-topic hits, paraphrases (minimal
shared keywords), multi-document queries and queries with only grade-1 matches.
