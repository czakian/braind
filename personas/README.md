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
on, and `part_of` edges for composition. These aren't prose — they're the
edges (§3.3) that get written alongside the record so `expand
{view: dependencies}` can pull a persona in with the playbooks it presupposes.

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
    architect.md                  base role
    implementer.md                base role
    reviewer.md                   base role
    debugger.md                   base role
  research/
    analyst.md                    base role
  domain/
    rust-perf.md                  overlay
  project/
    braind-conventions.md         overlay (this repo's conventions)
```

`topics` on each record follow the path under `personas/` (e.g.
`personas/dev/architect`), so the taxonomy and the seed corpus stay in
lockstep and `think {filter: {kind: persona}}` scoped to a topic subtree
finds exactly the roles you'd expect from the directory shape.
