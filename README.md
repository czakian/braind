# braind

Composable knowledge partitions for coding agents. Agents **learn / think /
relearn / forget**; knowledge lives in brain partitions you attach, drop, or
sync as plain directories; every agent session is fresh and grounds itself
by search.

**The point is not storage — it is agentic search that compounds.**

Running `./install.sh` (with no flags) on a Linux x86-64 workstation installs
and starts `braind`, seeds `skills/braind`, `skills/review`, and `personas`,
publishes global [`AGENTS.md`](AGENTS.md) and `BRAIND.md`, sets up
[Lean 4 and Rust verification](clients/lean4/README.md) (Charon, Aeneas, Lean
Beam, and the shared `lean4` skill when all four harness CLIs are present),
registers the MCP servers across detected harnesses
(Claude Code, Codex, agy, Pi and Muse), and installs their client skills/agent
definitions. Opt out individually with `--no-start`, `--no-seed`, `--no-mcp`,
`--no-lean4`, `--no-artifacts`, or `--no-skills`.

Standard host installs include [Braind Artifacts](crates/braind-artifacts-mcp/README.md)
for temporary browser previews with a fixed 30-day lifetime. It starts on
loopback. Set `--artifacts-host` to your own HTTPS hostname and optionally
use `--ferron` to install the proxy binary and prepare a site configuration.
Network access, DNS and TLS belong to each host.

For standalone Lean 4 setup/verification without republishing the daemon, run
`./install.sh --lean4` or `./install.sh --lean4 --check`.

Run `./install.sh --lean4 --verify-braind` to re-extract and check the
[bus cursor, cross-partition search, ColBERT, budget, consensus, triage, and freshness proofs](verification/README.md)
against the Rust in this checkout. `verification/verify.toml` declares the closed input set
with **37 audited claims** and **25 negative-control mutants** (committed alongside the code
with `lean-toolchain`, handwritten `.lean`, and `index.json`; generated `.llbc`, Aeneas `.lean`,
and `.olean` stay ephemeral).

## Status: v1 rebuild in progress

This tree is the stripped **v1 base**. The v0 architecture — a daemon
freighted with a bespoke journal WAL + snapshot store, a maintenance
scheduler, centroid/locus telemetry, fork-based dispatch orchestration,
and bolted-on session plumbing — was retired after sustained use
falsified its premises. The complete v0 implementation is preserved at
the `v0-daemon-final` tag.

The v1 design ([docs/DESIGN-v1.md](docs/DESIGN-v1.md)), revised 2026-09-07:

- **An agentic search sidecar for any agent, shared across agents.** The
  vector space *finds*; the source *answers*: the embedding index is a
  projection of two backing sources — a text corpus (snippets inlined) and
  SQL rows (never inlined; `view` descriptors say what a table holds and how
  to ask it, and the daemon backfills the live answer). Bridges (§9) are the
  device-driver seam to each source; three ship (corpus, row, view).
- **Eleven user-facing skills** — `/create-brain`, `/create-skill`, `/attach`,
  `/detach`, `/learn`, `/relearn`, `/forget`, `/discover`, `/scheme`,
  `/decide`, `/prove-rs` — over **12 `brains` MCP/gRPC wire verbs** (`attach`,
  `detach`, `discover`, `delete`, `think`, `learn`, `relearn`, `forget`,
  `plan`, `state`, `query`, `bus`), plus standalone daemon-free MCP servers
  `braind-decide` (`decide`) and `braind-prove-rs` (`status`, `inspect_ir`,
  `triage`, `check_spec`, `check`, `replay`, `freshness`), `lean4` (`lean-beam-mcp`),
  and local CLI subcommands `braind decide` / `braind verify`; skill procedures
  live as records in `skills/braind` and improve the way every other skill does. Brain names are
  hierarchical paths (`plan/foo`, `skills/rust`) with an origin prefix reserved
  for cross-host sharing.

