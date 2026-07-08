---
description: Drive a goal from a root orchestrator with dilution-aware dispatch — curated shared base, fork on-locus / fresh agent off-locus, focus + token-budget routing
allowed-tools: mcp__brains__think, mcp__brains__expand, mcp__brains__learn, mcp__brains__relearn, mcp__brains__forget, mcp__brains__feedback, mcp__brains__create_brain, mcp__brains__attach_brains, mcp__brains__list_brains, mcp__brains__suggest_brains, mcp__brains__brain_status, mcp__brains__maintenance
---

## Primary path — fetch live playbook (daemon connected)

1. Call `mcp__brains__think` with `query: "agentic fork curated base dilution routing"`,
   `filter: {kind: "skill", topics: ["toolbox/agentic-fork"]}`, `brains: ["toolbox"]`.
2. `mcp__brains__expand` the top result to get the full body.
3. Follow the fetched playbook exactly — it is the current source of truth.

If the tool call fails or returns no results, use the **fallback playbook** below.

---

## Fork dispatch preamble — the delta from classic `/agentic`

`/agentic-fork` is the `/agentic` loop with **dilution-aware dispatch**. The loop, gate,
and knowledge verbs are unchanged (see the `/agentic` command / `toolbox/agentic`); only
these dispatch mechanics differ, and **they supersede** the persona's/`toolbox/agentic`'s
dispatch clauses for this run:

- **Curated base.** At survey, stand up the shared base: create `<slug>--cbase`
  (`scope:"plan"`, `parent:` the project brain) — **idempotently**: `list_brains` first,
  reuse if present. Name it from the plan brain's `<slug>` (truncate so `<slug>--cbase`
  is `[a-z0-9_-]`, ≤64 chars). Write a `plan/context-base` record (`kind:"procedure"`) in
  the plan brain whose **body** is authoritative: a `K_true` anchor block (charter /
  criteria / pinned-contract refs, never evicted), the base **token budget**, and one line
  per core entry `source_ref | cbase_ref | tokens | rationale` — each ref
  **brain-qualified** (`<brain>:<ulid>`): static-header `expand`/`forget` resolve only
  `brain:ulid` refs, and this body is the resume/rebuild source of truth.
- **Materialize/evict (root-only, read-modify-write).** Materialize = `learn` into
  `<slug>--cbase` (capture the returned id, incl. `duplicate_of`, stored brain-qualified
  as `<slug>--cbase:<ulid>`) then re-read `plan/context-base` and `relearn` the merged
  body line. Evict = drop the line, then `forget` the cbase ref **only if no other line
  references it** (refcount scan).
- **Route each ready phase** by the **category** of `think {query:<phase>,
  focus:"<slug>--cbase", brains:[..., "<slug>--cbase"]}` and the base size (Σ body
  `tokens`) vs budget: DAG-successor on-locus (`focus`≠`absent`) **and** under budget →
  `subagent_type:"fork"` (inherits the base); off-locus (`absent`) **or** at/over budget →
  a fresh `braind-agent` with a minimal pack; trivial on-locus → keep. Never gate on the
  advisory `margin`, and never on borrowed constants (`τ=0.20`, `T≈1000`, surprisal).
