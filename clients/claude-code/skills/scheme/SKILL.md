---
name: scheme
description: "Build a plan bundle under plan/<name> as the architect: declare the exact-state schema, drive work through the ledger, distill on completion, then delete the bundle."
allowed-tools: mcp__brains__attach, mcp__brains__state, mcp__brains__plan, mcp__brains__think, mcp__brains__learn, mcp__brains__query, mcp__brains__delete, mcp__plugin_braind_brains__attach, mcp__plugin_braind_brains__state, mcp__plugin_braind_brains__plan, mcp__plugin_braind_brains__think, mcp__plugin_braind_brains__learn, mcp__plugin_braind_brains__query, mcp__plugin_braind_brains__delete
---

# /scheme

**Contract** — fixed here; how to do it well evolves in the brain:

- **For:** multi-step work whose state must be exact: the ledger is the
  status bus, `think` over the bundle the scratch pad.
- **Tools:** `attach {create}`, `state {op: declare}` and the rest of
  `state`, `plan`, `think`, `query`, `learn`, and `delete` at the end.
- **Confirm with the user:** the plan's name, its schema (item types,
  `data` fields, collections), and — at completion — what is distilled
  where, before the bundle is deleted.
- **Never:** dispatch work as prose instead of `brain` + item id, or delete
  a bundle before distilling it.

**The procedure** lives in the `skills/braind` brain, where agents improve
it by relearning — not in this file. Fetch it first:
`think {query: "procedure scheme plan bundle ledger architect", brains: ["skills/braind"], filter: {kind: "skill"}}`,
then follow the `Procedure — scheme a plan` record (`think {ref, view: "record"}` for its full
body). If `skills/braind` is missing or empty the seeds were never
imported: tell the user to run
`braind corpus import <braind repo>/seeds/braind --brain skills/braind --create`
(or `./install.sh --seed`), and meanwhile follow this contract
conservatively.
