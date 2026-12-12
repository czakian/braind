# M0 evidence note — Baseline & measurement harness

Milestone: M0 (docs/IMPROVEMENT-MILESTONES.md §4), §3.7 recording.
Date: 2026-12-11. Machine: Linux x86_64, 32 hardware threads.
Every number below is copied from the checked-in JSON baselines,
which the documented commands regenerate. Zero runtime behaviour
change: the diff is audit/bench tooling, one snapshot contract test,
fixtures, baselines, and this note.

## Commands (second-runner reproduction, from the workspace root)

```bash
cargo run -q -p brain-evals --bin token-audit -- schema          --out evals/results/schema-tokens.json
cargo run -q -p brain-evals --bin token-audit -- tokenizer-error --out evals/results/tokenizer-error.json
cargo run -q -p brain-evals --bin token-audit -- envelope-cost   --out evals/results/envelope-cost.json
cargo run -q --release -p brain-evals --bin token-audit -- perf            --out evals/results/perf-baseline.json
cargo test  -p braind --test tools_list_snapshot
cargo run -q -p brain-evals -- --fixtures --gate 0.746 --nav-gate 1.0 --route-gate 0.916
cargo run -q -p brain-evals   # live-corpus freeze, report only
```

Tokenizers (content tokens only, `add_special_tokens=false`; file
SHA-256 recorded inside each JSON): primary BAAI/bge-m3 XLM-R
tokenizer.json @ 5617a9f61b028005a4858fdac845db406aefb181 (the pinned
revision candle loads, crates/brain-embed/src/candle_embed.rs:29-30;
file sha256 21106b6d7dab2952c1d496fb21d5dc9db75c28ed361a05f5020bbba27810dd08),
cross-check openai-community/gpt2 BPE tokenizer.json @ main.

## 1. Schema tokens (tools/list, 12 tools)

Total tools/list array, compact-serialised (31,918 chars):
**12,335 primary (XLM-R) / 7,648 secondary (GPT-2 BPE) / 7,980
est_tokens**. Tokenizer spread vs secondary: 0.613 — XLM-R
SentencePiece prices JSON schema text far higher than a BPE LLM
tokenizer; M2 must budget against an LLM-side count (secondary),
not the embedder's. Both totals fall inside the research report's
extrapolated 6.6k–16.8k band, so §1.2/§4 estimates in
IMPROVEMENT-MILESTONES.md need no correction.

Per-tool (primary / secondary): bus 1975/1335, plan 1649/984,
think 1647/991, learn 1626/1020, relearn 1555/966, attach 1315/855,
state 1207/691, discover 477/314, query 396/247, forget 190/104,
delete 162/87, detach 123/63.

## 2. Tokenizer error (est_tokens = chars/4 vs real; ratio real/est)

Frozen samples: crates/brain-evals/fixtures/tokenizer-samples.json
(11 samples, 5 classes). Primary (XLM-R) mean / p95 / worst:

| class | n | mean | p95 | worst |
|---|---|---|---|---|
| english_prose | 3 | 0.979 | 1.034 | 1.034 |
| rust_code | 2 | 1.474 | 1.596 | 1.596 |
| json_view | 2 | 1.789 | 1.891 | 1.891 |
| cjk | 2 | 2.492 | 2.833 | 2.833 |
| urls | 2 | 1.668 | 1.778 | 1.778 |
| overall | 11 | 1.617 | 2.833 | 2.833 |

Reading for M1: chars/4 is accurate for English prose (±4%) and
under-counts everything else — code ~1.5×, stringified view JSON
~1.8×, CJK ~2.5× (worst 2.83×). A 4096-est-token page of CJK/JSON
can therefore carry ~2.5x the intended real tokens. Secondary
(GPT-2) means: prose 0.820, rust 1.728, json 1.134, cjk 7.278,
urls 1.639 — the CJK factor is tokenizer-dependent and far worse
under byte-level BPE; M1's bound must name its tokenizer.

## 3. Per-envelope echo cost (routing fixture, real daemon)

