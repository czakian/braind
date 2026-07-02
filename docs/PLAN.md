# braind — Phased Implementation Plan

> **Status (v0.1, 2026-07-02):** all six phases executed, and the v0
> substitutions retired: candle bge-m3 + answerai-colbert encoders (2.2–2.3,
> CUDA-verified), persistent model-keyed vector cache + cosine duplicate/dedupe
> gates, centroid-ranked `suggest_brains` over region manifests (4.4),
> scored eval harness (2.10, `crates/brain-evals`), Claude Code plugin (4.7,
> `clients/claude-code/`), `attach_brains` cwd auto-discovery + auto-create
> (3.5/8.5), scoped per-job tokens + §13.2 provenance gate + harvest queue.
> `install.sh` deploys any host (systemd user unit, GPU auto-detect).
> Still deliberately deferred: Lance store behind the `Store` seam (`lance`
> feature; §4 prescribes brute force below ~10k rows), async access-count
> bump off the read path, re-running the fragmentation-research verification,
> wiring the eval harness to the candle encoders, and runner-side sandbox
> enforcement (the daemon serves the provenance split; the runner harness
> owns isolation).

Companion to [DESIGN.md](DESIGN.md). This plan turns the design's milestones (§13.3) into executable phases with an explicit **orchestration model**: the lead agent (Fable) lays down the spine — workspace, core types, trait seams, and every consistency-critical path — and delegates leaf work to **Sonnet 5 subagents** once a compiling contract exists for them to build against.

## Orchestration model

**Spine work (lead agent).** Anything that decides a contract other code depends on, or where a subtle bug corrupts knowledge rather than failing a test:

- crate boundaries, core types, trait seams (`Embedder`, `Reranker`, `Store`, `Journal`)
- the write path: journal-before-commit, WAL replay, RwLock/MRSW semantics, version bumping (DESIGN §6)
- the retrieval pipeline shape: two-stage think, score blend, envelope/budget/cursor contracts (§5.3, §5.6)
- the maintenance contract (`candidates`/`apply`), scoped-token model, evidence sandbox policy (§12.1, §7.3, §13.2)
- review of every delegated diff before merge

**Delegable work (Sonnet 5 subagents, `model: sonnet`).** A task is delegable iff **all four** hold:

1. **Leaf scope** — touches its own files/module, no cross-cutting design decisions left inside it
2. **Compiling seam** — the trait/type it implements or consumes already exists and compiles
3. **Testable contract** — acceptance tests (or a precise test spec) accompany the task
4. **No consistency authority** — it never decides locking, commit ordering, or schema semantics

Each delegation ticket carries: the contract (trait/types), the file boundaries, the tests to satisfy, and the DESIGN.md sections that govern it. Subagents run in worktree isolation when parallel tickets touch the same crate.

Legend: 🦴 = spine (lead), 🤖 = delegable (Sonnet 5), 🔀 = spine skeleton then delegated fill-in.

---

## Phase 0 — Spine: workspace, types, contracts *(maps to M0 start)*

All 🦴. Nothing is delegable until this compiles.

| # | Work item | Notes |
|---|---|---|
| 0.1 | Cargo workspace + crate scaffold (`brain-core`, `brain-embed`, `braind`, `brainctl`) | DESIGN §13.1 |
| 0.2 | Core types: `Record` (kinds §3.3, tiers, topics/tags, links, evidence, metadata), `BrainId`/`RecordRef`, `Manifest`, ULID plumbing | serde round-trip tests |
| 0.3 | Type-table semantics as code: per-kind evidence contracts, decay half-lives, prune eligibility | one table, one source of truth (§3.3) |
| 0.4 | Trait seams: `Store`, `Journal`, `Embedder`, `LateInteractionEncoder`, `Reranker` + error taxonomy | swappable impls are the whole point (§5.2, §7.2) |
| 0.5 | Journal format: entry schema, hash chain, segment files; **replay** logic | journal is the WAL (§6, §11.1) |
| 0.6 | Config schema (`config.toml`, `brain.toml`, `taxonomy.toml`) as types | parsing itself delegable later (1.6) |

