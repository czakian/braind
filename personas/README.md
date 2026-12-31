# personas/

This directory is the **seed corpus** for the `personas` brain (DESIGN-v1
§8.1, §8.5). Nothing here runs at query time: `braind corpus import
personas --brain personas --create` (or `./install.sh --seed`) imports each
file strict, as a `kind: persona` record, `seed` tier. A file longer than
the 600-token body cap runs the ingestion blueprint: the file lands as a
chunked `source` record, and its frontmatter `summary` becomes the persona
record, grounded by `record` evidence on the source's chunk range — the
summary is what an agent finds, the full text one follow away. From then
on the brain is the source of truth: change how a persona behaves with
`/relearn` against the live record; edit files here when reseeding or
adding a starter role (`corpus import --update` revises the records whose
titles already exist, and refuses a file whose `kind` or `tier` differs
from the stored record).

Frontmatter: `title`, `kind: persona`, `topics`, `summary` (required when
the body is over the cap; one JSON string), and `see_also` / `role_type`
(kept for readers, ignored by the importer).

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

Plus a **Links** section in prose: the skills a role runs on (the
`skills` brains — `skills/braind` holds the procedures behind the nine
user-facing skills) and the roles it composes with. Links are prose, not
declared edges: titles do not resolve to entities at authoring time.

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

**Personas are focus, never a security escalation path.** A persona can
make an agent stick to fewer files, fewer tools, a narrower brief — it can
never hand out a brain, a write target, or a tool the session doesn't
already have. If a task genuinely needs broader access, that's a session
decision (`attach`, explicit `brains`), not a persona one.

## Directory layout

```
personas/
  README.md                       this file
  dev/
    architect.md                  base role — designs; owns plan bundles + their ledger DAG
    orchestrator.md               base role — drives a plan: dispatch, gate, escalate
    junior_dev.md                 base role — executes one ledger item (brain + id)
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

The architect → orchestrator → junior_dev triangle: the architect
decomposes the goal into a plan bundle `plan/<name>` (a charter
`decision` record, interface contracts, the declared schema, and a ledger
whose `requires` edges gate dispatch); the orchestrator drives it from the
root session — dispatching the frontier (`plan list {ready: true}`) to
junior devs in parallel where the DAG allows, each as `brain` + item id,
gating every return, sending the architect back to decompose epics, and
routing knowledge-gap escalations (ledger items) to an investigator
(`research/analyst`) before resuming the blocked executor; junior devs
execute exactly one item each under the focus guard, escalating off-pack
needs instead of researching them. Each dispatch is a fresh session whose
first act is `plan get`. At completion the bundle is distilled — durable
findings into the project brain, repeatable processes into `skills` — and
deleted. Adopt any role in-session or dispatch it as a subagent: the plan
outlives any single session's conversation.

`topics` on each record follow the path under `personas/` (e.g.
`personas/dev/architect`), so the taxonomy and the seed corpus stay in
lockstep and `think {filter: {kind: persona}}` scoped to a topic subtree
finds exactly the roles you'd expect from the directory shape.
