---
title: Procedure — detach brains
kind: skill
topics: ["braind/detach"]
evidence: [{"type": "command", "ref": "braind:detach {brains: [\"<name>\"]}", "expect": "the brain leaves the session's search space"}]
---

Shrink this session's search space.

- `detach {brains: [...]}` removes exact names or prefix subscriptions,
  as attached (detaching `plan/` does not detach an exactly-attached
  `plan/foo`).
- If the write target is no longer covered, it is cleared: `learn` then
  refuses until a brain is named or a new write target attached.
- Detach when a brain's results crowd out the ones you need, or when a
  task moves on; nothing is deleted — `attach` brings it back.
- To retire a partition for good use `delete {brain, confirm: <name>}`
  instead — and only after distilling what it learned.