**Exit:** workspace compiles; a `Record` round-trips through serde and a mock `Store`; journal replay rebuilds state from entries in a unit test.

## Phase 1 — Storage engine + CLI *(completes M0)*

| # | Work item | Notes |
|---|---|---|
| 1.1 | 🦴 Durable `Store` impl: dataset-per-brain, atomic commit, version handles, MVCC read snapshots. v0 ships a file-backed store (atomic snapshot rewrite + journal WAL) — design-conformant below ~10k rows where §4 prescribes brute-force retrieval anyway; the Lance impl slots behind the same seam as a feature-flagged follow-up (`lance` feature) once build-time cost is acceptable | consistency-critical (§4, §6) |
| 1.2 | 🦴 Write path end-to-end: RwLock registry, journal-before-commit, crash-repair on open | §6 mechanics exactly |
| 1.3 | 🤖 Scalar indexes (topics/tags/kind/tier/tombstone/updated_at) + filtered scans | contract: `Store` query API from 0.4 |
| 1.4 | 🤖 Export: JSONL + tombstones + manifest + markdown rendering (per-topic files) | golden-file tests (§11.2, incl. audience filter) |
| 1.5 | 🤖 Import: merge semantics per §11.3 + idempotency tests | property tests: re-import = no-op; tombstone wins |
| 1.6 | 🤖 `brainctl`: create/list/status/export/import/journal-verify subcommands | thin over brain-core; snapshot tests |
| 1.7 | 🤖 Config/taxonomy TOML parsing + validation against 0.6 types | |

**Exit (M0):** round-trip a record via `brainctl`; journal replay rebuilds a brain; export → import on a clean dir is identical.

## Phase 2 — Embedding + retrieval *(M1 + M2 core)*

| # | Work item | Notes |
|---|---|---|
| 2.1 | 🦴 Embed service: model ownership, mpsc queue, micro-batching, cpu/gpu profiles | §5.2, §5.4 |
| 2.2 | 🤖 hf-hub download, revision pinning, etag verification, model cache | leaf; well-specified (§13.2) |
| 2.3 | 🤖 bge-m3 dense encoder on candle behind `Embedder` | trait from 0.4; parity test vs reference embeddings |
| 2.4 | 🦴 Two-stage `think`: ANN top-K (+ unindexed-tail combined search §4), cross-brain fan-out, z-score merge, score blend | the retrieval spine (§5.3) |
| 2.5 | 🦴 MaxSim kernel + `Reranker`; ColBERT doc encoding at write time | §5.3; swap point for Lance-native later |
| 2.6 | 🔀 Envelopes, `budget_tokens`, cursor paging (spine: contract + version pinning; delegate: assembly/truncation) | §5.6 |
| 2.7 | 🤖 `expand` (outline/section/chunk-neighbors/dependencies) + `within` scoped search | contracts from 2.6; §5.6 |
| 2.8 | 🤖 Chunker per research spec (docs/research/fragmentation.md): recursive structure-aware ~200–300 tok, zero overlap; code at function boundaries; distill-time contextual enrichment hook | findings unverified — M2 eval (2.10) is the gate |
| 2.9 | 🤖 BM25 degraded fallback + `vector = null` backfill queue | §13.2 |
| 2.10 | 🤖 Eval harness skeleton in `evals/`: retrieval metrics (nDCG/recall@k), checked-in eval set | gates §14 decisions |

**Exit (M1/M2 core):** two sessions share a brain read-after-write; rerank beats dense-only on the eval set; oversized-corpus think stays under budget and pages stably.

## Phase 3 — MCP server + sessions *(M1 server half + M3)*

