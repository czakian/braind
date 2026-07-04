# Handoff — braind: the agentic knowledge system, state and remaining vision

**Date:** 2026-07-04 · **Host:** onyx (daemon live, systemd user unit,
candle+CUDA, RTX 4080) · **Tests:** workspace green (14 suites) ·
**Branch:** `claude/v01-retire-substitutions-deploy` (pushed through
`43e82d6`; the knowledge-repo work may still be uncommitted — check
`git status`).

Read this alongside the session memory at
`~/.claude/projects/-home-czakian-code-braind/memory/` (deployment
facts, build gotchas, the reseed ritual, hook-API facts).

---

## Part 1 — What exists and works today

### The daemon (v0.1, substitutions retired)
- brain-core (records/journal WAL/file store), brain-embed (bge-m3 dense
  + answerai-colbert MaxSim, two-stage retrieval §5.3, model-keyed
  vector cache), braind MCP daemon on 127.0.0.1:27246, brainctl.
- Sessionless static-header contract throughout: explicit `brains=` /
  `brain=`, `brain:ulid` refs carry scope. Bearer token at
  `~/.braind/token`; localhost-only; scoped job tokens (§7.3).
- **Build gotcha:** `candle` and `cuda` are separate features — always
  `--features candle,cuda` (cuda alone silently degrades to hash
  retrieval; symptom: `degraded:true` + instant startup).
- **Tool descriptions are protocol-bearing**: learn teaches
  domain-vs-project routing, relearn teaches provenance +
  verdict-is-a-relearn, forget teaches the tombstone doctrine, think
  teaches escalate-on-absent, expand teaches refs-are-live-state. Any
  client that loads a verb gets its rules at the moment of use.
- **Focus telemetry**: `think { focus }` → rank-based leading/trailing/
  absent + margin, advisory-only, computed in shared assemble().

### The /agentic system (corpus + client)
- **Root loop** (skills/agentic.md, 7 steps): contract the goal
  (mechanically checkable success criteria = halting condition) → survey
  & attach (+ dispatch-template record + serena activation) → plan for
  the plan (research frontier) → research → design against grounded base
  → drive the frontier (+ attach-set re-eval) → escalations, then the
  **acceptance gate** (verify every criterion with evidence; bounded gap
  analysis ×2; criteria changes renegotiate with the user) and
  **harvest** (promote plan-brain knowledge that outlives the plan into
  project/domain brains).
- **Plan playbook**: plan brain = blackboard + memo table; charter,
  interface contracts, dispatch template, phase records with epic stubs,
  frontier packing at last responsible moment, status protocol, review
  gate (commit range → external review → conformance → done criteria;
  **zero brain:ulid refs in a return = ungateable**).
- **The dispatch contract** (born from dogfood evidence — see Part 2):
  every dispatch delivers the blackboard via a literal step-zero
  ToolSearch line naming all six brains verbs + the serena select line.
  Preferred: `subagent_type: "braind-agent"`
  (clients/claude-code/agents/braind-agent.md, installed to
  ~/.claude/agents/) carrying the standing rules; fallback: paste
  preamble in the /agentic stub. Per-run half lives as the
  `plan/dispatch-template` record, patched with the charter.
- **Decay countermeasures**: dispatch-guard hook (PreToolUse Agent|Task,
  advisory additionalContext nudge in brain-enabled repos, never
  permissionDecision) and precompact-rearm hook (PreCompact — stdout
  becomes summarizer instructions; pins a "braind control" section into
  the summary). Hook-API facts verified against the client binary:
  PreCompact stdout → context; PostCompact stdout → UI only; SessionStart
  doesn't fire on compaction.
- **Personas** (9): orchestrator (dispatch-from-template, refs-gate,
  attach-set + serena-project stewardship, harvest), architect
  (survey+attach+activate, research-before-charter, contracts, template
  materialization), junior_dev (focus guard, escalate-don't-research,
  routed write-back, pack→plan-brain→symbol-index→raw-code order),
  analyst (investigator; index-confirmed file:line as evidence), plus
  implementer/reviewer/debugger/rust-perf/braind-conventions.
- **Serena integration**: installed by install.sh
  (serena@claude-plugins-official + uvx preflight). Scope model mirrors
  brains: **one serena project per repo** (like .braind/brain.toml),
  activation is server-global → root activates at survey, switches only
  at frontier transitions; sub-agents never activate. This repo is
  registered (project "braind", rust); the whole-home project was
  removed.
- **Codex review loop**: async commit review (PostToolUse) + adversarial
  plan gate (ExitPlanMode, 2 auto-revise rounds then ask). All fail-open
  paths are loud AND neutral (no permissionDecision — the native
  approval prompt always survives). All review findings to date closed.

### The knowledge repo ("knowledge", not "hive")
- **czakian/braind-knowledge** (private), submodule at
  `braind-knowledge/`. Layout per brain:
  `brains/<name>/{manifest.json, records/<ulid>.json,
  tombstones/<ulid>.json, markdown/}`.
- **Server**: `export_brain layout=split` — per-record pretty JSON,
  deterministic manifest (no volatile fields; byte-identical re-export,
  tested). `import_brain mode=reconcile` — checked-in file is
  authoritative for records it contains (git resolution beats
  updated_at, tested), local-only records survive. **Deletions travel as
  tombstones, never file removals.**
- **Tooling**: `knowledge-sync export|import|add` and
  `knowledge-curate [synthesize|dedupe|prune]` (~/.local/bin; HTTP API
  only — never brainctl direct-file while the daemon runs, MRSW).
  post-merge hook on both repos (core.hooksPath →
  clients/git/hooks): pull → submodule update → reconcile import, fails
  soft. Curation = headless `claude -p` restricted to `mcp__brains__*`
  running candidates→judge→apply per §12.1, then exports and opens a PR.
  Weekly systemd timer installed, **not enabled**.
