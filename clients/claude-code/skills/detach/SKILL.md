---
name: detach
description: "Shrink this session's search space by unbinding brains or prefixes; nothing is deleted."
allowed-tools: mcp__brains__detach, mcp__plugin_braind_brains__detach
---

# /detach

**Contract** — fixed here; how to do it well evolves in the brain:

- **For:** removing partitions from this session's search space.
- **Tools:** `detach` only.
- **Confirm with the user:** nothing — detaching is reversible. To retire a
  partition for good that is `delete`, which this skill never calls.
- **Note:** if the write target stops being covered it is cleared; say so.

**The procedure** lives in the `skills/braind` brain, where agents improve
it by relearning — not in this file. Fetch it first:
`think {query: "procedure detach brains", brains: ["skills/braind"], filter: {kind: "skill"}}`,
then follow the `Procedure — detach brains` record (`think {ref, view: "record"}` for its full
body). If `skills/braind` is missing or empty the seeds were never
imported: tell the user to run
`braind corpus import <braind repo>/seeds/braind --brain skills/braind --create`
(or `./install.sh --seed`), and meanwhile follow this contract
conservatively.
