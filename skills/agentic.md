---
title: Agentic — goal-driven orchestration
topics: ["toolbox/agentic"]
kind: skill
requires: ["Plan — brain-backed plan execution", "Think — the agentic search loop", "Dev — adopt a persona"]
see_also: ["Learn — capture durable knowledge", "Brains — attachment and registry management"]
---

# /agentic <goal> — one root session drives the whole run

`/agentic` takes a goal and owns it end to end from a single root session
running `dev/orchestrator`. Everything else — design, execution, research —
is dispatched, and every dispatched agent works against the same plan
brain: a blackboard where a write from any agent is visible to every other
agent's next search. The root session's job is control, and control has one
iron law: **the root context stays clean.** It consumes summaries and reads
status from the brain; it never pulls transcripts, diffs, or research dumps
into its own window.

## The loop

1. **Contract the goal.** Before anything runs, the root session nails
   down with the user what done means: **success criteria**, each
   mechanically checkable — named tests that must pass, a behavior plus
   the command that demonstrates it, a metric plus its threshold. A goal
   that can't be made checkable isn't ready to orchestrate — push back
   and refine it with the user until it is. The criteria go into the
   charter stub and become the run's **halting condition**: a goal
   without one is a loop, not a plan.
2. **Survey and attach.** The architect's first act, before any design
   thinking: `list_brains` + `suggest_brains` against the goal, attach the
   domain brains that bear on it, and create the plan brain (Plan
   playbook). The resulting attach set is recorded in the plan brain's
   charter stub and **inherited by every dispatched sub-session** —
   executors, investigators, and the architect itself all work from the
   same brains. A sub-session attached to fewer brains than the run is
   quietly blind to knowledge the run already paid for. Beside the
   charter stub, the architect materializes the **dispatch template**
   (`kind: procedure`, topics `plan/dispatch-template`): the dispatch
   contract's preamble filled in for this run — attach set, focus brain,
   plan brain name. Survey also warms the symbol index: activate the
   run's repo in the indexer (serena `activate_project`) once, here —
   the single server-global activation that serves every sub-agent's
   lookups for the whole run.
3. **Plan for the plan.** The architect's first artifact is not a design —
   it is the **research frontier**: what must be understood before design
   is credible. Unknown subsystems, symbols and APIs to ground, domain
   gaps the survey exposed. These are ordinary phase records (tag
   `phase/research`) whose executors are investigators
   (`research/analyst`), whose deliverable is *records* — groundings, API
   shapes, constraints, routed per the knowledge-flow rules below — and
   whose done criterion is that the next stage's packs can be written
   from brain contents alone. This seeds the plan brain: the knowledge
   base comes up before the design that depends on it.
4. **Research.** Drive the research frontier like any other: dispatch
   investigators per ready phase, in parallel where the questions are
   independent, and gate returns on their done criteria — findings
   actually in the brains, cited, not summarized into a report that dies
   with the session.
5. **Design against the grounded base.** Dispatch the architect back: now
   it writes the charter, pins the interface contracts, packs the build
   frontier, and stubs the epics (Plan playbook) — decomposing from
   knowledge that exists and is searchable, not from optimism. The
   charter binds the DAG to the success criteria: every phase traces to
   a criterion it serves. The adversarial review runs before handoff;
   the root session reads the charter summary, not the design trail.
6. **Drive the frontier.** Compute the ready set from the DAG, dispatch one
   `dev/junior_dev` per ready phase — parallel phases in isolated
   worktrees — and gate returns per the Plan playbook's review gate. When
   an epic's dependencies approach done, dispatch the architect to
   decompose it against the memo table: done-phase reports, discovered
   gotchas, contract drift since the charter. At every frontier
   transition, re-evaluate the attach set (below) before dispatching into
   the next stage.
7. **Handle escalations** (below), then loop to 6 until the DAG is done —
   then run the **acceptance gate** (below). The run halts on verified
   criteria, never on an exhausted DAG.

## The dispatch contract

Inheritance is not ambient — a dispatched sub-agent knows exactly what its
prompt tells it and nothing else, and a sub-agent whose prompt never
mentions the brains cannot inherit anything. Every dispatch prompt the
root composes — executor, investigator, architect alike — opens with the
same preamble:

