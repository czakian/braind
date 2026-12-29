---
name: learn
description: "Cache a hard-won learning or research result in a brain so the next fresh session does not re-derive it — applying the routing test and the data standards."
---

# /skill:learn

**Contract** — fixed here; how to do it well evolves in the brain:

- **For:** claims worth citing later. Exact, changing values go to the
  ledger or a collection (`mcp__brains__plan` / `mcp__brains__state`); bodies of source text are
  `source` records.
- **Tools:** the `brains` MCP server's `mcp__brains__think` (does it exist already?),
  `mcp__brains__learn`, and `mcp__brains__relearn` when it does — nothing else. (The root
  `install.sh` registers the pi MCP servers:
  `pi mcp add brains --env BRAIND_HOME=<braind home> -- braind shim --harness pi`;
  if the tools are absent, that registration or the daemon is missing.)
- **Confirm with the user:** the target brain when no write target is set.
- **Never:** write a near-duplicate, exceed the body cap, or invent
  evidence — cite what you actually read (`record` pointers must resolve).

**The procedure** lives in the `skills/braind` brain, where agents improve
it by relearning — not in this file. Fetch it first:
`mcp__brains__think {query: "procedure learn record routing evidence", brains: ["skills/braind"], filter: {kind: "skill"}}`,
then follow the `Procedure — learn` record (`mcp__brains__think {ref, view: "record"}` for its full
body). If `skills/braind` is missing or empty the seeds were never
imported: tell the user to run
`braind corpus import <braind repo>/seeds/braind --brain skills/braind --create`
(or `./install.sh --seed`), and meanwhile follow this contract
conservatively.
