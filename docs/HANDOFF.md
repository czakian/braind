# Handoff — braind v0 (design + all six phases implemented)

**Date:** 2026-07-02 · **Branch:** `claude/plan-migration-correct-repo-jdpowq` (PR against `main`)
**State:** 54 tests green, clippy clean, daemon smoke-tested live over HTTP.

## What happened this session

1. **Design migrated and fine-tuned.** The design doc came over from
   `czakian/the-llm-council#1` into [DESIGN.md](DESIGN.md) and grew through
   ~10 rounds of fine-tuning: vision statement; seeding protocol (§12.5,
   NotebookLM research flow + codebase archaeology); corpus utilities +
   auto-seed rounds; two-tier lifecycle + rubric-driven promotion (§12.7);
   ranking/lifecycle metadata; registry expansion + auto-create (§8.5);
   hooks (§10.1); nightly dream cycle (§12.6); information typing +
   taxonomy (§3.3, kinds-as-contracts + topics/tags graduation);
   cross-brain dependency links; progressive disclosure (§5.6); skills as
   toolbox records (§10); personas + the `/dev` command and the
   purpose/knowledge/role triad (§10.2); durability + index-freshness
   contracts (§4, §6). An adversarial pass closed five real holes
   (seed-tier erosion, dream missing silent sessions, unattended command
   execution, conversation content leaking into git exports, M2/M3
   dependency inversion). Every §14 question is now a decision or an
   eval gate.

2. **All six phases of [PLAN.md](PLAN.md) executed.** Commits map 1:1 to
   phases (`d404683`→`c22c9ab` + `d12d01f` async cleanup). Rust workspace:
   `brain-core` (record/kinds/tiers/links, journal WAL + hash chain +
   crash repair, file store, export/import + privacy filter, chunker,
   taxonomy, config), `brain-embed` (Embedder/Reranker seams, hash
   embedder, two-stage think, envelopes/budget/cursor, expand, degraded
   path), `braind` (MCP streamable-HTTP server, persistent sessions,
   auth, all §9 tools, maintenance candidates/apply, scheduler,
   import_corpus), `brainctl` (CLI). Seed corpora authored by Sonnet
   subagents: `skills/` (8 verb playbooks + 8 job prompts), `personas/`
   (5 base roles + 2 overlays) — verified importing into toolbox/personas
   regions with job prompts served from the toolbox.

3. **Fragmentation research** ran via deep-research workflow —
   [research/fragmentation.md](research/fragmentation.md). Findings are
   **UNVERIFIED** (all 75 verifier votes hit an API rate limit) but
   convergent across 7 sources; the provisional chunking default
   (recursive structure-aware ~200–300 tokens, zero overlap) is
   implemented and eval-gated.

## v0 substitutions (each behind its designed seam)

| Placeholder | Real thing | Where the seam is |
|---|---|---|
| File-backed store | LanceDB (`lance` feature) | `brain_core::store::Store` — §4 prescribes brute-force <10k rows, so v0 is design-conformant |
| Hash embedder | candle bge-m3 + answerai-colbert (PLAN 2.2–2.3) | `brain_embed::{Embedder, LateInteractionEncoder}` |
| Title-equality duplicate/dedupe gates | cosine ≥0.95 / ≥0.92 clusters | `tools.rs::learn`, `maintenance.rs::candidates("dedupe")` — needs persistent vectors |
| Vocabulary-overlap `suggest_brains` | manifest-centroid similarity | lands with synthesize-job manifest refresh |
| Inline access-count bump | async off the read path | `tools.rs::think` note |

## Top next steps (ordered)

1. **Re-run research verification** — resume workflow `wf_35abf4ff-c68`
   (script + journal under the session dir; only verifiers re-execute).
   Then confirm/adjust the chunking defaults and evals/README gates.
2. **Security before untrusted runners** (README "Security posture"):
   evidence sandbox + provenance gate for command evidence; scoped
   per-job tokens (§7.3).
3. **Candle encoders** (PLAN 2.2–2.3) on the GPU host + the scored eval
   harness over `evals/queries.jsonl` (Chroma token-level methodology).
4. **Region manifests + taxonomy graduation agents** — the mechanics
   exist (`maintenance` candidates, `Taxonomy::merge`); the synthesize
   job's manifest refresh and dream defrag prompts need wiring to them.
5. **Client plugin** (PLAN 4.7): thin stubs + SessionStart/Stop/PreCompact
   hooks; the playbooks they fetch are already in the toolbox region.
6. **Lance store** behind the `lance` feature when build-time cost is
   acceptable.

## Picking up in a new session

```sh
cargo test && cargo clippy --all-targets   # 54 green / clean baseline
cargo run -p braind                        # daemon on 127.0.0.1:27246
```

Read order: README → DESIGN.md (§3.3, §5.6, §6, §12 are the load-bearing
sections) → PLAN.md status header → this file. The DESIGN §-references in
code comments are deliberate — follow them from any module back to its
contract. Environment gotchas: crates.io works through the proxy; heavy
dep trees (lancedb/candle) were deliberately avoided — budget for long
first builds when adding them; `BRAIND_HOME` relocates all daemon state
for testing (see the live smoke test in the Phase 3 commit message).
