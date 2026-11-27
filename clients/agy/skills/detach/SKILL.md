---
name: detach
description: "Shrink this session's search space by unbinding brains or prefixes; nothing is deleted."
---

# /detach

**Contract** — fixed here; how to do it well evolves in the brain:

- **For:** removing partitions from this session's search space.
- **Tools:** the `brains` MCP server only — every call is `call_mcp_tool`
  with `ServerName: brains` and the verb as `ToolName`: `detach`
  (`ToolName: detach`), and `think` (`ToolName: think`) only to fetch the
  procedure below — nothing else.
- **Confirm with the user:** nothing — detaching is reversible. To retire a
  partition for good that is `delete`, which this skill never calls.
- **Note:** if the write target stops being covered it is cleared; say so.

**The procedure** lives in the `skills/braind` brain, where agents improve
it by relearning — not in this file. Fetch it first: `call_mcp_tool` with
`ServerName: brains`, `ToolName: think`, arguments
`{query: "procedure detach brains", brains: ["skills/braind"], filter: {kind: "skill"}}`,
then follow the `Procedure — detach brains` record (same tool, arguments
`{ref, view: "record"}` for its full body). If `skills/braind` is missing
or empty the seeds were never imported: tell the user to run
`braind corpus import <braind repo>/seeds/braind --brain skills/braind --create`
(or `./install.sh --seed`), and meanwhile follow this contract
conservatively.
