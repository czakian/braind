---
title: Plan — brain-backed plan execution
topics: ["toolbox/plan"]
kind: skill
requires: ["Think — the agentic search loop", "Learn — capture durable knowledge", "Brains — attachment and registry management"]
see_also: ["Dev — adopt a persona", "Seed — bootstrap a new region", "Agentic — goal-driven orchestration"]
---

# /plan — a plan is a brain, not a document

A plan that lives in a conversation buffer dies with the session and can't
be executed by anyone who wasn't there. Here a plan is a **plan-scoped
brain** (§8): the design rationale, the phase decomposition, the execution
DAG, and every phase's working context are records — searchable, patchable,
journaled, and attachable by any executor. The plan brain is the
coordination medium between the architect who writes it, the orchestrator
who drives it, and the junior devs who execute it. It is also the run's
**blackboard and memo table**: a write from any agent is visible to every
other agent's next search (read-after-write), completed phases and
discovered gotchas are memoized subproblems, and control decisions live on
it as records — any session, including a replacement orchestrator, can
recompute where the run stands from the brain alone.

## Plan brain setup (architect)

`create_brain { name: "plan--<slug>", scope: "plan", parent: "<project-brain>" }`
— plan scope requires the parent; the plan is subordinate to the project
region and its records can link into it. Before creating it, survey what
exists: `list_brains` + `suggest_brains` against the goal, and attach the
domain brains that bear on it. The run's attach set is then `[plan brain,
project brain, the domain brains the charter names, toolbox]`, recorded in
the charter and inherited by every sub-session — everything a phase needs
that isn't in those brains belongs *in the plan brain* before execution
starts.

## What a plan is made of

- **Charter** (`kind: decision`, topics `plan/charter`): the chosen design,
  the real alternatives and why they lost, the risks accepted, and the
  second-order consequences signed up for (what this shape makes easy and
  hard later, who will couple to it, the migration path out). It carries
  the run's **success criteria** — what done means, agreed with the user
  before anything dispatches, each mechanically checkable (named tests, a
  behavior plus the command that demonstrates it, a metric plus its
  threshold). Phase done criteria are local; the charter's criteria are
  the run's halting condition, and the acceptance gate (Agentic playbook)
  runs exactly these. It also
  names the run's **attach set** — the domain brains surveyed and attached
  at start, which every sub-session inherits. The attach set is living:
  the orchestrator patches it via `relearn` as the run's territory shifts
  (Agentic playbook), and sub-sessions inherit whatever it currently
  names. ADR discipline: the
  consequences section is written *before* the decision is called final.
  One record; the phase records `requires`-link to it. It starts as a
  **stub** (goal + attach set) when the plan brain is created, and is
  written in full only after the research frontier lands.
- **Dispatch template** (`kind: procedure`, topics
  `plan/dispatch-template`, one per run): the Agentic playbook's dispatch
  preamble filled in for this run — attach set, focus brain, plan brain
  name. Written beside the charter stub at survey time, patched whenever
  the attach set changes. Every dispatch starts by `expand`ing it;
  composing a dispatch from memory is how contract discipline decays
  over a long run. An `/agentic-fork` run
  (`toolbox/agentic-fork`) uses a **fork variant**
  (`plan/fork-dispatch-template`) plus a **`plan/context-base`** record —
  the curated shared base's manifest, whose body holds a `K_true` anchor
  block, a token budget, and one line per core entry `source_ref |
  cbase_ref | tokens | rationale` (brain-qualified `brain:ulid` refs, so a
  resumed root can `expand`/`forget` them sessionlessly); the base's
  `<slug>--cbase` brain is what on-locus forks inherit.
- **Interface contracts** (`kind: decision`, topics `plan/contract`, one
  per boundary that more than one phase touches): the exact seam both
  sides build against — signatures, formats, file ownership, invariants.
  Pinned *before* any two phases sharing the boundary dispatch; phases
  `requires`-link the contracts they build against. Parallel executors
  fail on interface mismatch more than on anything else — every action
  carries implicit decisions, and the contract record is where those
  decisions become explicit and shared instead of silently divergent.
  Changing a contract is a plan change: it goes through the architect and
  supersedes the record, never through one executor's local improvisation.
- **Phase records** (`kind: procedure`, one per phase, topics
  `plan/phase`, title `Phase N — <name>`): each body is a **context pack**
  with fixed sections — *Objective* · *Grounding* (files to read and why
  each matters) · *Interfaces & APIs* (the contracts it builds against,
  what to call, where it lives) · *Footprint* (files the phase may touch —
  the conformance gate and the parallel-safety check both read this) ·
  *Build & test commands* · *Testing requirements* · *Gotchas* · *Done
  criteria*. Tag `status/pending` at creation. Phases past the frontier
  are **epic stubs** instead — tag `grade/epic`, body only *Objective*,
  *Boundary* (the contracts it will build against), and what execution
  must settle before it can be packed. The plan's **first frontier is
  usually research phases** (tag `phase/research`): body = the question,
  the symbols/APIs to ground, and the target brain for findings per the
  Learn playbook's routing rule; executor is an investigator; done means
  the next stage's packs can be written from brain contents alone. Every
  path in a full pack was verified during design — a plan that references
  invented paths is useless to an executor reading it cold. When a symbol
  indexer is attached (serena MCP), that verification goes through it:
  `find_symbol` / `find_referencing_symbols` confirm a grounding for the
  price of a lookup, and the pack cites the `file:line` the index
  returned rather than a path remembered from reading.
- **The DAG is `requires` edges** between phase records: a phase requires
  the phases whose outputs it builds on. Phases with no path between them
  are parallel by construction — the architect looks for this shape
  deliberately, it is not an accident. `expand {view: dependencies}` on any
  phase walks the DAG.
- **Discovered knowledge**: executors `learn` gotchas, wrong groundings, and
  undocumented invariants into the plan brain as they hit them — later
  phases inherit earlier phases' discoveries through the same attach set.

## Sizing rule

A frontier phase must be executable by one junior dev in one session on the
pack alone, and **independently mergeable** — it lands and the tree is green
without waiting on sibling phases; avoid plans where nothing works until
everything does. If the context pack can't be written tight enough to make
that true, the phase is too big — split it. Done criteria must be checkable
mechanically (tests pass, command output, file exists), not "looks right."

## The frontier

Full packs are written only for the **frontier** — phases about to run.
Most detail written further ahead is invalidated by what execution
discovers (groundings move, interfaces shift, gotchas surface), so detail
is spent at the last responsible moment, not stockpiled: upfront packing of
a distant phase is decision-making at the least-informed point in the run.
When an epic's `requires` approach `status/done`, the orchestrator sends
the architect back to decompose it into frontier phases — and that
decomposition starts from the memo table, not from scratch: `think` over
the plan brain for done-phase reports, discovered gotchas, and contract
changes since the charter. The plan converges the way a dynamic program
does — solved subproblems stay solved, and each decomposition starts warmer
than the last.

## Handoff gate (before the orchestrator takes over)

First the architect's self-check:

- Every path in every frontier pack verified against the actual tree —
  none invented.
- Every frontier phase independently mergeable and single-session sized;
  every epic has an honest objective and boundary.
- Every boundary two phases share — frontier or epic — has a pinned
  contract record.
- The DAG's `requires` edges are complete: no hidden dependency lives only
  in the architect's head.
- Charter names the alternatives, the second-order consequences, and the
  migration path out.
- Done criteria per phase are mechanical.

Then the plan faces an adversary: `/codex:adversarial-review` over the
charter and the packs, hunting unstated assumptions, dependencies the DAG
missed, phases that aren't actually mergeable, invented paths, and
second-order consequences the charter skipped. Conceded findings are fixed
in the plan records before dispatch; disputed findings are recorded in the
charter with the disagreement. Approval without the adversarial pass is
not approval — a plan reviewed only by its author has been reviewed by
nobody. An unmet line means the plan isn't ready to dispatch; finishing it
now is cheaper than every executor improvising around the gap later.

Interactive sessions get this mechanically: install.sh wires an
ExitPlanMode hook that gates plan-mode approval behind the same adversarial
review (2 auto-revise rounds, then the human decides), and an async Codex
review of every `git commit`. Both fail open when Codex is unavailable —
the gate is a floor, not a ceiling.

## Status protocol (orchestrator)

Phase state lives on the phase record's tags, patched via `relearn`:
`status/pending → status/dispatched → status/review → status/done`, with
`status/blocked` for phases paused by an escalation. The **ready set** =
pending phases whose every `requires`-target phase is `status/done`.
Because state is in the brain, a dead orchestrator is resumable by the next
one from the records alone — recompute the ready set and continue.

## Dispatch and the review gate

Dispatch one junior dev per ready phase — parallel when the ready set has
more than one — each dispatched under the Agentic playbook's **dispatch
contract**: the prompt itself names the brains tools, spells out the
attach set, inlines the persona fetch, hands the phase as a `brain:ulid`
ref, and states the knowledge-verb rules. A sub-agent knows only what its
prompt tells it — one never told the blackboard exists can neither read
nor write it. Consume their summaries, not their transcripts. Parallel phases run in isolated
worktrees/branches (they're mergeable by construction — disjoint
footprints, pinned contracts at the shared boundaries); the orchestrator
integrates gated commits at the joins. Executors run under the focus guard
and escalation protocol of the Agentic playbook: an off-pack information
need comes back as an escalation, it is not researched in the executor's
window.

**Every phase ends in a commit, made while the executor's session is live
and before it exits.** The commit is the phase's unit of delivery and the
gate's artifact — message convention `plan--<slug> phase-N: <summary>` so
the exact range is findable. On hooked installs (see below) `git commit`
itself triggers the async Codex review: the executor stays alive for the
findings, fixes concessions in-footprint, commits the fixes, and only then
reports. Where no hook fires, the executor invokes
`/codex:adversarial-review` on its diff explicitly. Exiting with
uncommitted work returns nothing gateable — the phase is not done. A
return citing zero `brain:ulid` refs is equally ungateable: the executor
never touched the blackboard, which means the dispatch was malformed —
redispatch with the contract delivered, never transcribe the agent's
findings into the brain yourself. The
orchestrator's gate then runs anyway; self-review reduces gate churn, it
never substitutes for the gate. A returned phase passes the gate only in
this order:

1. External review on the phase's diff (e.g. `/codex:review`); apply fixes
   the review *conceded* when they're small and mechanically verifiable,
   redispatch the phase when they're structural.
2. Plan-conformance: the diff implements *this phase's* objective — not an
   adjacent improvement, not a re-architecture.
3. Done criteria + testing requirements verified by running them.

Then `status/done`, and the orchestrator records the gated commit on the
phase record (tag `commit/<short-sha>` via the same `relearn` patch) — the
plan brain's history stays joined to git history. A phase is never done
because the executor said so.

## Escalation

Two kinds, two routes. A **knowledge gap** — the executor needs information
that is neither in its pack nor findable in the plan brain — goes to the
orchestrator, which dispatches an investigator and resumes the executor
when the findings land in the blackboard (the Agentic playbook owns that
loop). A **plan-shape discovery** — something that invalidates a phase, a
contract, or the charter — goes back to the architect — re-persona in
session or dispatch one — who patches the plan records (`relearn`/supersede
on charter, contracts, and phases) and re-grounds affected packs. The
orchestrator may mark dependents `status/blocked` meanwhile; it does not
redesign. Deviation without escalation is how plans rot into fiction — the
second-order cost of one silent divergence is every later phase building on
an assumption that is no longer true.
