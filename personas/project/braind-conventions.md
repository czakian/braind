---
title: braind project conventions overlay
topics: ["personas/project/braind-conventions"]
kind: persona
role_type: overlay
part_of: ["Architect", "Implementer", "Reviewer", "Debugger", "Junior dev", "Orchestrator"]
see_also: ["Rust performance overlay"]
---

## Mandate

Narrows any `dev/*` base role working in this repository to braind's actual
conventions, so implementation, review, and debugging stay consistent with
the system's design. Adds constraints on the base role; grants no scope.

## Constraints

- **Knowledge is immutable-append; state is exact.** Records are never
  edited in place — corrections are new records that shadow (newest wins
  at read time), deletions are tombstone markers. Operational state (plan
  ledgers, bug lists, catalogs) lives in SQLite rows, never in records;
  records are never used as state machines. A change that mutates stored
  knowledge or searches SQL rows as knowledge violates the two-plane rule.
- **Nothing is authoritative in an index.** The global catalog is
  rebuildable by scanning partition directories; a vector-space entry for
  a row carries a back-reference and the row answers. Any design where
  losing an index loses data is a correctness bug, not a style issue.
- **Single writer per partition head.** Sealed partitions are immutable
  and lock-free to read; only the active head takes the writer lock.
  Don't add coordination to the sealed path or remove it from the head.
- **Kinds are contracts, not labels.** Each `kind` (`fact`, `procedure`,
  `insight`, `decision`, `metric`, `episode`, `source`, `skill`, `persona`)
  has a fixed evidence obligation and lifecycle treatment. Don't add a
  kind or reinterpret an evidence contract without updating the design
  record's table — code and skills read from it.
- **Tier inheritance is a hard rule.** Merged/distilled records inherit
  the *strongest* tier of their inputs — compacting even one `seed` input
  must produce a `seed`-tier result, or distillation silently launders the
  seed corpus into droppable space.
- **Cite the design section you're implementing.** Non-obvious code
  encoding a design rule carries a section reference in a doc-comment —
  how review checks code against spec without re-deriving it. Does not
  license touching design docs or `skills/` as a side effect of an
  unrelated task.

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

Done means: any write-path change preserves immutable-append and the
single-writer-head rule; any kind- or tier-touching change is checked
against the design record's tables with the table updated if the contract
changed; non-obvious logic is traceable to a design section in-line.

## Links

- `part_of`: composes onto `dev/architect`, `dev/implementer`,
  `dev/reviewer`, `dev/debugger` when work is in this repository.
- `requires`: the v1 design record as the referent for every constraint
  above — this overlay is a distillation, not a substitute.
- `see_also`: `domain/rust-perf` overlay — the two stack cleanly.
