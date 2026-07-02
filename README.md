# braind

A per-host Rust daemon that manages federated knowledge bases ("brains") for
coding agents, served over MCP. Agents **learn / think / relearn / forget**;
the system seeds itself from corpora, observes your projects, re-verifies its
own evidence, consolidates nightly, and gets measurably better with use.

**The point is not storage — it is agentic search that compounds.** Design:
[docs/DESIGN.md](docs/DESIGN.md). Execution plan: [docs/PLAN.md](docs/PLAN.md).
Chunking research: [docs/research/fragmentation.md](docs/research/fragmentation.md).

## Quickstart

```sh
cargo build --release

# Start the daemon (one per host; ~/.braind by default, BRAIND_HOME to move it)
./target/release/braind
# → braind 0.1.0 listening on http://127.0.0.1:27246/mcp (token: ~/.braind/token)

# CLI round-trip
./target/release/brainctl create perf
./target/release/brainctl learn perf "title" "body" --kind insight
./target/release/brainctl status perf
./target/release/brainctl export perf && ./target/release/brainctl journal-verify perf
```

Claude Code / any MCP client:

```jsonc
// .mcp.json
{ "mcpServers": { "brains": {
    "type": "http",
    "url": "http://127.0.0.1:27246/mcp",
    "headers": { "Authorization": "Bearer <contents of ~/.braind/token>" }
} } }
```

Then: `attach_brains` → set `X-Braind-Session` → `learn`/`think`/`expand`/….
Seed the toolbox and personas regions from this repo:
`create_brain toolbox` + `import_corpus {brain: "toolbox", sources: ["skills/"]}`
(same for `personas/`). Maintenance job prompts are then served *from the
toolbox* — the system's own background behavior improves through use.

## What's implemented (v0)

| Area | State |
|---|---|
| Typed records: kinds-as-contracts, tiers, topics/tags, cross-brain dependency links, ranking/lifecycle metadata (§3.2–3.3) | ✅ |
| Journal WAL: fsync-before-commit, sha256 hash chain, tamper detection, replay rebuild, crash repair on open (§6, §11.1) | ✅ |
| Durable file store: atomic snapshot commits, MVCC snapshot reads, restart + chaos tested | ✅ (Lance behind the same `Store` seam is a feature-flag ticket) |
| Retrieval: structure-aware chunker (~300 tok, zero overlap, breadcrumbs), two-stage think (dense → MaxSim → §5.3 blend), envelopes + token budgets + cursor paging, expand (outline/section/neighbors/dependencies), `within` scoping, degraded fallback (§5.3–5.6) | ✅ (hash-embed geometry; candle bge-m3/ColBERT are PLAN 2.2–2.3 tickets) |
| MCP server: streamable HTTP JSON-RPC, bearer auth, persistent sessions with 24h expiry + restart resume, the full §9 tool surface, /healthz /metrics | ✅ |
| Lifecycle: maintenance candidates/apply for all jobs, seed-tier enforcement server-side, scheduler with cadence/jitter/timeouts/per-brain serialization, toolbox-served job prompts, per-run reports (§12) | ✅ |
| Seed corpora: 16 skill playbooks (verbs + job prompts), 7 starter personas | ✅ (`skills/`, `personas/`) |
| Export/import: manifest/records/tombstones/journal/markdown, repo-audience privacy filter (transcript-derived stays host-only), seed-tier corpus export, idempotent merge (§11) | ✅ |

## Security posture (v0) — read before exposing anything

- Localhost-only bind; bearer token generated `0600` on first start; 401 otherwise.
- The daemon itself **never executes evidence commands** — re-ground's command
  re-runs happen in runner agents. The DESIGN §13.2 evidence sandbox +
  provenance gate for those runners is **not yet implemented**; until it is,
  configure maintenance runners you trust with the permissions they'd need.
- Scoped per-job tokens (§7.3) are **not yet implemented** — one host token.
- Repo-audience exports apply the privacy filter; host exports are full fidelity.

## Development

`cargo test` (54 tests) · `cargo clippy --all-targets` (clean) ·
crates: `brain-core` (types/journal/store/export), `brain-embed`
(embedding seams + retrieval), `braind` (daemon), `brainctl` (CLI).
