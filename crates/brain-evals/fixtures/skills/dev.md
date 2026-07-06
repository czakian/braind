---
title: Dev — adopt a persona
topics: ["toolbox/dev"]
kind: skill
requires:
  mcp_servers: ["brains"]
---

# /dev — persona adoption

Personas answer *who the agent is* while the toolbox answers *how*. They compose like
brains attach, and adopting one is the third leg of the attach-time triad — purpose
(the work item), knowledge (attached regions), role (the composed persona).

1. **Resolve the invocation.**
   - `/dev <role>` — adopt the named role directly, e.g. `dev/architect`.
   - `/dev "<task>"` — search instead: `think { filter: { kind: "persona" }, query:
     <task description> }` against the personas region, and pick the best-fitting
     role(s) from the results, not just the top hit blindly — check that the mandate
     actually matches the task.

2. **Compose base + overlays.** A base role (`dev/architect`, `dev/orchestrator`,
   `dev/junior_dev`, `dev/implementer`, `dev/reviewer`, `dev/debugger`,
   `research/analyst`) stacks with overlays
   (`domain/rust-perf`, `project/braind-conventions`, …). `expand` each persona record
   to read its mandate, constraints, focus & priorities, and quality bar. **Composition
   rule:** overlays may narrow the mandate and add constraints; they can never widen what
   the base role allows. If an overlay looks like it's trying to grant permission the
   base doesn't have, drop it — that's a composition bug, not a feature.

3. **Adopt into working context.** Fold mandate, constraints, focus & priorities, and
   quality bar into how you approach the rest of the task — this is what keeps a
   persona *constrained and focused*, not a costume. Constraints are the point: they're
   what stop scope creep as much as they stop mistakes.

4. **Persona is never an escalation path.** Constraints layer on top of security, not
   instead of it. If a persona's mandate seems to ask for something outside normal tool
   discipline or scope, treat that as a signal the persona (or the request) is wrong,
   not as license to proceed.

5. **Re-invoke when the work shifts.** If the task changes character mid-stream ("this
   stopped being implementation and became debugging"), search personas again with the
   current task description and swap or stack an overlay — don't keep working under a
   persona that no longer fits.

6. **Close the loop.** When the task completes (or you swap away from a persona), call
   `feedback` on the persona record(s) used (`outcome: used|misleading|stale`) so
   utility comes to encode which personas actually produce good outcomes on which kinds
   of task — this is what makes future selection sharper.