- **Read the locus telemetry on every probe** (the focus report's `locus` block — the
  daemon tracks the focused query stream's EMA centroid), and treat it as **new
  information to re-optimize the plan toward the charter's success criteria** — the
  criteria are the objective; the DAG is only the current best path. `seam: true`
  mid-stage → dispatch the architect to re-decompose the affected frontier before
  executing into it, gated on the goal: new phases trace to the criterion they serve,
  obsoleted phases are pruned (re-planning may *shrink* the plan). `anchor_drift`
  trending up → ask whether the slide is **toward or away from the criteria**: toward →
  re-curate/attach and re-pin (**refresh the base brain's manifest**, `maintenance
  {op:"apply", task:"manifest"}`); away → reconcile back to `K_true` and re-focus. A
  criterion the new information invalidates → renegotiate with the user (supersede the
  charter, never silently reinterpret). Quiet telemetry → the periodic cadence is the
  fallback. Every reaction lands as records (patched/pruned phases, re-pinned manifest,
  charter attach-set) with the criterion it serves, never in-head.
- **Fork probe + fallback.** At survey, try one trivial `subagent_type:"fork"` dispatch;
  record the result. If unavailable, run the same four decisions with classic
  `braind-agent` dispatch (fuller pack on-locus, minimal pack off-locus).
- **Inline persona, no `requires`.** Adopt `dev/orchestrator` by
  `think {query:"Orchestrator", filter:{kind:"persona"}, brains:["personas"]}` →
  `expand view:record` → adopt the body, **without** expanding its `requires:` (that pulls
  classic `Agentic`). Materialize the run's dispatch contract as `plan/fork-dispatch-template`.
- **Fork prompts re-persona first, are read-only w.r.t. `plan/context-base`, and thin.**
  A fork always wakes wearing **its parent's** persona — a root fork as the orchestrator
  (forbidden to write feature code), a delegated lateral fork as `junior_dev` (forbidden
  to research) — so every fork prompt opens with an inline re-persona: `think
  {query:"<persona title>", filter:{kind:"persona"}, brains:["personas"]}` → `expand` →
  adopt, superseding the inherited persona for this fork. Only the root writes the
  manifest (`relearn` has no CAS). Beyond the re-persona line: assignment ref + phase
  instructions, direct MCP calls, no slash tokens. For parallel forks off a non-`main`
  branch, create the worktree explicitly and pass its absolute path.
- **Escalations gain a third route — the delegated lateral fork.** When an executor's
  escalated question is entangled with its own working state (and that executor's window
  is still lean), the root may direct **that executor** to fork the researcher from its
  own context instead of dispatching a cold investigator: record the `plan/escalation`
  episode as always, then resume the executor with *"fork `research/analyst` from your
  context: ⟨question⟩; findings → ⟨target brain⟩; return summary + refs; do not continue
  the phase inside the fork."* The fork re-personas first; the executor reports the fork
  in its phase return (unreported = gate failure). General/off-window questions still go
  to a fresh minimal-pack analyst. **Executors never fork on their own judgment** — the
  root directive is the only authorization channel, and **research forks are leaves**:
  `root → executor → researcher` is the maximum chain (a fork-dispatched executor may
  still execute a root-directed lateral fork — weigh its heavier window first), and the
  researcher never forks or dispatches anything.

Reconcile the base to `K_true` at every stage seam and on a periodic wave cadence
(evict drifted/redundant core, rebuild `<slug>--cbase` from the manifest body if desynced);
the compaction boundary is the reset.

---

## Fallback playbook — daemon unreachable or toolbox empty

`/agentic-fork <goal>` makes this session the root running `dev/orchestrator` (adopted
inline, no `requires`-expansion) and drives the goal with dilution-aware dispatch.

**NOTE — static-header clients:** pass `brains:` explicitly on every `think` and `brain:`
on every `learn`; `brain:ulid` refs work sessionless. A fork inherits the parent's full
window (context reuse); it does **not** reduce a sub-agent's attention — accuracy comes
from keeping the base small and sending divergent work to a fresh, minimal-pack agent.

1. **Contract the goal.** Nail down mechanically-checkable success criteria with the user;
   they are the charter and the halting condition (as `/agentic`).
2. **Survey + stand up the base.** Dispatch `dev/architect`: `list_brains` +
   `suggest_brains`, attach domain brains, create `plan--<slug>` (scope `plan`, parent =
   project brain) and — idempotently — `<slug>--cbase` (scope `plan`, parent = project
   brain). Record the charter, the `plan/context-base` manifest (anchor block + budget +
   body entries), and the `plan/fork-dispatch-template`. Run the fork probe. Activate the
   repo in serena once.
3. **Research → design → drive the frontier** exactly as `/agentic`, but at each ready
   phase **route** (fork on-locus-under-budget / fresh off-locus-or-over-budget / keep) and
   **curate** the base (materialize gaps, evict redundant/drifted core to hold budget).
   Every fork prompt opens with an inline **re-persona** (executor persona via `think`
   `{kind:"persona"}` → `expand` → adopt) — a fork otherwise wakes wearing the inherited
   orchestrator persona, whose constraints forbid writing feature code.
4. **Reconcile** to `K_true` when the probes' locus telemetry says so (`seam: true`
   mid-stage, `anchor_drift` rising) + at stage seams, cadence as fallback — then refresh
   the base brain's manifest to re-pin the anchor; **gate** every return per the Plan
   playbook (commit range → review → conformance → done criteria; a zero-`brain:ulid`-ref
   return is ungateable). Keep control state on the plan brain.
5. **Halt at the acceptance gate:** verify every success criterion with evidence, harvest
   the plan brain into home brains, report. Done is verified criteria, never an exhausted DAG.
