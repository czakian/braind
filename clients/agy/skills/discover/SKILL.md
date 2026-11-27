---
name: discover
description: "Rank every brain on this host against the task or working directory and attach the relevant ones (plus skills/), so no other agent's insight is missed."
---

# /discover

**Contract** — fixed here; how to do it well evolves in the brain:

- **For:** finding the partitions that bear on a task.
- **Tools:** the `brains` MCP server only — every call is `call_mcp_tool`
  with `ServerName: brains` and the verb as `ToolName`: `discover`
  (`ToolName: discover`, with `query` or `cwd`, and `attach: <threshold>`),
  `attach` (`ToolName: attach`), and `think` (`ToolName: think`) only to
  fetch the procedure below — nothing else.
- **Confirm with the user:** the ranking and the threshold before
  attaching anything; `skills/` is always included.
- **Never:** attach a brain the user excluded.

**The procedure** lives in the `skills/braind` brain, where agents improve
it by relearning — not in this file. Fetch it first: `call_mcp_tool` with
`ServerName: brains`, `ToolName: think`, arguments
`{query: "procedure discover rank brains attach threshold", brains: ["skills/braind"], filter: {kind: "skill"}}`,
then follow the `Procedure — discover` record (same tool, arguments
`{ref, view: "record"}` for its full body). If `skills/braind` is missing
or empty the seeds were never imported: tell the user to run
`braind corpus import <braind repo>/seeds/braind --brain skills/braind --create`
(or `./install.sh --seed`), and meanwhile follow this contract
conservatively.