12 routing queries, 93 envelopes (43 chunk / 25 row / 25 view),
14,053 charged est-tokens total. Shares of charged cost: excerpt
4,536 (32.3%), view query+result echo 3,019 (21.5%), leads 0
(0.0% — the routing fixture's envelopes carry no leads), repeated
ref/brain/follow.ref field values 1,721 (12.2%, inside the flat
60-token overhead today). M3's addressable echo share on this
fixture is therefore ~21.5% of charged cost (view echo) plus the
repeated-pointer fields M3 can dedupe.

## 4. Perf baseline (seeded synthetic, HashEmbedder dim=64)

> Retrospective correction (Gemini M0 review gemini-20261211-172109-4250):
> the checked-in `perf-baseline.json` / `perf-candle.json` below were
> captured in an unoptimized **debug** profile (the original command
> omitted `--release` and the JSON recorded no profile). Their absolute
> latencies and MaxSim shares are therefore **not** a release latency
> ceiling; release numbers are recorded in M8's `perf-m8.json`
> (50k think p95 31.8 ms, MaxSim share ~0.02). The harness now records
> `"profile"` and warns on debug builds. The frozen debug files are
> left intact as the historical M0 record; re-capture in `--release`
> is an owner decision (see review unresolved list).

Corpus generated on demand in a tempdir (xorshift64*, seed 42,
48-word chunks), never committed; deleted after each run.

| chunks | think p50 | p95 | p99 | MaxSim p50 (100 cand.) | MaxSim share | peak RSS |
|---|---|---|---|---|---|---|
| 1k | 40.7 ms | 53.1 ms | 54.0 ms | 27.7 ms | 0.65 | 237 MB |
| 10k | 63.0 ms | 70.3 ms | 74.5 ms | 27.2 ms | 0.42 | 318 MB |
| 50k | 142.4 ms | 171.8 ms | 181.4 ms | 22.5 ms | 0.16 | 387 MB |

Bytes/chunk: dense f32 256 B stored; ColBERT f16 blob 6,400 B
average (hash matrices: ~50 tokens x 64 dims x 2 B — the real
96-dim ColBERT at 300-token chunks is the ~57 KB figure in §3.6;
synthetic chunks here are 48 words). Lance dir total ~7,021-7,315
B/chunk at 10k-50k. MaxSim share falls as the brute-force dense
scan grows: at 50k the scan, not MaxSim, dominates — the M8
ceiling is the flat scan first, MaxSim second, on hash geometry.
Peak RSS is a process-lifetime high-water mark (VmHWM).

Recorded candle run (perf-candle.json; `token-audit perf --candle
--sizes 200`, build with `--features candle-perf`, CPU): BAAI/bge-m3
@ 5617a9f61b028005a4858fdac845db406aefb181 (dim 1024) +
answerdotai/answerai-colbert-small-v1 @ c72aa89bc61afdd85373643f3a1a75b2aad6e0fe.
200 chunks: build (embed+encode+store) 1,567.6 s on CPU (~7.8
s/chunk — write-time cost is the candle constraint, not search),
think p50 2,016 ms / p95 2,572 ms (dominated by per-query model
encoding on CPU), MaxSim p50 82.7 ms over 100 candidates,
dense 4,096 B/chunk, ColBERT blob 13,460 B/chunk average
(~70 tokens x 96 dims x 2 B), Lance 19,582 B/chunk, peak RSS
2,873 MB with both models resident. The 2.3 GB model cache used
for the run was deleted afterwards (workspace hygiene); the
command above re-downloads it. Candle scale is 200 chunks, not
50k: CPU embedding cost makes a 50k candle corpus a multi-day
run — the 50k ceiling claim stays a hash-path measurement.

## 5. Frozen eval baselines (hash path)

Fixture gate run (this change, frozen fixtures): nDCG@10 0.7465
(gate 0.746 passed), navigated 1.0000 (gate 1.0 passed), routed
0.9167 (gate 0.916 passed). Fixture-mode aggregate: recall@5
0.640, recall@10 0.848, MRR 0.814, nDCG@10 0.746.

Live seed corpus (skills/ + personas/, report-only run):
recall@5 0.761, recall@10 0.913, MRR 0.850, nDCG@10 0.790. The
evals/README.md table (0.731 / 0.909 / 0.872 / 0.820, measured
2026-07-02) is stale against today's corpus; the numbers above
are the M0 freeze. README left untouched (M12 republication owns
it); this note is the recorded baseline.

## 6. Gates

| gate | result |
|---|---|
| cargo fmt --all --check | pass (after fmt on the new files) |
| cargo clippy --workspace --all-targets | exit 0; zero warnings in M0 files; pre-existing warnings in untouched crates (braind, brain-embed, brain-search, tests/daemon.rs:6538 verified identical in HEAD) — §3.1 "clean" not met on this checkout, pre-existing |
| cargo test --workspace | all suites pass except braind hook_stop `muse::no_muse_ancestor_is_silent`, which fails only because the suite is being run under a muse process (the test documents that assumption at hook_stop.rs:640); untouched by M0 |
| eval fixtures gate 0.746/1.0/0.916 | pass (0.7465 / 1.0000 / 0.9167) |
| schema audit determinism | two runs byte-identical (cmp clean) |
| snapshot tripwire | golden generated; test passes; appending one byte to the golden makes it fail, restoring makes it pass (verified) |

## Acceptance

Three baselines (schema tokens, tokenizer error, envelope cost)
plus the perf baseline are checked in under evals/results/ and
reproducible from the commands above. Rollback: delete the
tooling; no runtime state exists to roll back.
