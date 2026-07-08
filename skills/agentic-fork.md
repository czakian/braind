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

The focus report also carries the daemon's **locus telemetry** — the measured
centroid of the focused query stream (an EMA the daemon maintains; every
routing probe is an observation):

- `step_drift` — this probe vs the stream so far. Raw and uncalibrated;
  compare only within this run's stream.
- `seam: true` — the drift broke the stream's own rolling `μ+σ` boundary: a
  **measured semantic phase transition**, this run's equivalent of the
  surprisal boundary. Not an error — a re-planning cue (below).
- `anchor_drift` — the stream vs the base brain's **manifest centroid** (the
  pinned `K_true`-side reading). A rising trend means attention has been
  sliding away from what the base holds. Refreshing the manifest after
  curation re-pins the anchor — reconciliation and re-pinning are one act.

- **Keep in-context** — `leading` and the base is well under budget: trivial
  on-locus micro-work the root can do without a dispatch.
- **FORK** — a **plan-DAG successor on the same locus** (`focus` ≠ `absent`)
  **and** the base under budget: `subagent_type:"fork"`. The fork inherits the
  materialized core, skips re-grounding it, works its phase, returns a summary.
- **Spawn FRESH `braind-agent`** — work is **off-locus** (`focus:"absent"`)
  **or** the base is **at/over budget** (a fork would inherit the bloat):
  dispatch a clean `braind-agent` with a *minimal* pack per `toolbox/agentic`.
- **Reconcile to `K_true`** — **when the telemetry says so**: a routing probe
  returns `seam: true`, or `anchor_drift` has been rising across probes — plus
  at every plan **stage seam**, with a periodic wave cadence as the fallback
  when telemetry is quiet. Reconcile = iterate the manifest body vs the
  anchor, evict drifted/redundant core (keep the base novel and under budget),
  rebuild `<slug>--cbase` from the body if it desynced, manually re-ground any
  anchor whose source changed in the last gated commit range — then **refresh
  the manifest** (`maintenance {op:"apply", task:"manifest"}` on the base
  brain) to re-pin the anchor to the curated state. **Reset** is the
  **compaction boundary**, not a step count.

No borrowed constant is a gate here: surprisal `H_t`, `E[H(A)]`, the security
threshold `τ=0.20`, and the horizon `T≈1000` are motivation, not triggers —
the DAG edges, the token budget, the `focus` category, the measured
seam/anchor telemetry, and compaction are.

## Dynamic re-planning — telemetry re-optimizes the plan toward the goal

The plan is not a fixed DAG driven to exhaustion. The routing probes are the
orchestrator's **live signals that new information has arrived**, and every
re-planning move they trigger is an **optimization step toward the charter's
success criteria** — the criteria are the objective function; the DAG is only
the current best path to them. A reaction that doesn't improve expected
progress toward a criterion is churn, and a frontier that grows without
tracing to one is scope creep with telemetry (the classic convergence law,
unchanged). Read at every wave:

- **`seam: true` on a probe** — the work's semantics just shifted phase: new
  information about the path. If the seam coincides with a planned stage edge,
  the plan predicted it — proceed. If it arrives **mid-stage**, dispatch the
  architect to re-decompose the affected epic/frontier against the memo table
  (done-phase reports, gotchas, contract drift) — and the re-decomposition's
  gate is the goal: every new phase traces to the criterion it serves, phases
  the new information obsoleted are pruned (`status/obsolete`, reason on the
  record), and the shortest credible path to the criteria wins over the plan's
  original shape. Re-planning is allowed to *shrink* the plan.
- **`anchor_drift` trending up across probes** — attention has slid from what
  the base holds. Ask the goal question first: **is the slide toward the
  criteria or away from them?** New information legitimately re-routes runs —
  a slide toward goal-relevant territory means re-curate the base toward where
  the probes point, attach/create what covers it (`suggest_brains` → create+
  seed as a research phase), and re-pin. A slide *away* from every criterion is
  wandering: reconcile back to `K_true` and re-focus the frontier instead of
  following it.
