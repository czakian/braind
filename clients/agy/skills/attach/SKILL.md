---
name: attach
description: "Compose this session's search space: bind brains or prefixes (plan/, skills/), set the default learn target, create a missing brain."
---

# /attach

**Contract** — fixed here; how to do it well evolves in the brain:

- **For:** choosing which partitions this session's `think` searches and
  where `learn` writes by default.
- **Tools:** the `brains` MCP server only — every call is `call_mcp_tool`
  with `ServerName: brains` and the verb as `ToolName`: `attach`
  (`ToolName: attach`), `discover` (`ToolName: discover`) to find names,
  and `think` (`ToolName: think`) only to fetch the procedure below —
  nothing else.
- **Confirm with the user:** creating a brain that does not exist
  (`create: true`) and its description.
- **Never:** rely on attachments in a dispatched sub-agent — it shares the
  parent's transport session; pass explicit `brains` / `brain` instead.

**The procedure** lives in the `skills/braind` brain, where agents improve
it by relearning — not in this file. Fetch it first: `call_mcp_tool` with
`ServerName: brains`, `ToolName: think`, arguments
`{query: "procedure attach brains search space", brains: ["skills/braind"], filter: {kind: "skill"}}`,
then follow the `Procedure — attach brains` record (same tool, arguments
`{ref, view: "record"}` for its full body). If `skills/braind` is missing
or empty the seeds were never imported: tell the user to run
`braind corpus import <braind repo>/seeds/braind --brain skills/braind --create`
(or `./install.sh --seed`), and meanwhile follow this contract
conservatively.