| # | Work item | Notes |
|---|---|---|
| 3.1 | 🦴 axum + rmcp mount, streamable HTTP, tool router skeleton, session registry (X-Braind-Session), durability of `~/.braind/state/` | §7, §6 durability |
| 3.2 | 🦴 Auth: bearer token, scoped job tokens (write-surface scoping §7.3) | security-critical |
| 3.3 | 🤖 Tool handlers, one ticket each, against brain-core traits: `learn`/`relearn`/`forget`, `attach`/`detach`/`list`/`create`, `feedback`, `suggest_brains`, `brain_status`, `export`/`import`/`import_corpus` | §9 table is the spec; schema tests per tool |
| 3.4 | 🤖 `/healthz`, `/metrics` (Prometheus), tracing setup | |
| 3.5 | 🤖 Auto-discovery (repo-root walk, `.braind/brain.toml`) + registry expansion mechanics (§8.2, §8.5 levels 1–2) | auto-create (level 3) is Phase 4 |
| 3.6 | 🤖 Cross-host export/import round-trip tests (M3 exit) | |

**Exit (M3):** export on host A → import on host B → identical think results; hook-free clients fully served over MCP.

## Phase 4 — Flywheel: scheduler, jobs, seeding, toolbox, personas *(M4)*

| # | Work item | Notes |
|---|---|---|
| 4.1 | 🦴 Scheduler: cadence, runner spawn, guard rails, job-prompt fetch from toolbox | §12.2 |
| 4.2 | 🦴 `maintenance` tool: candidates/apply contract, validated batch mutations, evidence sandbox + provenance gate | §12.1, §13.2 |
| 4.3 | 🤖 Candidate queries, one ticket per job: observe deltas, prune scoring (tier-aware), dedupe clusters, re-ground staleness, synthesize clusters, deepen miss-log, promote nominations, dream day-assembly | server mechanics only; agents' judgment prompts are corpus (4.6) |
| 4.4 | 🤖 Region manifests + centroids; taxonomy graduation mechanics; tier inheritance on merge | §5.5, §3.3, §12.7 |
| 4.5 | 🤖 Seeding protocol runners: research flow (NotebookLM MCP), archaeology flow, auto-seed rounds, corpus utilities | §12.5 |
| 4.6 | 🤖 Seed corpora authoring: skill playbooks (`skills/`), starter personas (`personas/`), job prompts | content, not code — ideal Sonnet work; lead reviews for judgment quality |
| 4.7 | 🤖 Claude Code plugin: stubs (with embedded fallbacks), hooks (SessionStart triad, Stop/PreCompact harvest enqueue) | §10, §10.1, §10.2 |
| 4.8 | 🦴 Auto-create (§8.5 level 3) + provisional review pass | policy-bearing |
| 4.9 | 🤖 Reports (per-job markdown), dream report, `/brains status` rendering | |

**Exit (M4):** the week-long flywheel evidence run from DESIGN §13.3 — observe currency, sane hygiene journals, measurable think improvement, day-one seeded regions, a passed promotion, a dream report catching what hooks missed.

## Phase 5 — Hardening *(M5)*

| # | Work item | Notes |
|---|---|---|
| 5.1 | 🤖 Degraded-mode tests, chaos tests (kill -9 mid-write → replay), restart durability tests | §6 |
| 5.2 | 🤖 Metrics completeness, docs, install story | |
| 5.3 | 🦴 Security review: token scopes, sandbox escapes, export privacy filter | |
| 5.4 | 🦴 (stretch) `braind sync` peering design note | v2 |

---

## Sequencing and parallelism

- Phase 0 is strictly serial (lead). From Phase 1 on, 🤖 tickets within a phase run in parallel worktrees; 🦴 items gate the tickets that build on them (1.1–1.2 before 1.3–1.5; 2.1+2.4 before 2.6–2.9; 3.1–3.2 before 3.3).
- Phase 2 and Phase 3 can overlap once Phase 1 exits: the MCP skeleton (3.1) only needs brain-core, not retrieval.
- 2.8 (chunker) is the only research-blocked ticket; a fixed-512+breadcrumb placeholder ships behind the chunker trait so nothing downstream waits.
- Every delegated ticket ends in: tests green, `cargo clippy` clean, lead review of the diff against its DESIGN sections.
