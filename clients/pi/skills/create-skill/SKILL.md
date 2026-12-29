---
name: create-skill
description: "Capture a repeatable action as a skill record in the skills brains, so no agent re-derives it — relearning an existing procedure rather than duplicating it."
---

# /skill:create-skill

**Contract** — fixed here; how to do it well evolves in the brain:

- **For:** a procedure an agent can execute, written once and improved by
  relearning.
- **Tools:** the `brains` MCP server's `mcp__brains__think` (over `skills/` first),
  `mcp__brains__learn {kind: skill, strict: true}`, `mcp__brains__relearn`, and `mcp__brains__forget` only when
  moving a skill to a better home — nothing else.
- **Confirm with the user:** the home brain (`skills` by default, a
  `skills/<domain>` when it clearly belongs there, a new domain brain only
  when asked) and any move between brains.
- **Never:** learn a near-duplicate of an existing procedure, or a skill
  without a runnable command as evidence.

**The procedure** lives in the `skills/braind` brain, where agents improve
it by relearning — not in this file. Fetch it first:
`mcp__brains__think {query: "procedure create a skill", brains: ["skills/braind"], filter: {kind: "skill"}}`,
then follow the `Procedure — create a skill` record (`mcp__brains__think {ref, view: "record"}` for its full
body). If `skills/braind` is missing or empty the seeds were never
imported: tell the user to run
`braind corpus import <braind repo>/seeds/braind --brain skills/braind --create`
(or `./install.sh --seed`), and meanwhile follow this contract
conservatively.
