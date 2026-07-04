---
description: Drive a goal end to end from a root orchestrator session — plan brain, frontier dispatch, focus-guarded executors, investigator escalations
allowed-tools: mcp__brains__think, mcp__brains__expand, mcp__brains__learn, mcp__brains__relearn, mcp__brains__feedback, mcp__brains__create_brain, mcp__brains__list_brains
---

## Primary path — fetch live playbook (daemon connected)

1. Call `mcp__brains__think` with `query: "agentic goal orchestration root loop"`,
   `filter: {kind: "skill", topics: ["toolbox/agentic"]}`, `brains: ["toolbox"]`.
2. `mcp__brains__expand` the top result to get the full body.
3. Follow the fetched playbook exactly — it is the current source of truth.

If the tool call fails or returns no results, use the **fallback playbook** below.

---

## Dispatch preamble — used on BOTH paths

A sub-agent knows only what its prompt says: one never told the brains
exist can neither read nor write the blackboard.

**Preferred:** dispatch every sub-agent with `subagent_type:
"braind-agent"` — that agent type carries the standing rules below in
its system prompt, so your dispatch prompt only needs the
run-specifics: persona title, attach set + focus brain, assignment
`brain:ulid` ref, and the phase instructions.

**Either way, materialize it:** at survey time the architect writes this
template, filled in for the run, as a `plan/dispatch-template` record
(`kind: procedure`) beside the charter stub. Compose later dispatches by
`expand`ing that record — not from memory (prompt-carried protocol
decays over a long run; patch the record when the attach set changes).

**Fallback** (agent type not installed, or a non-Claude client): open
**every** dispatch prompt — executor, investigator, architect — with
this block, filled in:

```text
STEP ZERO — before anything else, load your knowledge tools with exactly
this call:
  ToolSearch "select:mcp__brains__think,mcp__brains__expand,mcp__brains__learn,mcp__brains__relearn,mcp__brains__forget,mcp__brains__feedback"
These are the "brains" daemon — this run's blackboard: anything you
write is immediately searchable by every other agent, and everything
prior agents learned is one think call away.

- ATTACH SET: pass brains: [<plan-brain>, <project-brain>, <domain
  brains...>, "toolbox"] on every think, plus focus: "<plan-brain>".
  Think BEFORE you work: prior findings, groundings, and contracts are
  already on the blackboard. If the focus report says `absent` on
  something your assignment should cover, STOP and escalate to the
  orchestrator (the question, what you checked, the focus report) —
  never research an off-assignment need yourself.
- PERSONA: first act — think {query: "<persona title>", brains:
  ["personas"]}, expand the top hit, adopt its mandate and constraints.
- ASSIGNMENT: expand brain:<PHASE_ULID> — your context pack; its
  Footprint bounds what you may touch. Records you must consult arrive
  as brain:ulid refs — expand them; they are live state, not snapshots.
- GROUNDING: load the symbol tools with a second literal call —
  ToolSearch "select:mcp__plugin_serena_serena__get_symbols_overview,mcp__plugin_serena_serena__find_symbol,mcp__plugin_serena_serena__find_referencing_symbols,mcp__plugin_serena_serena__search_for_pattern"
  (ids not resolving → ToolSearch "+serena symbol"; serena absent →
  Read/Grep and say so in your report). The project is already
  activated — never call activate_project/onboarding yourself. Ground
  symbols through the index and read only the lines it points at; cite
  file:line from the index — no whole-file reads the index could have
  skipped.
- WRITE-BACK: learn every gotcha/grounding/API shape WHEN DISCOVERED —
  broadly-reusable knowledge → its domain brain; project-specific
  application → <project-or-plan-brain> with a requires link to the
  domain record. A record that proves wrong: relearn it in the brain its
  ref came from — a verdict on an existing record IS a relearn of that
  record (confirm/adjust/supersede), never a new record beside it.
  Abjectly false (never was true) → forget (tombstone) in its home brain.
- RETURN: a compressed summary plus brain:ulid refs. Durable knowledge
  lives in the brains, not in your final message.
```

---

## Fallback playbook — daemon unreachable or toolbox empty

`/agentic <goal>` makes this session the root: it runs `dev/orchestrator` (adopt it
via `/dev orchestrator`) and dispatches everything else. The root context stays
clean — consume summaries, read status from the plan brain, never pull
transcripts, diffs, or research dumps into this window.

