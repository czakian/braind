---
name: attach
description: "Compose this session's search space: bind brains or prefixes (plan/, skills/), set the default learn target, create a missing brain."
---

# /skill:attach

**Contract** — fixed here; how to do it well evolves in the brain:

- **For:** choosing which partitions this session's `mcp__brains__think` searches and
  where `mcp__brains__learn` writes by default.
- **Tools:** the `brains` MCP server's `mcp__brains__attach`, and `mcp__brains__discover` to find
  names — nothing else.
- **Confirm with the user:** creating a brain that does not exist
  (`create: true`) and its description.
- **Never:** rely on attachments in a dispatched sub-agent — it shares the
  parent's transport session; pass explicit `brains` / `brain` instead.

**The procedure** lives in the `skills/braind` brain, where agents improve
it by relearning — not in this file. Fetch it first:
`mcp__brains__think {query: "procedure attach brains search space", brains: ["skills/braind"], filter: {kind: "skill"}}`,
then follow the `Procedure — attach brains` record (`mcp__brains__think {ref, view: "record"}` for its full
body). If `skills/braind` is missing or empty the seeds were never
imported: tell the user to run
`braind corpus import <braind repo>/seeds/braind --brain skills/braind --create`
(or `./install.sh --seed`), and meanwhile follow this contract
conservatively.
