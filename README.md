# braind

A per-host Rust daemon that manages federated knowledge bases ("brains") for
coding agents, served over MCP. Agents **learn / think / relearn / forget**;
the system seeds itself from corpora, observes your projects, re-verifies its
own evidence, consolidates nightly, and gets measurably better with use.

**The point is not storage — it is agentic search that compounds.** Design:
[docs/DESIGN.md](docs/DESIGN.md). Execution plan: [docs/PLAN.md](docs/PLAN.md).
Chunking research: [docs/research/fragmentation.md](docs/research/fragmentation.md).

## Install (any host)

```sh
./install.sh
```

Builds, installs to `~/.local/bin`, writes + enables a systemd user unit
(nohup fallback without systemd), enables linger, seeds the toolbox/personas
regions from this repo, and registers the server with Claude Code at user
scope. GPU hosts (nvcc + nvidia-smi) automatically get the candle encoders
on CUDA; `--cpu` builds the same encoders on CPU (real geometry, slower).
There is one encoder path and no hash/degraded build — the daemon fails
hard rather than serve without a live encoder (§5.1). Idempotent — re-run
after `git pull`.

```sh
# Manual quickstart instead:
cargo build --release                        # add --features candle,cuda on GPU hosts
./target/release/braind                      # → http://127.0.0.1:27246/mcp (token: ~/.braind/token)
./target/release/brainctl create perf
./target/release/brainctl learn perf "title" "body" --kind insight
```

Any MCP client:

```jsonc
// .mcp.json
{ "mcpServers": { "brains": {
    "type": "http",
    "url": "http://127.0.0.1:27246/mcp",
    "headers": { "Authorization": "Bearer <contents of ~/.braind/token>" }
} } }
```

Then: `attach_brains` (empty brains + `cwd` = §8.2 repo discovery) → set
`X-Braind-Session` → `learn`/`think`/`expand`/…. Clients that can only send
static headers (Claude Code) skip the session entirely: `think` takes
explicit `brains`, `learn` takes `brain=`, and the `brain:ulid` refs think
returns carry their own scope into `expand`/`relearn`/`feedback`. The Claude
Code plugin in [clients/claude-code/](clients/claude-code/) adds `/learn`
`/think` `/dev` … stubs plus SessionStart auto-attach and Stop/PreCompact
harvest hooks.

## What's implemented (v0.1)

| Area | State |
|---|---|
| Typed records: kinds-as-contracts, tiers, topics/tags, cross-brain dependency links, ranking/lifecycle metadata (§3.2–3.3) | ✅ |
| Journal WAL: fsync-before-commit, sha256 hash chain, tamper detection, replay rebuild, crash repair on open (§6, §11.1) | ✅ |
| Durable file store: atomic snapshot commits, MVCC snapshot reads, restart + chaos tested | ✅ (Lance behind the same `Store` seam is a feature-flag ticket) |
| Encoders: **bge-m3 dense + answerai-colbert MaxSim on candle** (CUDA or CPU), pinned revisions; one geometry only — the daemon fails hard rather than serve without a live encoder (§5.1) | ✅ (`--features candle,cuda` or `candle` for CPU) |
| Retrieval: structure-aware chunker (~300 tok, zero overlap, breadcrumbs), two-stage think (dense → MaxSim → §5.3 blend), envelopes + token budgets + cursor paging, expand, `within` scoping (§5.3–5.6) | ✅ |
| Persistent vectors: model-keyed chunk-vector cache with GC — rebuilds embed only new content; **cosine duplicate gate (≥0.95) and dedupe clusters (≥0.92)** (§4, §9, §12.3) | ✅ |
| MCP server: streamable HTTP JSON-RPC, bearer auth, persistent sessions, §9 tool surface, `attach_brains` cwd auto-discovery + auto-create (§8.2/§8.5), /healthz /metrics | ✅ |
| Lifecycle: maintenance candidates/apply for all jobs, region manifests + centroids, centroid-ranked `suggest_brains`, taxonomy graduation, seed-tier enforcement, scheduler, toolbox-served job prompts, per-run reports (§12) | ✅ |
| Security: **scoped per-job tokens** (write surface + expiry, §7.3), **provenance gate** for command evidence (interactive blessing, §13.2), harvest queue with scoped runners (§10.1) | ✅ |
| Client plugin: Claude Code stubs with embedded fallbacks + SessionStart/Stop/PreCompact hooks ([clients/claude-code/](clients/claude-code/)) | ✅ |
| Eval harness: 33-query graded set over the seed corpora, nDCG/recall/MRR, `--gate` floor (`cargo run -p brain-evals`) | ✅ |
| Seed corpora: 19 skill playbooks (verbs + job prompts), 10 starter personas | ✅ (`skills/`, `personas/`) |
| Export/import: manifest/records/tombstones/journal/markdown, repo-audience privacy filter, stale-artifact hygiene on reused dirs, seed-tier corpus export, idempotent merge (§11) | ✅ |

## Security posture (v0.1) — read before exposing anything

- Localhost-only bind; bearer token generated `0600` on first start; 401 otherwise.
- Maintenance runners get **scoped job tokens**: write surface limited to the
  job's target brains, hard expiry, no registry-shaping or import/export, and
  sessions ridden by a job token must lie inside its scope.
- The daemon itself **never executes evidence commands**. Re-ground runners
  receive a per-candidate **provenance split**: only commands blessed by an
  interactive session (`interactive_ok`, server-maintained, §13.2) are
  eligible for unattended sandbox re-runs; job-written commands verify
  passively until a human blesses them. Configure runners with worktree
  isolation and no network — the job prompt corpus says so; enforcement
  inside the runner remains the runner's harness.
- Repo-audience exports apply the privacy filter; host exports are full
  fidelity; reused export dirs are scrubbed of stale artifacts first.

## Development

`cargo test --workspace` (98 tests) · `cargo clippy --workspace --all-targets` (clean) ·
candle: `cargo test -p brain-embed --features candle -- --ignored --test-threads=1`
(downloads ~2.3GB of models) · evals: `cargo run -p brain-evals` ·
crates: `brain-core` (types/journal/store/export), `brain-embed`
(encoders + retrieval + vector cache), `braind` (daemon), `brainctl` (CLI),
`brain-evals` (retrieval eval harness).