- **One thin daemon per host, no lifecycle freight.** A single `braind`
  serves every session over MCP; partitions load once and are shared, so
  writes are read-after-write visible to every session on the host.
  Sessions ride the MCP transport's own `Mcp-Session-Id` — `braind:attach`
  composes each session's merged search space, with no custom headers and
  no bootstrap hooks (dispatched sub-agents pass explicit brains args;
  the transport session is a default scope, not isolation). The daemon carries no scheduler, jobs, or telemetry;
  its stores are crash-safe by construction, so restarts are boring.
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
| Eval harness: graded query set over the seed corpora, nDCG/recall/MRR, `--gate` floor, frozen-fixture mode, decision/triage suite (`--decide-gate`, opt-in `--live-decide`) (`cargo run -p brain-evals`) | ✅ |
| Closed-set decision models (`brain-decide`): 10 typed `InputBlock`s (incl. native `json`/`input_json`), `boolean`/`choice`/`rubric` answers, `StructuredXml` default (`-16.5%` tokens vs `CanonicalJson`), `gemini` (`gemini-decision-2`), `openai` (`gpt-6-luna`, `/v1/decisions`), `openai_compat`, and `fixture` profiles, multi-model `profiles` side-by-side compare (`results[profile].answers[qid]`), unthrottled by default (optional `BudgetGuard` caps) ([docs/DECIDE-CALIBRATION.md](docs/DECIDE-CALIBRATION.md)) | ✅ |
| Verification triage & replay (`brain-verify` + `braind-prove-rs`): out-of-band Rust IR inspection (Charon LLBC, `-O0` MIR, `-O2` LLVM-IR, Clippy), atomic positive-polarity `VERIFY_RUBRIC_V2` triage, Kani vacuity check, disposable Charon→Aeneas→Lean 4.36 replay (`brain-verify/manifest@2`), `ProofIndex` audit, negative-control mutants, SHA-256 freshness receipts, `EvidenceType::Proof` | ✅ |
| Seed corpora: skill playbooks + starter personas (`skills/`, `personas/`) | ✅ |
| Claude Code plugin content: command stubs, braind-agent definition, dev-tooling hooks ([clients/claude-code/](clients/claude-code/)) | ✅ |
| Muse client: the ten skills + aliases, serena skill, braind-agent overlay, dev hooks; `brains` + `serena` MCP auto-registered by `install.sh` ([clients/muse/](clients/muse/)) | ✅ |
| Reviewer skills for Claude Code, Codex, agy and Muse: one canonical `agent-review` skill (JSON request/result) with `codex-review` / `claude-review` / `gemini-review` / `muse-review` aliases, multi-turn headless runner, central config, `seeds/review` procedures (`install.sh --agents`; [clients/review/](clients/review/)) | ✅ |
| Storage (SQLite + Lance), catalog, thin daemon runtime, plan ledger, collections + read-only SQL, view descriptors | ✅ v1 |
| Shared global instructions: repo-root `AGENTS.md` installed to `~/.agents/AGENTS.md` on every `install.sh` run and symlinked into Muse/Claude Code (`~/.claude/CLAUDE.md`), Codex (`~/.codex/AGENTS.md`) and agy (`~/.gemini/config/AGENTS.md`) ([clients/agents/](clients/agents/)) | ✅ |
| CLI: `braind migrate` (v0 import), `braind reembed`, `braind maintain` (compact and prune Lance tables, daemon stopped), `braind backup` (whole brains as Git LFS archives on an rclone remote, nightly; [clients/backup/](clients/backup/)), `braind corpus import`, standalone `braind decide` and `braind verify`; `install.sh`; `seeds/braind` procedures | ✅ v1 (P6) |
| Client cutover: the ten skills, plugin pointed at the v1 daemon | 🔜 P7 |

## Development

