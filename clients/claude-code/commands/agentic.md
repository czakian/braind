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
   and records the attach set in a charter stub. **Every sub-session inherits
   that full attach set** — plan brain, project brain, the named domain brains,
   toolbox.
3. **Plan for the plan.** The architect's first artifact is the research
   frontier, not a design: phase records tagged `phase/research` naming what
   must be understood, which symbols/APIs need grounding, and the target brain
   for findings. Done criterion: the next stage's packs can be written from
   brain contents alone.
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
   → external review → conformance → done criteria), and record status tags +
   `commit/<short-sha>` via `relearn`. When an epic's dependencies approach
   done, dispatch the architect to decompose it against what execution has
   learned since. At every frontier transition, re-evaluate the attach set:
   focus reports trending `absent` or escalations clustering in one domain mean
   attach what exists (`suggest_brains`) or — for genuinely new territory —
   create a new brain and schedule its seeding as a research phase, then patch
   the charter's attach set via `relearn` so every later dispatch inherits it.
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
   `relearn`. All verified → report each criterion + evidence to the user;
   done is never "all phases completed." A criterion fails → architect does
   gap analysis into new frontier phases traced to it; still failing after two
   gap rounds → back to the user with evidence. A criterion proven wrong
   mid-run → renegotiate with the user; criteria changes supersede the
   charter, never silently reinterpreted. Control state lives on the plan
   brain throughout — a successor session must be able to resume the run from
   records alone.
