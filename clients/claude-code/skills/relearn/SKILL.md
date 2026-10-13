---
name: relearn
description: "Correct a record: a revision with a reason (missed something, hallucinated, reality changed), or an outcome report (used, misleading, stale)."
allowed-tools: mcp__brains__think, mcp__brains__relearn, mcp__plugin_braind_brains__think, mcp__plugin_braind_brains__relearn
---

# /relearn

**Contract** — fixed here; how to do it well evolves in the brain:

- **For:** keeping knowledge true. Newest version wins; history stays.
- **Tools:** `think` (find and read the record), `relearn`.
- **Confirm with the user:** revisions to records you did not write in this
  session, with the reason you will record.
- **Never:** revise without a reason, or pass `changes` and `outcome`
  together.

**The procedure** lives in the `skills/braind` brain, where agents improve
it by relearning — not in this file. Fetch it first:
`think {query: "procedure relearn revise record", brains: ["skills/braind"], filter: {kind: "skill"}}`,
then follow the `Procedure — relearn` record (`think {ref, view: "record"}` for its full
body). If `skills/braind` is missing or empty the seeds were never
imported: tell the user to run
`braind corpus import <braind repo>/seeds/braind --brain skills/braind --create`
(or `./install.sh --seed`), and meanwhile follow this contract
conservatively.
