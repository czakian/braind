---
name: create-skill
description: "Capture a repeatable action as a skill record in the skills brains, so no agent re-derives it — relearning an existing procedure rather than duplicating it."
allowed-tools: mcp__brains__think, mcp__brains__learn, mcp__brains__relearn, mcp__brains__forget, mcp__plugin_braind_brains__think, mcp__plugin_braind_brains__learn, mcp__plugin_braind_brains__relearn, mcp__plugin_braind_brains__forget
---

# /create-skill

**Contract** — fixed here; how to do it well evolves in the brain:

- **For:** a procedure an agent can execute, written once and improved by
  relearning.
- **Tools:** `think` (over `skills/` first), `learn {kind: skill, strict:
  true}`, `relearn`, and `forget` only when moving a skill to a better
  home.
- **Confirm with the user:** the home brain (`skills` by default, a
  `skills/<domain>` when it clearly belongs there, a new domain brain only
  when asked) and any move between brains.
- **Never:** learn a near-duplicate of an existing procedure, or a skill
  without a runnable command as evidence.

**The procedure** lives in the `skills/braind` brain, where agents improve
it by relearning — not in this file. Fetch it first:
`think {query: "procedure create a skill", brains: ["skills/braind"], filter: {kind: "skill"}}`,
then follow the `Procedure — create a skill` record (`think {ref, view: "record"}` for its full
body). If `skills/braind` is missing or empty the seeds were never
imported: tell the user to run
`braind corpus import <braind repo>/seeds/braind --brain skills/braind --create`
(or `./install.sh --seed`), and meanwhile follow this contract
conservatively.
