---
title: Procedure — relearn
kind: skill
topics: ["braind/relearn"]
evidence: [{"type": "command", "ref": "braind:relearn {ref, changes, reason}", "expect": "a new current version (rev + 1); the history stays in the chain view"}]
---

Correct what was learned: missed something, hallucinated, or reality
changed.

- A revision: `relearn {ref, changes: {body?, title?, topics?, tags?,
  confidence?, evidence?, links?, query?}, reason}`. Newest wins; the
  chain (`think {ref, view: chain}`) keeps every version with its title,
  reason and writer, oldest first. The reason is required — it is what
  the next reader trusts.
- An outcome report instead: `relearn {ref, outcome: used | misleading |
  stale, reason?}` — it feeds the utility term, not the record, and keeps
  the reason with the report. Not both at once.
- A revision that cannot be embedded is refused and the current version
  stays searchable: retry it.
- A revision inherits the current evidence; if the stored evidence no
  longer parses or resolves, pass `changes.evidence` to repair it.
- `strict: true` refuses a revision that leaves the kind's evidence
  contract unmet.
- If the claim is simply false and unredeemable, `forget` it instead.