- **New information can invalidate a criterion itself** — execution proving a
  criterion unreachable or mis-stated is a user conversation (supersede the
  charter, classic law), never a silent reinterpretation and never quiet
  grinding toward a goal the run has learned is wrong.
- **`absent` clustering on needs the packs should cover** — the classic
  escalation signal, unchanged: route investigators, never research in-window.
- **Base at/over budget** — evict before dispatching anything; a fork
  inherited over budget propagates the bloat you measured.

Each reaction lands as records — patched/pruned phases, a re-pinned manifest,
an updated charter attach set — never as silent in-head adjustment: a
successor orchestrator must be able to reconstruct *why the plan moved, and
toward which criterion,* from the blackboard alone (`plan/escalation`
episodes, `relearn`ed phase records with their reasons, the manifest's
refresh history).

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

- **Re-persona first (the morph) — the fork-from-anywhere rule.** A fork
  always wakes wearing **its parent's** persona, and the parent's persona is
  never the fork's job: a root fork wakes as the orchestrator (forbidden to
  write feature code); a delegated lateral fork (below) wakes as `junior_dev`
  (forbidden to research). Either way the fork is paralyzed by its inherited
  constraints until it becomes its own role. So every fork prompt names the
  role and makes adoption the first act:
  `think {query:"<persona title>", filter:{kind:"persona"}, brains:["personas"]}`
  → `expand` the hit → adopt its mandate/constraints/focus/quality bar,
  **explicitly superseding the inherited persona for this fork** (the dynamic
  re-persona of DESIGN §10.2, driven from the dispatch). Overlays stack per
  the Dev playbook's rule — narrow, never widen.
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

## Delegated lateral forks — root-routed research from an executor's context

An executor's escalation sometimes carries a question **entangled with its own
working state** — "given how I've half-built this, which shape does the pinned
contract permit?" — where a fresh investigator's context pack would be a lossy,
expensive reconstruction of state the executor already holds. For exactly that
class, the root has a third routing option beside investigator dispatch:
**direct the escalating executor to fork the researcher from its own window.**

- **When to route this way** (else default to a fresh minimal-pack
  `research/analyst` — isolation is still the accuracy play): the question's
  real context *is* the executor's working state, **and** that executor's
  window is still lean — a lateral fork copies the executor's dilution exactly
  as a root fork copies the root's. General questions (a domain fact, an
  external API, territory outside the executor's window) go to a clean
  investigator, for whom the executor's context would be distractor mass.
- **Protocol.** The root records the `plan/escalation` episode as always, then
  the resume message carries the directive: *"fork `research/analyst` from
  your context: ⟨question⟩; findings → ⟨target brain⟩; return a compressed
  summary + `brain:ulid` refs; do not continue the phase inside the fork."*
  The executor forks; the fork **re-personas first** (the fork-from-anywhere
  rule above — it wakes as `junior_dev`, whose own constraints forbid
  research); findings land in the named brain; the compressed answer returns
  to the executor, which resumes the phase with the answer warm **and reports
  the fork in its phase return** — an unreported lateral fork discovered at
  gate time is a gate failure, same class as an uncommitted phase.
- **What stays fixed.** Executors never fork on their own judgment — the
  classic "not recursive on research" rule binds exactly as before; the *only*
  authorization channel is a root directive, so routing, in-flight dedup, and
  the plan-feedback signal (escalations are the re-planning loop's sensors)
  stay at the root. The depth invariant, stated precisely: **fork
  authorization flows only from the root, and research forks are leaves.**
  An executor that was *itself* fork-dispatched (the common on-locus path)
  may still execute a root-directed lateral fork — `root → executor →
  researcher` is the maximum chain, two links, each root-authorized — but
  the researcher is **terminal**: it never forks or dispatches anything,
  and nothing anywhere forks without a root directive. (The lean-window
  condition above already prices the heavier case: a fork-dispatched
  executor's window carries the base plus its phase work, and the root
  weighs that before directing.) The zero-refs return is ungateable, as
  everywhere. And the capability is probe-gated like every fork: treat an
  executor-side fork as unverified until the run has seen one succeed.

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