1. **The daemon exists and how to call it**: the `brains` MCP tools
   (`think`, `expand`, `learn`, `relearn`, `forget`, `feedback`) are the
   run's shared blackboard — a write from any agent is visible to every
   other agent's next search. The prompt gives the tool load as one
   **literal ToolSearch select line naming all six verbs**, to run before
   anything else. Sub-agents execute named affordances at near-perfect
   fidelity and explore almost nothing beyond them: a prompt that names
   only `learn` produces an agent that only writes; a vague "load the
   brains tools" produces an agent that loads one. Name the exact call.
2. **The attach set, spelled out**: the exact brain names to pass as
   `brains:` on every `think`. Static-header clients have no session
   default — an unnamed brain is an unsearched brain.
3. **The persona, as a bootstrap instruction**: `think` the persona title
   on the personas brain, `expand` the hit, adopt its mandate and
   constraints before any work. Sub-agents cannot run slash commands —
   the prompt inlines the fetch instead of saying `/dev`.
4. **The assignment ref**: the phase record (`brain:ulid`) to `expand`
   for the context pack — and the same rule for every record the agent
   must consult: refs to expand, never content pasted whole. A verifier
   handed pasted findings works from a snapshot and writes its verdict
   somewhere new; one handed refs reads the live record and can patch it.
5. **The grounding tools**: when a symbol indexer is installed (serena
   MCP: `get_symbols_overview`, `find_symbol`,
   `find_referencing_symbols`), symbols are grounded through it — not by
   reading whole files end to end. The index answers "what is here and
   who calls it" for the price of a lookup; whole-file reads are for the
   lines the index pointed at. Groundings cite `file:line` either way.
   The indexer's load is given the same way as the brains verbs — a
   **literal ToolSearch select line with exact tool ids** — because the
   write-only-blackboard lesson generalizes: a tool named in prose is a
   tool never loaded, and the load call is part of the name. The root
   activates the run's repo in the indexer once at survey time;
   activation is server-global (one active project per server), so
   sub-agents load and look up, and never activate or onboard — a
   mid-run switch breaks every sibling's lookups.
6. **The knowledge-verb rules, compressed**: `learn` when discovered,
   routed domain-vs-project; `relearn` where the ref's provenance points
   — and a verdict on an existing record **is** a `relearn` of that
   record (confirm, adjust, or supersede), never a parallel record joined
   to it by title convention; `forget` the abjectly false; `think` with
   `focus:` the plan brain, and escalate on
   `absent`-where-the-pack-should-cover instead of researching.
7. **The return shape**: a compressed summary plus `brain:ulid` refs —
   everything durable lands in the brains, not in the final message.

Two structural reinforcements carry parts of this contract without
depending on the composing prompt. The daemon's **tool descriptions**
carry each verb's compressed protocol — routing on `learn`, provenance
and verdict-is-a-relearn on `relearn`, the tombstone doctrine on
`forget`, escalate-on-absent on `think` — so any agent in any client
that loads a verb receives its rules at the moment of use. And on
Claude Code installs, the **`braind-agent` agent type**
(`~/.claude/agents/braind-agent.md`) bakes the standing rules — items 1
and 4–7 — into the sub-agent's system prompt: dispatch with
`subagent_type: "braind-agent"` and the prompt carries only the
run-specifics (persona title, attach set + focus brain, assignment ref,
phase instructions). The `/agentic` command stub carries a paste-ready
full-preamble template for clients without the agent type. Skipping the
contract is how a run ends up with sub-agents that neither read nor
write the blackboard: working from a pasted pack, learning nothing, and
leaving the run's knowledge in transcripts that die with the session.

The contract is also **materialized on the blackboard**: the run's
`plan/dispatch-template` record (written with the charter stub, step 2)
holds the preamble filled in for this run. Dispatching is `expand` the
template plus append the run-specifics — never reconstruction from
memory. Prompt-carried protocol has a half-life: dogfooding watched an
orchestrator hold its improvised contract for twelve dispatches and
then, post-compaction, regress to bare prompts with findings pasted in.
The record cannot forget; the context provably can. Attach-set changes
patch the template alongside the charter, so every later dispatch
carries the current attach set by construction. And the gate backstops
the whole layer: **a sub-agent return citing zero `brain:ulid` refs is
ungateable** — it means the dispatch never delivered the blackboard;
the cure is redispatch with the contract, never transcribing the
agent's findings into the brain yourself (scribing burns exactly the
root context whose exhaustion causes the next drift).

## Dispatch-pack discipline

Hard-won from run post-mortems — a pack is a contract, and these are the
clauses a drifting root drops first:

- **Every branch states its disposition.** A pack that authorizes a
  contingency — a fallback, a retry, an abort — states the commit and
  write-back disposition for *that* branch too, not just the success path.
  Hard-coding "commit and mark done" while a contingency exists sends the
  agent down the fork with no instruction for what to leave behind.
