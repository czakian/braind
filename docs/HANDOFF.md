# Handoff — braind v0.1 (substitutions retired, deployed live)

**Date:** 2026-07-02 · **State:** 80 tests green (+13 candle unit, +4 candle
integration behind `--ignored`), clippy clean on default and `candle`
features. **The daemon is deployed and running on this host** (`onyx`).

## What happened this session

1. **Deployed on this host + portable installer.** systemd user unit
   (`~/.config/systemd/user/braind.service`, linger enabled), binaries in
   `~/.local/bin`, registered as user-scope MCP server `brains` in Claude
   Code (Connected). [install.sh](../install.sh) reproduces all of it on any
   host — GPU auto-detect (nvcc+nvidia-smi → `--features candle,cuda` +
   cuda:0 embed config), seeding, registration; idempotent.

2. **Every v0 substitution retired:**
   - **candle encoders (PLAN 2.2–2.3):** bge-m3 dense (CLS, 1024-d) +
     answerai-colbert-small MaxSim (96-d, [Q]/[D] markers verified from
     tokenizer.json), pinned revisions, CUDA-verified on the RTX 4080
     (dense batch-16: 104ms GPU vs 38.7s CPU-debug). bge-m3's pinned rev
     ships only `pytorch_model.bin` → pickle fallback, still revision-pinned.
     Models cached at `~/.braind/models` (2.3GB). Config: `[embed]
     backend = "candle", device = "cuda:0"`; load failure → degraded think.
   - **Persistent vectors + cosine gates:** model-keyed binary chunk-vector
     cache with GC (`brain-embed/src/vectors.rs`, `~/.braind/vectors/`);
     rebuilds embed only new content. learn dup gate cosine ≥0.95 (returns
     `gate`/`similarity`), dedupe clusters ≥0.92 greedy, title fallbacks
     degraded.
   - **suggest_brains:** 0.7·centroid + 0.3·vocab when the region manifest's
     encoder matches the live one (§5.1 guard), `ranking_signal` marked.
     Region manifests (`<brain>/manifest.json`) written by synthesize apply
     + direct `manifest` task; taxonomy graduation task (tags ≥3 records →
     topic, `Taxonomy::merge` persisted).
   - **Eval harness (2.10):** `crates/brain-evals`, 33 graded queries over
     the seed corpora. Hash baseline nDCG@10 **0.820** / recall@10 0.909
     (degraded 0.813 — small but real rerank lift). `--gate <floor>` for CI.
   - **Client plugin (4.7):** `clients/claude-code/` — 9 stubs w/ embedded
     fallbacks, SessionStart auto-attach (emits additionalContext),
     Stop/PreCompact harvest enqueue to `~/.braind/state/harvest/pending/`.
   - **attach auto-discovery (3.5/8.5):** empty brains + `cwd` walks up to
     `.braind/brain.toml`, auto-creates per policy, attaches declared list
     then defaults.
   - **Security:** scoped job tokens (mint per run, env `BRAIND_TOKEN`,
     write-surface enforcement in mcp.rs incl. session-scope containment),
     §13.2 provenance gate (`Evidence.interactive_ok`, blessed only by
     interactive writes, enforced in `Brain::apply` so no tool can skip it;
     reground candidates carry `sandbox_eligible`/`passive_only` splits),
     harvest queue watcher spawning scoped runners.

3. **Codex review triage** (of the phase-1–5 merge): 6 findings fixed with
   tests — export-dir stale-journal privacy leak, `brain:ulid` ref parsing
   everywhere ids are taken, runner `kill_on_drop`, `{id,reason}` tombstone
   payloads, session-touch persistence, brain-name slug validation. Two
   rejected: the "P1 compile error" (legal coercion cast; builds green) and
   the access-count deferral (documented).

## Orchestration note

Four Sonnet subagents (eval harness, plugin, candle encoders, 4.4 wiring)
ran in parallel against seams landed first by the lead; all four reviewed.
Coordination that mattered: `Index::build` signature changed under agent A
(messaged, fixed), reground-eligibility addendum delegated mid-flight to D.

## Top next steps

1. **Wire the eval harness to the candle encoders** (a `--backend candle`
   flag in brain-evals) and record the real-encoder baseline vs hash 0.820;
   re-gate chunking defaults per fragmentation.md (findings still
   UNVERIFIED — verification workflow re-run also outstanding).
2. **Configure a maintenance runner** (`[maintenance] runner = ["claude",
   "-p", "{prompt}", ...]` + job cadences) — the scheduler, scoped tokens,
   harvest queue, and toolbox-served prompts are all live but no runner is
   configured on this host yet.
3. **Async access-count bump** off the think read path (documented deferral).
4. **Lance store** behind the `Store` seam (`lance` feature) when build cost
   is acceptable.
5. **Runner-side sandbox harness** for re-ground command re-runs (worktree +
   no-network); the daemon serves the provenance split, the runner enforces.

## Picking up

```sh
cargo test --workspace && cargo clippy --workspace --all-targets
systemctl --user status braind          # live on 127.0.0.1:27246
./install.sh                            # full redeploy of this host
cargo test -p brain-embed --features candle -- --ignored --test-threads=1  # model tests
```

Read order: README → DESIGN.md (§3.3, §5.6, §6, §12) → PLAN.md status →
this file. Gotchas: candle integration tests need `--test-threads=1`
(hf-hub lock); bge-m3 CPU inference is slow — use the GPU config; the
daemon reuses `~/.braind/models`, don't clear it casually (2.3GB re-pull).
