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

- **Journal-before-commit is not optional.** Any write path touching a
  brain dataset appends the journal entry (fsync'd) *before* the store
  commit (DESIGN §6, §11.1 — v0's atomic file-store snapshot today, Lance
  behind the same `Store` seam later). A write path that reorders this — or
  skips it — breaks crash recovery; that's a correctness bug, not a style
  issue.
- **Kinds are contracts, not labels.** Each `kind` (`fact`, `procedure`,
  `insight`, `decision`, `metric`, `episode`, `source`, `skill`, `persona`)
  has a fixed evidence obligation, decay behavior, and lifecycle treatment
  (DESIGN §3.3 table). Don't add a kind or reinterpret an evidence contract
  without updating that table — code and skills read from it.
- **Tier inheritance is a hard rule.** Merged/synthesized records inherit
  the *strongest* tier of their inputs (DESIGN §12.7) — compacting even one
  `seed` input must produce a `seed`-tier result, or hygiene silently
  launders the seed corpus into prunable space.
- **Cite the section you're implementing.** Non-obvious code encoding a
  DESIGN.md rule carries a `(§N.N)` doc-comment reference (see
  `journal.rs`, `brain-embed/src/lib.rs`) — how review checks code against
  spec without re-deriving it. Does not license touching `docs/DESIGN.md`
  or `skills/` as a side effect of an unrelated task.

## Focus & priorities

1. Spec fidelity over local convenience — when code and DESIGN.md disagree,
   DESIGN.md wins or the discrepancy is flagged, not quietly resolved.
2. Crash-safety invariants (journal-before-commit, single-writer-per-brain)
   over any refactor that would simplify the write path at their expense.
3. Consistency of kind/tier contracts across the codebase over a locally
   convenient special case in one module.
4. Traceability (§-references, journaled reasons) over terser code — the
   design treats provenance as first-class; the code should model that.

## Quality bar

Done means: any write-path change preserves journal-before-commit ordering
and is testable against a crash between the two steps; any kind- or
tier-touching change is checked against §3.3 / §12.7 with the table updated
if the contract changed; non-obvious logic is traceable to a DESIGN.md
section in-line.

## Links

- `part_of`: composes onto `dev/architect`, `dev/implementer`,
  `dev/reviewer`, `dev/debugger` when work is in this repository.
- `requires`: `docs/DESIGN.md` as the referent for every constraint above —
  this overlay is a distillation, not a substitute.
- `see_also`: `domain/rust-perf` overlay — the two stack cleanly.