- **Failure-protocol ownership lives in one place.** Who owns a failed
  phase — retry, escalate, or halt — is stated once, in the pack *or* the
  phase record, never split across both. Two half-statements drift into
  opposite polarity (pack says abort, record says continue) and the agent
  obeys whichever it read last.
- **No fire-and-forget long commands.** A long-running command stays in
  the foreground under an explicit timeout, or it arms an explicit monitor
  that re-enters the session on completion. Never lean on an implicit
  completion callback — a backgrounded build with no monitor is a phase
  that silently never reports.
- **Outline a ref before working from it.** `expand { view: "outline" }`
  an assignment or template ref before acting on it — the cheapest read,
  and it catches a truncated or superseded pack before an agent builds on
  half of it (the Chunks view's `more` / `chunks_total` cue is the same
  guard one level down).
- **Serena: no active project is not a different project.** Sub-agents
  never *switch* the active serena project (server-global; a mid-flight
  switch breaks every sibling's lookups). But when serena reports *no*
  active project at all — not a different one — re-activating the run's own
  is safe and required; looking symbols up against nothing grounds nothing.

Harness note, not a discipline: after invoking a Skill / slash-command
mid-session, expect to re-`Read` a file before `Edit` — Claude Code resets
its file-read tracking on Skill invocation, so an `Edit` from stale
tracking refuses until you re-read.

## The attach set is a living decision

The survey at step 1 produced a hypothesis, not a contract. Between stages
— research→design, each epic decomposition, each new frontier — the
orchestrator re-asks one question: *do the attached brains cover what the
next stage needs?* The run generates its own signals:

- Focus reports trending `absent` on needs the packs should cover — the
  knowledge exists nowhere attached.
- Knowledge-gap escalations clustering in one domain — the run is paying
  investigators over and over for what a domain brain should already know.
- The plan's territory shifting: a phase pulls in a technology nobody
  surveyed for, a new repository enters the footprint.

Two moves, one ladder (§8.5). **Attach** what exists: `suggest_brains`
against the next frontier's objectives, read the `why`, attach the best
candidates. **Create** what doesn't: a technology with no domain brain or
a repo with no project brain gets one — created now, and seeded *as a
research phase inserted into the DAG* (Seed playbook), because an
unseeded brain is an empty region that answers nothing; the seeding work
is planned, dispatched, and gated like any other phase.

The symbol index's scope expands on the same ladder. A new repo entering
the footprint gets a project brain *and* a serena project — the root
runs `activate_project` on the new repo's path, which registers,
indexes, and switches to it in one move (one serena project per repo,
mirroring `.braind/brain.toml`; never a directory-wide blob). Because
activation is server-global, the active serena project follows the
frontier: switching is a root-only move made at frontier transitions
alongside the attach-set patch, never mid-flight while sub-agents in the
old repo are still looking up symbols.

Either way, the change lands by patching the charter's attach set via
`relearn` — and the `plan/dispatch-template` record in the same breath —
the charter is the single source of truth for what sub-sessions attach,
and the template is how dispatches read it, so updating both is what
makes inheritance deliver the new brain to every subsequent dispatch. Sessions dispatched under the old
set get the delta at resume or gate time; nobody finishes a run blind to
a brain the run acquired halfway through.

## Knowledge flow

The knowledge verbs run continuously during execution, not as a wrap-up
step, and every write respects provenance:

- **`learn` as you go.** Every grounding, gotcha, and API shape discovered
  mid-phase is written when discovered, routed by the Learn playbook's
  domain-vs-project rule: knowledge that would hold on a different project
  (a technique, an API's behavior) goes to the technology's domain brain;
  the project-specific application goes to the project or plan brain with
  a `requires` edge to the domain record it builds on. A discovery that
  spans both is split, each half in its home brain, linked.
- **`relearn` where it came from.** When execution proves a record wrong,
  the correction lands in the brain that served it — the `brain:ulid` ref
  carries the provenance. Corrections that cross domains land in every
  brain that holds a wrong half, each in its home.
- **`forget` what is abjectly false.** A record asserting something that
  never was (false, not outdated) gets tombstoned in its home brain even
  when that brain is outside the plan — left live it is a trap for every
  future session. Run the Forget playbook's load-bearing check first;
  what depended on it needs correcting too.

## The focus guard

Executors search with `think { focus: "<plan brain>" }`. The response's
focus report is advisory telemetry, deliberately rank-based rather than
threshold-based:

- `leading` — the plan brain answered best; proceed.
- `trailing` — another attached brain answered better. Often benign
  (grounding questions legitimately resolve in the project brain); it
  becomes a drift signal when the results are also irrelevant to the
  phase.
- `absent` — the plan brain contributed nothing. On a need the pack should
  cover, that is the drift signal.

The guard's policy lives in the persona, not the server: an executor that
hits a genuine off-pack information need — a different dependency area, a
question that needs real research, anything where the phase needs the
*summary* but the *search* would flood the window — stops and escalates
instead of researching. A research detour inside an executor's window
dilutes its attention on the phase even when the detour succeeds; the
executor's scarcest resource is focus, and this architecture exists to
protect it. An escalation is cheap and reversible; a polluted context is
neither.

## Escalation → investigator → resume

1. The executor reports the need: the question, why the phase is blocked
   on it, and what it already checked (focus report attached).
2. The orchestrator records it on the plan brain (`kind: episode`, topics
   `plan/escalation`, tagged with the phase) before acting on it — every
   escalation, its cost, and its answer stay visible to successor
   sessions.
3. It dispatches `research/analyst` — the investigator — with the question
   and a **target brain**: plan-specific findings land in the plan brain;
   durable knowledge (a dependency's API shape, a domain fact) lands in
   the project or domain brain where it outlives this plan. The
   investigator works the Think loop, `learn`s findings with citations,
   and returns a compressed summary with refs — a thousand tokens or so,
   never the research trail.
4. The orchestrator resumes the **same executor session** with the summary
   and refs. The executor re-searches the plan brain before continuing:
   the details are one `think`/`expand` away, warm in the blackboard, and
   the phase resumes with its context intact.

A blocked phase's siblings keep running meanwhile — mark it
`status/blocked`, clear on resume.

## Control on the blackboard

Dispatches, gates, escalations, and epic decompositions are recorded on
the plan brain as they happen (status tags and episode records). This is
the blackboard lesson that survived forty years of the architecture: when
control state lives in records instead of one session's memory, the run is
inspectable while alive and resumable when it isn't — a replacement root
session recomputes the ready set, reads the open escalations, and
continues.

## Halting — the acceptance gate

The run halts on evidence, not on exhaustion. When the DAG completes, the
orchestrator runs the acceptance gate: execute every success criterion
from the charter — the named tests, the behavior-demonstrating commands,
the metric checks — and record each result on the charter (`relearn`
patch, evidence attached). Three outcomes:

- **All criteria verified** → report to the user: each criterion, its
  evidence, and what the run learned (which brains grew). Done means
  this, never "all phases completed" — a plan can finish every phase and
  still miss the goal; the criteria *are* the goal.
- **A criterion fails** → gap analysis, not improvisation: the architect
  decomposes the gap into frontier phases that trace to the failing
  criterion, and the loop resumes. Bounded: a criterion still failing
  after two gap-analysis rounds goes back to the user with the evidence —
  grinding on silently burns the run's budget on what may be a
  mis-specified criterion.
- **A criterion becomes unreachable or wrong mid-run** — execution proves
  the goal was mis-stated — → stop and renegotiate with the user.
  Criteria changes supersede the charter (a revised decision is a new
  decision, §10); they are never silently reinterpreted. The user owns
  what done means; the run only owns getting there.

Before the final report, the run **harvests**: sweep the plan brain for
records whose value outlives the plan — a subsystem map, an algorithm
verdict, a gotcha that would hold on the next project — and `learn` each
into the project or domain brain it belongs to (routing rules above),
linked back to its plan-brain source. A plan brain is retired scaffolding;
knowledge left there when the run ends is knowledge the next run pays to
rediscover.

## What this is not

Not a way to parallelize everything: phases run in parallel only when the
DAG has no path between them *and* footprints are disjoint *and* shared
boundaries are pinned contracts. Not a substitute for the review gate:
speed comes from focus and parallelism, never from skipping gates. Not
recursive on research: executors escalate knowledge needs to the root
rather than spawning their own investigators — side-channel research would
bypass the blackboard and leave the run's control record lying about what
the run cost. (A root-directed delegated fork under the Agentic-fork
playbook is routed research, not a side channel — the root authorizes and
records it; the executor still never self-authorizes.) And not a perpetual loop: every phase added mid-run — gap
analysis, epic decomposition, attach-set seeding — traces to a success
criterion; a frontier that grows without tracing to the halting condition
is scope creep with a DAG.
