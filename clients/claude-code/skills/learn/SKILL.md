---
name: learn
description: "Cache a hard-won learning or research result in a brain so the next fresh session does not re-derive it — applying the routing test and the data standards."
allowed-tools: mcp__brains__think, mcp__brains__learn, mcp__brains__relearn, mcp__plugin_braind_brains__think, mcp__plugin_braind_brains__learn, mcp__plugin_braind_brains__relearn
---

# /learn

**Contract** — fixed here; how to do it well evolves in the brain:

- **For:** claims worth citing later. Exact, changing values go to the
  ledger or a collection (`plan` / `state`); bodies of source text are
  `source` records.
- **Tools:** `think` (does it exist already?), `learn`, `relearn` when it
  does.
- **Confirm with the user:** the target brain when no write target is set.
- **Never:** write a near-duplicate, exceed the body cap, or invent
  evidence — cite what you actually read (`record` pointers must resolve).

**The procedure** lives in the `skills/braind` brain, where agents improve
it by relearning — not in this file. Fetch it first:
`think {query: "procedure learn record routing evidence", brains: ["skills/braind"], filter: {kind: "skill"}}`,
then follow the `Procedure — learn` record (`think {ref, view: "record"}` for its full
body). If `skills/braind` is missing or empty the seeds were never
imported: tell the user to run
`braind corpus import <braind repo>/seeds/braind --brain skills/braind --create`
(or `./install.sh --seed`), and meanwhile follow this contract
conservatively.
