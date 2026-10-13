---
title: Procedure — attach brains
kind: skill
topics: ["braind/attach"]
evidence: [{"type": "command", "ref": "braind:attach {brains: [\"<name>\", \"<prefix>/\"], write: \"<name>\"}", "expect": "think searches the union; learn defaults to the write target"}]
---

Compose this session's search space.

- `attach {brains: [...]}` binds exact names or prefix subscriptions
  (`plan/`, `skills/`); a prefix covers partitions created later.
- `write: <name>` sets the default `learn` target; it must be covered by
  what is attached (checked before anything changes).
- `create: true` creates a named missing brain (never a prefix), with a
  `description` for discover.
- `window: <days>` scopes learned records by age (0 = unbounded); seed
  records and pinned brains ignore windows.
- `auto: true, cwd` attaches the repo's project brain from
  `.braind/brain.toml`.

The session is a default scope, not isolation: dispatched sub-agents share
the parent's transport session, so they must pass explicit `brains` /
`brain` on every call instead of re-attaching.
