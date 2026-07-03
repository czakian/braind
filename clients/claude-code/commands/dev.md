---
description: Adopt a persona — search personas region, compose base+overlays, constrain focus for the task
allowed-tools: mcp__brains__think, mcp__brains__expand, mcp__brains__feedback, mcp__brains__attach_brains
---

## Primary path — fetch live playbook (daemon connected)

1. Call `mcp__brains__think` with `query: "dev persona adoption role compose"`,
   `filter: {kind: "skill", topics: ["toolbox/dev"]}`, `brains: ["toolbox"]`.
2. `mcp__brains__expand` the top result to get the full body.
3. Follow the fetched playbook exactly — it is the current source of truth.

If the tool call fails or returns no results, use the **fallback playbook** below.

---

## Fallback playbook — daemon unreachable or toolbox empty

Personas answer *who the agent is* while the toolbox answers *how*.  A persona is a
`kind: persona` record in the `personas` region, searchable over MCP (§10.2).

**NOTE — static-header clients:** Claude Code MCP sends fixed headers, so no
session rides your calls — that's fine. Pass `brains: ["personas"]` explicitly to
persona searches, and act on the `brain:ulid` refs think returns (expand/relearn/
feedback all accept them sessionless). No attach_brains call is needed.

1. **Resolve the invocation.**
   - `/dev <role>` → adopt the named role directly, e.g. `dev/architect`.  Call
     `mcp__brains__think { query: "<role>", filter: {kind: "persona"}, brains: ["personas"] }`.
   - `/dev "<task>"` → search instead: same call with the task description as the query.
     Pick the best-fitting role(s) from the results — check that the mandate actually
     matches the task, not just the top-ranked hit.

2. **Compose base + overlays.** A base role (`dev/architect`, `dev/orchestrator`,
   `dev/junior_dev`, `dev/implementer`, `dev/reviewer`, `dev/debugger`,
   `research/analyst`) stacks with overlays
   (`domain/rust-perf`, `project/braind-conventions`, …).  Call
   `mcp__brains__expand { id, view: "dependencies" }` on each persona to pull in its
   `requires` links (toolbox skills it runs on) and `part_of` links (what it composes
   into) — these are real edges; refs listed as unresolved are cross-brain, expand
   them directly by their `brain:ulid` ref.
   **Composition rule: overlays may narrow the mandate and add constraints; they can
   never widen what the base role allows.**  If an overlay looks like it is trying to
   grant permission the base does not have, drop it — that is a composition bug.

3. **Adopt into working context.** Fold mandate, constraints, focus & priorities, and
   quality bar into how you approach the rest of the task.  Constraints are the point —
   they are what stop scope creep and mistakes.

4. **Persona is NEVER an escalation path.** Constraints layer on top of security, not
   instead of it.  If a persona's mandate seems to ask for something outside normal tool
   discipline or scope, treat that as a signal the persona (or the request) is wrong —
   not as license to proceed.

5. **Re-invoke when the work shifts.** If the task changes character mid-stream
   (implementation → debugging), search the personas region again with the current task
   description and swap or stack an overlay.  Do not keep working under a persona that no
   longer fits.

6. **Close the loop.** When the task completes (or you swap away), call
   `mcp__brains__feedback { ids: [<persona_record_ids>], outcome: used|misleading|stale }`
   so utility comes to encode which personas produce good outcomes on which kinds of task.
   This is what makes future selection sharper.
