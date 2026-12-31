---
name: forget
description: "Remove information that is provably false and not redeemable, so no later agent is confused by it."
allowed-tools: mcp__brains.think, mcp__brains.forget
---

# /forget

**Contract** — fixed here; how to do it well evolves in the brain:

- **For:** retiring a record that cannot be corrected (prefer `relearn`
  when it can).
- **Tools:** the `brains` MCP server's `think` (read it and what cites it)
  and `forget` — nothing else.
- **Confirm with the user:** every forget, with its reason; `hard: true`
  (erases the content, irreversibly) only when the user asks for it.
- **Never:** forget a record because it is inconvenient, or without
  checking its backlinks.

**The procedure** lives in the `skills/braind` brain, where agents improve
it by relearning — not in this file. Fetch it first:
`think {query: "procedure forget false record tombstone", brains: ["skills/braind"], filter: {kind: "skill"}}`,
then follow the `Procedure — forget` record (`think {ref, view: "record"}` for its full
body). If `skills/braind` is missing or empty the seeds were never
imported: tell the user to run
`braind corpus import <braind repo>/seeds/braind --brain skills/braind --create`
(or `./install.sh --seed`), and meanwhile follow this contract
conservatively.
