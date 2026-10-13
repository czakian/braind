---
title: Procedure — create a skill
kind: skill
topics: ["braind/create-skill"]
evidence: [{"type": "command", "ref": "braind:learn {brain: \"skills\", kind: \"skill\", title, body, evidence: [{type: \"command\", ref}], strict: true}", "expect": "a skill record the next agent finds with think skills/"}]
---

A repeatable action, captured once so no agent re-derives it.

1. `think {query: "<the action>", brains: ["skills/"]}` first. If a
   procedure already covers it, `relearn` it (changes + reason) — never a
   near-duplicate.
2. Pick the home: `skills` by default; an existing `skills/<domain>` when
   the procedure clearly belongs there; a new domain brain only when asked
   or when `skills` visibly clusters (offer the move: learn into the new
   home, then forget the old copy with a reason).
3. Write it as steps an agent can execute, under the body cap: the
   command or wire call each step turns on, the expected result, the
   failure modes worth knowing.
4. `learn {kind: skill, strict: true, evidence: [{type: command, ref: the
   runnable command, expect}]}` — a skill owes a runnable command; strict
   refuses one without it.
5. When a step fails or improves in use, `relearn` with the reason, or
   report `outcome: used | misleading | stale`.
