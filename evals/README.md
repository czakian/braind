# braind retrieval evals (PLAN 2.10)

Methodology per the Chroma report (docs/research/fragmentation.md, source [2]/[5]):
graded relevance judgements over a hand-authored query set against the checked-in seed
corpus (`skills/` + `personas/`), scored with standard IR metrics so chunker and encoder
configs are directly comparable across runs.

## Running

```
cargo run -p brain-evals            # report only
cargo run -p brain-evals -- --gate 0.70   # exit 1 if nDCG@10 < 0.70
# the full gate (frozen fixtures; every suite):
cargo run -q -p brain-evals -- --fixtures --gate 0.746 --nav-gate 1.0 --route-gate 0.916
```

## Daemon suites (DESIGN-v1 §11, P5)

Two more suites run on frozen fixtures under `crates/brain-evals/fixtures/`
every time, driving the real daemon in-process through its wire verbs —
so citation resolution, projections and generated descriptors are what
is measured, exactly as an agent meets them:

- **navigation** (`fixtures/navigation/`): a seven-chapter manual learned
  as a `source`, a chapter-summary layer grounded by `record` evidence on
  chunk ranges, and a book summary grounded in the chapter summaries.
  Each detail question must land in the right chapter by the path an agent
  takes: the first book snippet in the top 5 sits in the gold chapter
  (`snippet`), its `context` view shows the detail (`context`), and its
  first backlink is that chapter's summary (`summary`). `navigated` (all
  three) is gated with `--nav-gate`.
- **routing** (`fixtures/routing/`): knowledge records, ledger items, a
  collection, a hand-written view and the generated descriptors in two
  brains. Each mixed question must be answered from the right plane: the
  top result is a record chunk (`knowledge`) or a row / view (`exact`),
  and the answer is in the top 3 — as an envelope, or in a view's live
  result. `routed` (both) is gated with `--route-gate`. Known miss: r06
  ("who owns the staging environment") — the hash geometry cannot bridge
  "owns" to the `owner` value; a paraphrase case for the real encoders.

Must be run from the **workspace root** (where `skills/` and `evals/` live). That is
the default when invoked via `cargo run -p brain-evals`.

Results are written to `evals/results/latest.json` (gitignored).

## Metrics

| Metric | Definition |
|--------|-----------|
| **recall@k** | Fraction of relevant docs (grade ≥ 1) appearing in top-k results |
| **MRR** | Mean reciprocal rank of first hit |
| **nDCG@10** | Normalised discounted cumulative gain, graded (grade 2 = directly answers, grade 1 = partially relevant), at k=10 |

Each metric is computed twice per query: **hash** (HashEmbedder dim=64, two-stage
think with MaxSim rerank) and **deg** (token-overlap `think_degraded`, no model).

## Baseline numbers — HashEmbedder (dim=64) vs degraded

Measured 2026-07-02 against 33 queries, 22 corpus documents (76 chunks).

| Path | recall@5 | recall@10 | MRR | nDCG@10 |
|------|----------|-----------|-----|---------|
| **hash** (HashEmbedder + MaxSim) | 0.731 | 0.909 | 0.872 | **0.820** |
| **degraded** (token-overlap only) | ~0.75 | ~0.88 | ~0.86 | ~0.80 |

The hash path is deterministic run-to-run. The degraded path jitters slightly
(nDCG@10 observed 0.78–0.81 across runs) because token-overlap scores tie often and
ties break on per-run record ULIDs — the values above are representative, not exact.
The hash embedder edges out token overlap on nDCG@10 and recall@10, confirming the
two-stage pipeline adds ranking lift even with hash geometry. Both columns are the
*before* baseline for the candle encoders; neither is the ceiling.

Notable weak spots on the hash path (kept deliberately — they are the paraphrase
cases the candle encoders exist to fix):
- **q001** "how do I capture something I just learned in a session" — no surface
  tokens shared with `learn`; first hit at rank 8 (MRR 0.125, nDCG@10 0.350).
- **q006** "manage brain attachment for a session" — `brains` lands at rank 3 and the
  grade-1 `dev` doc never surfaces (nDCG@10 0.380).
- **q015/q017/q018** — the four dev personas share heavy vocabulary; the grade-1
  sibling persona routinely falls outside the top 10 (recall@10 0.500).
- **q031** (grade-1-only flywheel query) — first relevant hit at rank 3; the hash
  geometry cannot bridge "fresh and trustworthy" to reground/prune wording.

## What these gates decide (DESIGN §14)

1. **Chunking policy** — recursive ~200–300 token / zero-overlap default vs alternatives.
2. **MaxSim kernel** — in-process NaiveMaxSim vs Lance-native (when `lance` feature lands).
3. **Encoder lift** — these numbers are the before-baseline; re-run after PLAN 2.2–2.3
   (candle bge-m3 dense + ColBERT) to measure the gain over the hash floor.
4. **Ranking stability** — new records must not displace high-utility incumbents.

Gates re-run automatically when the candle encoders (PLAN 2.2–2.3) land — the
`--gate` flag is wired into CI at that point.

## Query set

`evals/queries.jsonl` — 33 queries, one JSON object per line:

```json
{"id": "q001", "query": "...", "relevant": [{"doc": "<stem>", "grade": 2}, ...]}
```

`doc` is the corpus file stem (e.g. `learn` for `skills/learn.md`, `analyst` for
`personas/research/analyst.md`). Covers: exact-topic hits, paraphrases (minimal
shared keywords), multi-document queries (q030 spans all eight maintenance jobs),
and four queries with only grade-1 matches (q030–q033).