Build prerequisite: `protoc` **≥ 3.12** (the lance crates generate prost
code at build time and their protos use proto3 `optional`) — install the
binary + `include/` tree from a
[protobuf release](https://github.com/protocolbuffers/protobuf/releases)
into `~/.local`; set `PROTOC=` if it's not on PATH.

Full gate: `cargo test --workspace` · `cargo clippy --workspace --all-targets`
(`grpc` is a default feature of `braind`, so both cover the gRPC front-end,
the shim and their transport tests) ·
a test that needs a missing tool or condition (`python3`, `cargo-kani`, util-linux `script`, a
non-root user, the parked Codex rollouts) fails; `BRAIND_ALLOW_MISSING_TEST_TOOLS=1` skips it ·
candle: `cargo test -p brain-embed --features candle -- --ignored --test-threads=1`
(downloads ~2.3GB of models) · evals: the retrieval gate is part of `cargo test --workspace`,
which runs the frozen offline fixtures with floors nDCG@10 0.746, navigated 1.0, routed 0.916
and decide 0.90 (see [evals/README.md](evals/README.md); `cargo run -p brain-evals --
--fixtures --gate 0.746 --nav-gate 1.0 --route-gate 0.916 --decide-gate 0.90` prints the
tables of the same run;
run live probes separately without `--fixtures`:
`cargo run -p brain-evals -- --live-decide --decide-gate 0.90`
(unthrottled locally; upstream account spend caps apply; `--fixtures` refuses `--live-decide`) · crates: `brain-core`
(record model including `EvidenceType::Proof`, chunker, names, pointers), `brain-decide`
(typed closed-set decisions, providers, optional `BudgetGuard`), `brain-embed` (encoders +
the f16 codec), `brain-store` (partitions + catalog), `brain-search`
(the think pipeline: pool, rerank, blend, typed envelopes), `brain-verify`
(verification triage, disposable replay, proof auditing, freshness), `braind`
(the daemon exposing 12 MCP/gRPC memory/ledger/bus verbs, plus standalone local CLI subcommands `braind decide` and `braind verify`), `braind-decide-mcp` (standalone stdio `braind-decide` server), `braind-prove-rs-mcp` (standalone stdio `braind-prove-rs` server), `braind-artifacts-mcp` (temporary file previews), `brain-evals` (eval harness).

Configure decision providers in `~/.braind/config.toml` and verification
trust roots in `~/.braind/prove-rs.toml` (`0600`, unknown keys refuse loudly).
Pass `profile` (`"gemini"` or `"openai"`) for a single model, or
`profiles: ["gemini", "openai"]` (`--profiles gemini,openai` on CLI) to submit
the same inputs to both models side-by-side (`preflight` runs across every
model before any API call, and `summary.shared_backends` lists profiles that
resolve to one model and endpoint). Live **`decide`** calls require **either** an API
key (`~/.braind/gemini_api_key` `chmod 600` / `GEMINI_API_KEY` for `gemini` /
`gemini-decision-2`; `~/.braind/openai_api_key` `chmod 600` / `OPENAI_API_KEY`
for `openai` / `gpt-6-luna` on `/v1/decisions` — **never** commit keys to this
repo) **or** a local/self-hosted `openai_compat` decision model. Live
**`triage`** (`braind-prove-rs.triage` / `braind verify triage`) requires a
`zero_output_tokens == true` profile (`gemini` or `openai` `/v1/decisions`
only; local `openai_compat` is rejected at preflight). `profile = "fixture"`
is deterministic offline test data only, not real inference:

```toml
[decide]
default = "gemini" # or "openai" / "local" (decide only) / a named profile under [decide.providers.*]

# Optional OpenAI Decisions override (defaults to gpt-6-luna at https://api.openai.com/v1/decisions):
# [decide.providers.openai]
# kind = "openai_decisions"
# model = "gpt-6-luna"
# prompt_cache_key = "braind-v1"

# Optional local/self-hosted OpenAI-compatible decision model (for braind-decide only):
# [decide.providers.local]
# kind = "openai_compat"
# endpoint = "http://127.0.0.1:8000/v1/chat/completions" # or the base URL, ".../v1"
# model = "<local-model-name>"
```

Without `max_output_tokens`, an `openai_compat` request asks for an output
limit sized to its questions and options (at least 1024); a reply cut at the
limit is reported as truncated.

With `use_logprobs = true`, an `openai_compat` answer's confidence is at most
the probability the model gave the tokens of the number that decided it.

A `[decide.providers.<name>]` table needs `kind` unless its name is `gemini`,
`openai` or `fixture`, and a key its kind does not read is refused.

A profile may set `budget = { max_rpm, max_tpm, max_rpd, max_total_tokens }`
(omitted caps are unlimited; calls are unthrottled by default). Usage against
finite caps is counted per quota scope (provider kind, host and key source) in
`budget-<digest>.json` under `$BRAIND_COORD_DIR`, else
`${XDG_STATE_HOME:-$HOME/.local/state}/braind-coord`, so `braind decide` calls
and separate MCP servers share it (`coord_dir` in `prove-rs.toml` does not move
it). `max_total_tokens` is cumulative until that ledger file is deleted.

Proof workflow: commit `verify.toml` (`brain-verify/manifest@2`),
`lean-toolchain`, handwritten `.lean`, `index.json`, and negative-control
mutants alongside code (never `.llbc`, Aeneas `.lean`, or `.olean`). Add
trusted repo roots to `~/.braind/prove-rs.toml` (`trusted_repo_roots = []`
fails closed), triage with `braind-prove-rs.triage` (or standalone
`braind verify triage --bundle <file.json|->`), replay with
`braind-prove-rs.replay` (`repo_root`, `manifest_path: "verification/verify.toml"`)
(or standalone `braind verify replay verification/verify.toml` from this repo
root), cite MCP `receipt.proof_evidence_refs` or CLI `proof_evidence_refs` as `EvidenceType::Proof`
(`<rel-manifest.toml>#<Theorem>@<hex>`, ≥ 6 hex digits) in `learn`/`relearn`
(the list is empty, with `proof_evidence_withheld` giving the reason, unless the
claims are proved and every negative control ran and passed),
and re-check drift with `braind-prove-rs.freshness` (`repo_root`, `receipt`)
(or standalone `braind verify freshness --receipt <file.json|->`).

During iteration, run `braind verify check verification/verify.toml` or use
`braind-prove-rs.check`. Both MCP calls return `{profile, receipt}`. Save
the inner receipt. Inspect `profile.reused_receipt` and follow any
[`profile.refactor_hint`](verification/README.md#splitting-lean-modules-for-faster-replay).
An unchanged check can reuse the complete audited result. Use
`verify freshness --require-fresh --receipt <file>` as an exit gate.
Add `--symbol <target>` for direct claims and selected downstream proofs.

Replay uses idle host slots for independent mutants and for independent
handwritten modules in kits with named generated groups. It reuses matching
negative diagnostics by default. Limit parallelism with `--jobs 2`, rebuild
cached checks with `--refresh`, or run independently with `--no-memoize`.
The standalone MCP replay tool exposes `jobs`, `refresh`, and `memoize`.
See [parallel replay and local caching](verification/README.md#parallel-replay-and-local-caching)
for resource limits and cache assumptions.

Note the daemon vs standalone CLI boundary: `[grpc] allow_remote = true` refusal
on `status`/`replay`/`freshness` and opt-in `brain`/`key` cataloguing into the
`verifications` collection apply to daemon (`brains.verify`) calls; the
standalone `braind verify` CLI invokes `brain-verify` directly on the local host
without `allow_remote` gating or `brain`/`key` cataloguing flags.

### gRPC transport and remote clients

`braind serve` runs the `[grpc]` listener (default `127.0.0.1:27247`) beside
`/mcp`. Every RPC and the `Session` stream require the bearer token in
`<home>/token`, on loopback as on any other interface; `[grpc] allow_remote =
true` only permits binding a non-loopback address. A client selects a remote
daemon with `--remote`, `BRAIND_GRPC_URL` or `[grpc] remote`, and needs a copy
of the server's token in its own home. `corpus import` and `markdown import`
then use gRPC even when `[grpc] enabled = false`, and refuse `--remote`
together with `--transport http`.

The daemon itself serves plaintext. Use an `http://` remote only over a network
that already encrypts (a VPN such as Tailscale). An `https://` remote is
dialled over TLS and verified against the system trust roots (`SSL_CERT_FILE`
overrides them), so it needs a TLS terminator in front of the listener that
forwards HTTP/2. Both ends drop a peer that stops answering HTTP/2 pings.

When a call was sent but its reply was lost, the shim re-sends it under the same
`request_id` for a few seconds, waiting out a restarting daemon; if it still has
no answer it reports the outcome as unknown and names the `request_id`.

Install (systemd user unit; refuses to replace anything it did not
install): `./install.sh --help`. Every install run also installs the
repo-root `AGENTS.md` (the shared global agent instructions, under
version control) to `~/.agents/AGENTS.md` and symlinks it into
`~/.claude/CLAUDE.md` (Muse + Claude Code), `~/.codex/AGENTS.md`
(Codex) and `~/.gemini/config/AGENTS.md` (agy) via
[clients/agents/install.sh](clients/agents/install.sh): digest-safe
(an unmanaged or hand-edited file is refused unless `--replace`, with
a once-only `AGENTS.md.bak-braind` backup), `--dry-run` writes
nothing, and `clients/agents/install.sh --uninstall` removes only
the links (and a pristine stable copy) it owns. To change the global
instructions, edit the repo `AGENTS.md` and rerun an install. Side by side with another daemon:
`./install.sh --name braind-v1 --home ~/.braind-v1 --port 27346 --start --seed`.
A local install writes `[grpc] port` (`--grpc-port`, default `--port` + 1, so
27347 here) into the new home's `config.toml`, preflights both ports, and
registers shims that dial that daemon. An existing `config.toml` is kept; give
a side-by-side home its own `[grpc] port`, or its daemon listens on 27247.
Import v0 brains: `braind migrate --from ~/.braind --dry-run` to plan, then
without `--dry-run` with the daemon stopped.

Research notes: [docs/research/fragmentation.md](docs/research/fragmentation.md).
The v0 design documents remain in [docs/](docs/) as source material for the
v1 design record and describe the retired architecture.