- **Flow**: learn locally → knowledge-sync export → PR (review = the
  share gate; audience=repo already strips transcript-derived records) →
  merge → other hosts pull → hook reconciles → registry discovery via
  suggest_brains because everything imports.

### Live brains on onyx
toolbox (17 skills), personas (9), braind (project), podcast-builder
(project, empty — harvest never ran), plan--podcast-review (120 records,
first dogfood run).

---

## Part 2 — Evidence from the first dogfood run (why things are shaped this way)

The podcast_builder /agentic run (pre-dispatch-contract) produced the
calibration data driving this architecture:
- **Capability is prompt-scoped**: 13/13 sub-agents executed the literal
  ToolSearch string from their prompt byte-identically and loaded
  nothing else → a tool named in prose is a tool never loaded; the load
  call is part of the name.
- **Write-only blackboard**: 111 learn calls, zero think/expand across
  12 sub-agents; verdicts became parallel records instead of relearns;
  project brain ended with 0 records (no harvest).
- **Prompt-carried protocol decays**: the orchestrator improvised a
  decent contract, held it ~12 dispatches, and regressed to bare pasted
  prompts post-compaction → invariants must live in surfaces that
  re-present themselves (record, agent type, hooks, tool descriptions).

---

## Part 3 — Remaining work to fully realize the vision

Ordered roughly by leverage; items 1–3 are the near-term spine.

1. **Dogfood /agentic v2 (the validation gate for everything above).**
   Fresh session, real goal, full stack. Watch for: dispatch-template
   record created beside the charter; sub-agents loading both tool sets
   and *reading* the blackboard (think/expand > 0); verdicts as relearns;
   refs in every return; escalation→investigator→resume actually firing;
   serena find_symbol replacing whole-file reads; acceptance gate
   halting on criteria; harvest populating project/domain brains.
   Collect focus-report margins for future calibration. Fix what breaks;
   feed lessons back through the reseed ritual.

2. **Maintenance scheduler (DESIGN Phase 4/M4) — the flywheel.**
   `[maintenance]` config is parsed but nothing consumes it; the
   in-daemon tokio cron does not exist. Build: cadence parsing, runner
   spawn (`claude -p {prompt}` template), job prompts fetched from
   toolbox skills, scoped job tokens, per-job timeout/jitter/one-per-
   brain/paused. Until then `knowledge-curate` is the interim runner.
   Wire **promote** end-to-end: project-brain candidates → domain brain
   → knowledge-sync export → PR (the local-compaction vs shared-curation
   split the vision calls for). Harvest hooks (§10.1 Stop/PreCompact
   enqueue → headless harvester) and the dream cycle (§12.6 nightly
   transcript backstop) belong to this phase too.

3. **Grow the knowledge repo into a real hive mind.**
   - Seed the first domain brains via /seed: s3, kinesis, ebpf,
     perfetto — whatever the next real project needs first.
   - Teach the corpus the knowledge-repo story: Learn's routing step
     should name tracked domain brains as the destination; Brains
     playbook gets the sync/PR loop; then the reseed ritual.
   - GitHub Actions curation variant once the format has soaked
     (build braind in CI, import, candidates, claude via API key
     secret, PR; accept CPU-embed ranking or cache models).
   - Decide public vs private for braind-knowledge.
   - Multi-host proof: run install.sh on a second machine, learn
     something, PR it, pull on onyx, watch reconcile.

4. **SessionStart triad (§10.1–§10.2).** Interactive sessions should
   start attached (repo-walk auto-attach), with the default persona and
   purpose delivered in one handshake — today that's manual via stubs.
   The SessionStart hook emits additionalContext (verified supported).

5. **Async I/O sweep (user-requested).** export/import/import_corpus do
   std::fs inside async fns; now that post-merge imports are routine,
   wrap them in spawn_blocking (tokio::fs-style). Deliberately NOT
   tokio-uring: separate non-Send runtime that doesn't compose with
   axum, Linux-only/seccomp-hostile, and braind's I/O is fsync-bound
   journal appends where uring buys nothing. Journal write-then-fsync
   ordering is correctness (§6) — keep it straight-line.

6. **Deferred gap personas** — security-auditor, test-engineer,
   performance-engineer, SRE. Deferred until /agentic landed; it has.
   Revisit after dogfood v2 shows which gaps actually bite.

7. **Lance store (the M-later item).** Swap the file store behind the
   Store seam for LanceDB; the §5 retrieval contract and journal
   semantics are designed to survive the swap. Revisit scale targets
   once real brains exceed a few thousand records.

8. **Docs debt.** DESIGN.md §11.2/§11.3 don't yet describe layout=split
   / mode=reconcile; README + clients/claude-code/README need the
   knowledge-repo and dispatch-contract story; PLAN.md status column is
   stale.

9. **Process/PR.** Open the PR to main for
   `claude/v01-retire-substitutions-deploy` (never requested yet); the
   branch carries the whole arc from v0.1 through the knowledge repo.

### Standing invariants (do not regress)
- Fail-open must be **loud and neutral** — never permissionDecision from
  a skipped gate, never a silent skip.
- The reseed ritual: agentic.md/plan.md always forget+reimport together;
  any persona edit = full 9-wipe; collect fresh ULIDs via think first.
- Hard-delete only for secrets/wrong-brain/explicit request; abjectly
  false = tombstone. Knowledge-repo deletions = tombstones, only.
- Token stays out of argv and out of git; audience=repo filter guards
  every export that leaves the host.
- Verify hook events against the client binary before wiring; smoke
  tests validate scripts, not event bindings.
