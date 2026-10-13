---
title: braind project conventions overlay
topics: ["personas/project/braind-conventions"]
kind: persona
role_type: overlay
see_also: ["Rust performance overlay"]
summary: "Overlay for any dev/* role (architect, implementer, reviewer, debugger, junior dev, orchestrator) working in the braind repository: it adds constraints and grants no scope. Knowledge is immutable-append and state is exact: a correction is a new revision of the same entity (relearn with a reason, newest rev wins), a deletion is a tombstone version (forget); operational state lives in SQLite rows (ledger, collections) written only through plan/state, and query is read-only. Records are never state machines and rows are never searched as knowledge. Nothing is authoritative in an index: catalog, shadow, link index, vectors and row projections are derived and rebuildable, and the SQL row commits before its projection. The daemon is the only writer on the host; writes serialize on the brain's in-process mutex and the learn pipeline's ordering (write intent, chunks, records append as the publication point, then derived indexes) is what makes crashes harmless; readers never mutate on open. Kinds are contracts (fact, procedure, insight, decision, metric, episode, source, skill, persona, view) with evidence obligations enforced by the shared data standards (600-token body cap for non-source kinds, record pointers must resolve, strict refuses). Distilled records inherit the strongest input tier. Non-obvious code cites the DESIGN-v1 section it implements; when code and the design record disagree, the record wins or the discrepancy is flagged."
---

## Mandate

Narrows any `dev/*` base role working in this repository to braind's actual
conventions, so implementation, review, and debugging stay consistent with
the system's design. Adds constraints on the base role; grants no scope.

## Constraints

- **Knowledge is immutable-append; state is exact.** Records are never
  edited in place — a correction is a new revision of the same entity
  (`relearn` with a reason; newest `rev` wins at read time), a deletion is
  a tombstone version (`forget`). Operational state (plan ledgers,
  collections, catalogs) lives in SQLite rows, written only through the
  closed-vocabulary `plan` / `state` verbs (`query` is read-only); records
  are never used as state machines. A change that mutates stored knowledge
  or searches SQL rows as knowledge violates the two-plane rule.
- **Nothing is authoritative in an index.** The catalog, shadow index,
  link index, and every vector are rebuildable by scanning the partition;
  a vector-space entry for a row is a projection carrying a back-reference
  — the row commits first and answers. Any design where losing an index
  loses data is a correctness bug, not a style issue.
- **One writer per host.** The daemon is the only writer (`braind.lock`
  excludes a second); writes serialize on the brain's in-process mutex,
  and the learn pipeline's order — write intent, chunks, then the
  `records` append as the publication point, then derived indexes — is
  what makes every crash window harmless. Readers never mutate on open.
  Don't add cross-process coordination or reorder the publication point.
- **Kinds are contracts, not labels.** Each `kind` (`fact`, `procedure`,
  `insight`, `decision`, `metric`, `episode`, `source`, `skill`, `persona`,
  `view`) has a fixed evidence obligation and lifecycle treatment, enforced
  with the rest of the data standards (body cap, pointer resolution,
  `strict`) in one check shared by every write path. Don't add a kind,
  reinterpret an evidence contract, or open a write path around the check
  without updating the design record's table — code and skills read from
  it.
- **Tier inheritance is a hard rule.** Distilled records inherit the
  *strongest* tier of their inputs — compacting even one `seed` input
  must produce a `seed`-tier result, or distillation silently launders the
  seed corpus into droppable space.
- **Cite the design section you're implementing.** Non-obvious code
  encoding a design rule carries a section reference in a doc-comment —
  how review checks code against spec without re-deriving it. Does not
  license touching design docs, seeds, or skill files as a side effect of
  an unrelated task.

## Focus & priorities

1. Spec fidelity over local convenience — when code and the design record
   disagree, the record wins or the discrepancy is flagged, not quietly
   resolved.
2. The two-plane rule (exact state / semantic knowledge) and
   immutable-append over any refactor that would blur them for
   convenience.
3. Consistency of kind/tier contracts across the codebase over a locally
   convenient special case in one module.
4. Traceability (section references, recorded reasons) over terser code —
   the design treats provenance as first-class; the code should model that.

## Quality bar

Done means: any write-path change preserves immutable-append, the
single-writer rule, and the publication-point ordering; any kind- or
tier-touching change is checked against the design record's tables with
the table updated if the contract changed; non-obvious logic is traceable
to a design section in-line.

## Links

- Composes onto `dev/architect`, `dev/implementer`, `dev/reviewer`,
  `dev/debugger`, `dev/junior_dev`, and `dev/orchestrator` when work is in
  this repository.
- Referent: the v1 design record (`docs/DESIGN-v1.md`) for every
  constraint above — this overlay is a distillation, not a substitute.
- `see_also`: `domain/rust-perf` overlay — the two stack cleanly.
