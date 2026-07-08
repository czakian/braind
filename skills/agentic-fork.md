---
title: Agentic (fork) — curated-base lateral orchestration
topics: ["toolbox/agentic-fork"]
kind: skill
requires: ["Plan — brain-backed plan execution", "Think — the agentic search loop", "Dev — adopt a persona"]
see_also: ["Agentic — goal-driven orchestration", "Learn — capture durable knowledge"]
---

# /agentic-fork <goal> — the /agentic loop with dilution-aware dispatch

`/agentic-fork` runs the `/agentic` loop (contract → survey → research →
design → drive the frontier → escalate → acceptance gate) unchanged, except
for **how it dispatches**. Instead of always spawning a context-isolated
`braind-agent`, the root **routes** each unit of work by two measurable
signals — is it *on-locus*, and is the shared base *within its token budget* —
and picks between a **fork** (reuses the parent's context), a **fresh
`braind-agent`** (clean, minimal pack), or **keeping** the work in-context.
Everything not about dispatch — the iron laws of the loop, the gate, the
knowledge verbs — is exactly `toolbox/agentic`; consult it for the rest. Where
this playbook and `toolbox/agentic` (or `dev/orchestrator`) disagree about
dispatch, **this playbook wins** (the override, below).

## The one correction that shapes everything

A fork **inherits the parent's full window** — so it cannot *reduce* a
sub-agent's attention dilution; it copies it. Fork buys **context reuse**
(the sub-agent skips re-reading what the root already grounded), never focus.
**Accuracy comes from keeping the shared base small (curation) and sending
divergent work to a FRESH agent with a minimal pack.** A fork off a bloated
root propagates the bloat. So curation is the accuracy lever; fork is only
safe once curation has kept the base tight.

(The attention-entropy / KV-cache theory that motivates this lives *inside* a
model's inference and is not readable here. It is the *why*; the routing below
is the *what*, on signals the orchestrator can actually compute.)

## The curated base — a plan-scoped brain plus a manifest

At survey, alongside the plan brain, stand up the shared base:

- **`<slug>--cbase` brain** (scope `plan`, `parent:` the project brain). Its
  records are the materialized core the root holds in-window and forks inherit.
  Create it **idempotently** — `list_brains` first and reuse if present
  (resume/retry must not fail). Name it from the plan brain's own `<slug>`
  (`plan--<slug>`), truncated so `<slug>--cbase` is `[a-z0-9_-]`, ≤64 chars.
- **`plan/context-base` record** (`kind: procedure`, in the plan brain) — the
  **body is the source of truth**: an anchor block of `K_true` refs (charter,
  success criteria, pinned interface contracts — never evicted), the base
  **token budget**, and one line per core entry: `source_ref | cbase_ref |
  tokens | rationale`, where each ref is **brain-qualified** (`<brain>:<ulid>`,
  e.g. `plan--slug:01ABC… | slug--cbase:01DEF…`) — on static-header clients
  `expand`/`forget` resolve sessionlessly only from `brain:ulid` refs, and this
  body is what a resumed root rebuilds from. The brain can't be enumerated
  (`list_brains`/`brain_status` give counts; `think` is top-N search), so this
  body is the enumerable truth; `<slug>--cbase` is a rebuildable index. Base
  size = Σ `tokens` over the body lines — the budget signal.

**Materialize** (root only, read-modify-write): `learn` the record into
`<slug>--cbase` (capture the returned id — it may be a `duplicate_of`, still
the usable index id — and store it brain-qualified: `<slug>--cbase:<ulid>`),
then re-read `plan/context-base` and `relearn` its body with the new
`source_ref | cbase_ref | tokens | rationale` line. **Evict**: drop the body
line, then `forget` the cbase ref **only if no other line still references it**
(refcount scan — `duplicate_of` collapse can share one index record).

## Routing — four actions on computable signals

Per ready phase, read the **category** of `think {query:<phase>,
focus:"<slug>--cbase", brains:[..., "<slug>--cbase"]}` (the focus brain must be
in `brains:`), and the **base size** vs its budget. Route on the category
(`leading`/`trailing`/`absent`) — never on the advisory `margin`.

- **Keep in-context** — `leading` and the base is well under budget: trivial
  on-locus micro-work the root can do without a dispatch.
- **FORK** — a **plan-DAG successor on the same locus** (`focus` ≠ `absent`)
  **and** the base under budget: `subagent_type:"fork"`. The fork inherits the
  materialized core, skips re-grounding it, works its phase, returns a summary.
- **Spawn FRESH `braind-agent`** — work is **off-locus** (`focus:"absent"`)
  **or** the base is **at/over budget** (a fork would inherit the bloat):
  dispatch a clean `braind-agent` with a *minimal* pack per `toolbox/agentic`.
- **Reconcile to `K_true`** — at every plan **stage seam** and on a periodic
  wave cadence: iterate the manifest body vs the anchor, evict drifted/redundant
  core (keep the base novel and under budget), rebuild `<slug>--cbase` from the
  body if it desynced, and manually re-ground any anchor whose source changed in
  the last gated commit range. **Reset** is the **compaction boundary**, not a
  step count.

No borrowed constant is a gate here: surprisal `H_t`, `E[H(A)]`, the security
threshold `τ=0.20`, and the horizon `T≈1000` are motivation, not triggers —
the DAG edges, the token budget, the `focus` category, and compaction are.

## The dispatch override (four clauses)

You run `dev/orchestrator` for its mandate, constraints, and priorities — but
**inline** the persona fetch (`think {query:"Orchestrator",
filter:{kind:"persona"}, brains:["personas"]}` → `expand view:record` → adopt
the body), and **do not expand its `requires:`** (that pulls classic `Agentic`,
whose clean-root/`braind-agent` text contradicts this run). Where the persona
or `toolbox/agentic` say otherwise, this playbook supersedes for dispatch:

1. dispatch via `subagent_type:"fork"` (routed), not always `braind-agent`;
2. the base/dispatch definition is `plan/context-base` + `plan/fork-dispatch-template`, not `plan/dispatch-template`;
3. the root maintains a **curated base**, not a clean window;
4. adopt the persona inline, without `requires`-expansion (this clause).

**Fork is probe-gated.** At survey, attempt one trivial `subagent_type:"fork"`
dispatch; record the result (and the fallback) on the plan brain. If fork is
unavailable, the *same four decisions* run with classic dispatch: on-locus →
a fuller-pack `braind-agent` (no warm inherit); off-locus/over-budget → a
minimal-pack `braind-agent`. The routing logic is primitive-independent.

## Fork-prompt discipline

- **Re-persona first (the morph).** A fork wakes wearing the root's inherited
  persona — the orchestrator, whose constraints *forbid writing feature code*.
  An executor fork left in that persona is paralyzed or conflicted. So every
  fork prompt names the role it must become and makes adoption the first act:
  `think {query:"<persona title>", filter:{kind:"persona"}, brains:["personas"]}`
  → `expand` the hit → adopt its mandate/constraints/focus/quality bar,
  **explicitly superseding the inherited orchestrator persona for this fork**
  (the dynamic re-persona of DESIGN §10.2, driven from the dispatch). Overlays
  stack per the Dev playbook's rule — narrow, never widen.
- **Read-only w.r.t. the manifest.** Only the root writes `plan/context-base`
  (there is no CAS; concurrent `relearn` clobbers). Fork prompts never instruct
  editing it — a fork may `learn`/`relearn` its *own* findings to the plan/
  domain brains, per the knowledge verbs, but not touch the base manifest.
- **Thin.** The fork inherits the base; beyond the re-persona line, its prompt
  carries only the assignment ref (`brain:ulid` to `expand`) and phase
  instructions — direct MCP calls, not slash tokens (a fork, like any
  sub-agent, cannot run slash commands).
- **Shell on demand.** The base is two-tier: the materialized core (full
  content, inherited) plus a signifier shell (refs the root did not materialize).
  A fork `expand`s a shell ref only when its own work needs it (lazy-load).
- **Isolation caveat.** For parallel forks off a non-`main` branch, create the
  worktree explicitly and pass its absolute path — the Agent tool's
  `isolation:"worktree"` bases on `main`, not the checked-out branch. A fork
  runs on the root's model (a `model` override is ignored) — a cost note.

## Write-back gate

Every base or plan `learn` passes the same gate the knowledge verbs already
imply: a verdict on an existing record is a `relearn`/supersede of it, never a
contradicting parallel record; do not commit a record that contradicts `K_true`
(the charter/contracts). Durable knowledge lands in the brains and the base, not
in a fork's final message — which is discarded when it returns.

## End of run

The acceptance gate and harvest are classic `/agentic`: verify every charter
criterion with evidence, then sweep the **plan brain** for knowledge that
outlives the plan and `learn` it home. The **`<slug>--cbase` brain needs no
harvest** — its records are copies whose originals live in the brains the
manifest's `source_ref`s point at; it is disposable scaffolding, like the
worktrees. Leave it (or delete it) once the run reports; never harvest *from*
it.
