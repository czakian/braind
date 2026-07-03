# personas/

This directory is the **seed corpus** for the `personas` region (DESIGN §10.2,
§12.5). Nothing here runs at query time — at install, `import_corpus` reads
these files and writes each as a `kind: persona` record into the personas
region, `seed`-tier, journaled like any other write. From then on this
directory is a historical snapshot; the region itself (refined by `feedback`,
`relearn`, dream) is the source of truth. If you're changing how a persona
behaves in practice, prefer `/relearn` against the live record — edit files
here only when reseeding or adding a new starter role.

## The attach-time triad

Personas are one leg of a three-part handshake every agent gets on init
(DESIGN §10.2, "the attach-time triad"): **purpose** (the plan or task it's
spawned for), **knowledge** (the brains attached, §8), and **role** (the
composed persona, this directory). SessionStart delivers all three together
for interactive sessions; plan decomposition delivers them per-subagent. A
persona without the other two legs is inert — it's an answer to "who am I"
with no "what for" or "what do I know" attached to it.

## The fixed shape

Every persona record's body has exactly four sections, in this order
(DESIGN §10.2):

1. **Mandate** — what this role is for.
2. **Constraints** — what it must not do: scope limits, tool discipline,
   budget hints. The constraints are the point — a persona exists to keep an
   agent *constrained and focused*, not to flatter it.
3. **Focus & priorities** — what wins when goals tension.
4. **Quality bar** — exit criteria: what "done" means for this role.

Plus a **Links** section: `requires` edges to toolbox skills the role runs
on, and `part_of` edges for composition. These aren't just prose — the
frontmatter declares them as real §3.3 edges, resolved by title at import
time (ULIDs don't exist at authoring time):

```yaml
requires: ["toolbox:Think — the agentic search loop"]   # brain:Title
part_of: ["Implementer", "Reviewer"]                    # bare = this brain
see_also: ["Rust performance overlay"]
```

`import_corpus` resolves each title against the named brain (seed toolbox
before personas so cross-region edges land) and reports what didn't resolve.
The prose Links section stays for human readers — keep the two in sync, and
note declared-but-unseeded targets as "corpus gap" lines rather than
declaring edges that would dangle.

## Composition: base roles + overlays

Personas compose like brains attach. A **base role**
(`dev/architect`, `dev/implementer`, `dev/reviewer`, `dev/debugger`,
`research/analyst`) sets the mandate. **Overlays** (`domain/*`, `project/*`)
layer on top and stack into one effective persona — e.g. `/dev architect` in
this repo yields `dev/architect` + `project/braind-conventions` automatically.

The composition rule keeps stacking safe:

> **Overlays may narrow the mandate and add constraints. They can never
> widen what the base role allows.**

An overlay that grants a base role permission it didn't have is a bug in the
overlay, not a feature — reject it in review. Practically: an overlay's
Constraints section only ever *adds* lines; its Mandate section only ever
*restates a subset* of the base mandate (never expands scope beyond it).

**Personas are focus, never a security escalation path.** Persona
constraints layer on top of the auth/scoping model (§7.3), not underneath
it. A persona can make an agent stick to fewer files, fewer tools, a
narrower brief — it can never hand out a brain attachment, token scope, or
tool the session doesn't already have. If a task genuinely needs broader
access, that's a session/attach decision, not a persona one.

## Directory layout

```
personas/
  README.md                       this file
  dev/
    architect.md                  base role — designs; owns plan brains + phase DAGs
    orchestrator.md               base role — drives a plan: dispatch, gate, escalate
    junior_dev.md                 base role — executes one phase from its context pack
    implementer.md                base role — general implementation outside a plan
    reviewer.md                   base role
    debugger.md                   base role
  research/
    analyst.md                    base role
  domain/
    rust-perf.md                  overlay
  project/
    braind-conventions.md         overlay (this repo's conventions)
```

The architect → orchestrator → junior_dev triangle runs on the toolbox
"Plan — brain-backed plan execution" and "Agentic — goal-driven
orchestration" playbooks: the architect writes a plan *brain* (charter,
interface contracts, phase records whose `requires` edges are the
execution DAG, full context packs on the frontier and epic stubs behind
it), the orchestrator drives the goal from the `/agentic` root session —
dispatching ready phases to junior devs in parallel where the DAG allows,
gating every return, sending the architect back to decompose epics at the
frontier, and routing knowledge-gap escalations to an investigator
(`research/analyst`) before resuming the blocked executor — and junior
devs execute exactly one phase each under the focus guard, escalating
off-pack needs instead of researching them. Adopt any role in-session or
dispatch it as a subagent — both work, since the plan lives in the brain,
not the conversation.

`topics` on each record follow the path under `personas/` (e.g.
`personas/dev/architect`), so the taxonomy and the seed corpus stay in
lockstep and `think {filter: {kind: persona}}` scoped to a topic subtree
finds exactly the roles you'd expect from the directory shape.