**NOTE — static-header clients:** pass `brains:` explicitly on every think and
`brain:` on every learn; `brain:ulid` refs work sessionless.

1. **Contract the goal.** Nail down with the user what done means before
   anything runs: success criteria, each mechanically checkable — named tests,
   a behavior plus the command that demonstrates it, a metric plus threshold.
   Push back until the goal is checkable; the criteria go in the charter stub
   and are the run's halting condition. A goal without one is a loop, not a
   plan.
2. **Survey and attach.** Dispatch `dev/architect` (subagent) with the goal. It
   runs `list_brains` + `suggest_brains`, attaches the domain brains that bear
   on the goal, creates `plan--<slug>` (scope `plan`, parent = project brain),
   and records the attach set in a charter stub (`kind: decision`, topics
   `plan/charter`). **Every sub-session inherits that full attach set** —
   plan brain, project brain, the named domain brains, toolbox — delivered
   by the dispatch preamble above; there is no other channel. Survey also
   warms the symbol index: activate the run's repo in serena
   (`activate_project`) once, here — activation is server-global, so this
   single call serves every sub-agent's lookups for the whole run.
3. **Plan for the plan.** The architect's first artifact is the research
   frontier, not a design: phase records (`kind: procedure`, topics
   `plan/phase`, tag `phase/research`) naming what must be understood, which
   symbols/APIs need grounding, and the target brain for findings. Done
   criterion: the next stage's packs can be written from brain contents alone.
4. **Research.** Dispatch `research/analyst` per ready research phase (parallel
   where independent). Findings land in brains, routed domain-vs-project
   (general technique → domain brain; project-specific application → project/
   plan brain with a `requires` edge to the domain record). Gate on records
   being in the brains, cited — not a report that dies with the session.
5. **Design.** Dispatch the architect back against the grounded base: full
   charter, pinned interface contracts, packed build frontier, epic stubs —
   past its adversarial review before handoff. Read the charter summary only.
6. **Drive the frontier.** Ready set = pending phases whose `requires` are all
   `status/done`. Dispatch one `dev/junior_dev` per ready phase (parallel phases
   in isolated worktrees), gate every return per the Plan playbook (commit range
   → external review → conformance → done criteria; a return citing zero
   `brain:ulid` refs is ungateable — redispatch with the contract, never
   transcribe findings yourself), and record status tags +
   `commit/<short-sha>` via `relearn`. When an epic's dependencies approach
   done, dispatch the architect to decompose it against what execution has
   learned since. At every frontier transition, re-evaluate the attach set:
   focus reports trending `absent` or escalations clustering in one domain mean
   attach what exists (`suggest_brains`) or — for genuinely new territory —
   create a new brain and schedule its seeding as a research phase, then patch
   the charter's attach set via `relearn` so every later dispatch inherits it.
   A new repo entering the footprint also gets a serena project
   (`activate_project` on its path — root-only, at the transition, one serena
   project per repo); the active project follows the frontier.
7. **Route escalations.** Executors search with `think { focus: "<plan brain>" }`
   and escalate off-pack knowledge needs instead of researching them. On an
   escalation: record it (`kind: episode`, topics `plan/escalation`), dispatch
   `research/analyst` with the question and a target brain, then resume the
   *same* executor session with the compressed summary + refs. Mark the phase
   `status/blocked` meanwhile; siblings keep running.
8. **Knowledge flow, throughout.** `learn` discoveries when discovered, routed
   domain-vs-project; `relearn` wrong records in the brain that served them
   (the `brain:ulid` ref carries provenance); tombstone abjectly false records
   in their home brain even outside the plan, load-bearing check first.
9. **Halt at the acceptance gate.** When the DAG completes, execute every
   charter success criterion and record the evidence on the charter via
   `relearn`. All verified → **harvest first**: sweep the plan brain for
   records whose value outlives the plan (subsystem maps, algorithm
   verdicts, reusable gotchas) and `learn` each into the project or domain
   brain it belongs to, linked back — then report each criterion + evidence
   to the user; done is never "all phases completed." A criterion fails → architect does
   gap analysis into new frontier phases traced to it; still failing after two
   gap rounds → back to the user with evidence. A criterion proven wrong
   mid-run → renegotiate with the user; criteria changes supersede the
   charter, never silently reinterpreted. Control state lives on the plan
   brain throughout — a successor session must be able to resume the run from
   records alone.
