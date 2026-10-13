---
name: attach
description: "Compose this session's search space: bind brains or prefixes (plan/, skills/), set the default learn target, create a missing brain."
allowed-tools: mcp__brains__attach, mcp__brains__discover, mcp__plugin_braind_brains__attach, mcp__plugin_braind_brains__discover
---

# /attach

**Contract** — fixed here; how to do it well evolves in the brain:

- **For:** choosing which partitions this session's `think` searches and
  where `learn` writes by default.
- **Tools:** `attach`, and `discover` to find names.
- **Confirm with the user:** creating a brain that does not exist
  (`create: true`) and its description.
- **Never:** rely on attachments in a dispatched sub-agent — it shares the
  parent's transport session; pass explicit `brains` / `brain` instead.

**The procedure** lives in the `skills/braind` brain, where agents improve
it by relearning — not in this file. Fetch it first:
`think {query: "procedure attach brains search space", brains: ["skills/braind"], filter: {kind: "skill"}}`,
then follow the `Procedure — attach brains` record (`think {ref, view: "record"}` for its full
body). If `skills/braind` is missing or empty the seeds were never
imported: tell the user to run
`braind corpus import <braind repo>/seeds/braind --brain skills/braind --create`
(or `./install.sh --seed`), and meanwhile follow this contract
conservatively.
