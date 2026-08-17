# braind

Composable knowledge partitions for coding agents. Agents **learn / think /
relearn / forget**; knowledge lives in brain partitions you attach, drop, or
sync as plain directories; every agent session is fresh and grounds itself
by search.

**The point is not storage — it is agentic search that compounds.**

## Status: v1 rebuild in progress

This tree is the stripped **v1 base**. The v0 architecture — a resident
per-host daemon with an HTTP MCP server, a bespoke journal WAL + snapshot
store, a maintenance scheduler, centroid/locus telemetry, and fork-based
dispatch orchestration — was retired after sustained use falsified its
premises. The complete v0 implementation is preserved at the
`v0-daemon-final` tag.

The v1 design (record forthcoming in `docs/`):

- **No resident process.** An in-process stdio MCP runtime per session;
  no daemon, no ports, no bearer tokens, no lifecycle management.
- **A brain partition = one directory**: `state.sqlite` (exact,
  enumerable operational state — plan ledgers, bug lists, the partition's
  own manifest) + `knowledge.lance` (records + dense vectors + ColBERT
  token matrices, time-windowed by predicate). Portable by copy,
  droppable by `rm`, attachable by selection.
- **A global `catalog.sqlite`** indexes the partitions; it is rebuildable
  by scanning — the partition directories are the only truth.
- **Knowledge is immutable-append**; corrections shadow (newest wins at
  read time), lifecycle is selection (pinned ∪ time window), and the one
  surviving maintenance job is optional offline distillation.
- **State is exact, knowledge is semantic.** SQL rows are never searched
  as knowledge; records are never state machines. Rows project a
  description embedding into the plan's vector space with a back-reference
  — the vector space finds, SQL answers.
- **Dispatch is a fresh session + search.** No context inheritance, no
  forks, no curated bases, no drift telemetry.

## What the base contains

| Area | State |
|---|---|
| Typed records: kinds-as-contracts, tiers, topics/tags, cross-brain dependency links, ranking metadata (`brain-core`) | ✅ |
| Structure-aware chunker (~300 tok, zero overlap, breadcrumbs) | ✅ |
| Encoders: **bge-m3 dense + answerai-colbert MaxSim on candle** (CUDA or CPU), pinned revisions; one geometry only (`brain-embed`, `--features candle[,cuda]`) | ✅ |
| Retrieval: two-stage think (dense → MaxSim → score blend), envelopes + token budgets + cursor paging, expand, focus reports | ✅ |
| Eval harness: graded query set over the seed corpora, nDCG/recall/MRR, `--gate` floor, frozen-fixture mode (`cargo run -p brain-evals`) | ✅ |
| Seed corpora: skill playbooks + starter personas (`skills/`, `personas/`) | ✅ |
| Claude Code plugin content: command stubs, braind-agent definition, dev-tooling hooks ([clients/claude-code/](clients/claude-code/)) | ✅ |
| Storage (SQLite + Lance), catalog, stdio MCP runtime, plan ledger | 🔜 v1 |

## Development

`cargo test --workspace` · `cargo clippy --workspace --all-targets` ·
candle: `cargo test -p brain-embed --features candle -- --ignored --test-threads=1`
(downloads ~2.3GB of models) · evals: `cargo run -p brain-evals`
(`-- --fixtures --gate 0.55` for the frozen retrieval floor) ·
crates: `brain-core` (record model + chunker), `brain-embed`
(encoders + retrieval), `brain-evals` (retrieval eval harness).

Research notes: [docs/research/fragmentation.md](docs/research/fragmentation.md).
The v0 design documents remain in [docs/](docs/) as source material for the
v1 design record and describe the retired architecture.
