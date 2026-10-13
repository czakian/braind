---
title: Procedure — scheme a plan
kind: skill
topics: ["braind/scheme"]
evidence: [{"type": "command", "ref": "braind:plan {brain: \"plan/<name>\", op: \"add\", item_type, title, description}", "expect": "the first item creates the ledger and its view descriptor"}]
---

Build a plan bundle under `plan/<name>` as the architect (§8.6).

1. Open: `attach {brains: ["plan/<name>"], create: true, description}`.
   Declare the exact-state schema up front — item types, the `data`
   fields, and collections (`state {op: declare, schema, description}`) —
   so executors fill a schema instead of inventing one. Descriptors are
   generated; add hand-written `view` records for the plan's standing
   questions.
2. Run: items via `plan add` with `requires` for the DAG; dispatch by
   `brain` + item id (the agent's first act is `plan get`, which carries
   `related` knowledge); status, refs (commits, records, files) and notes
   flow through `plan update`; `think` over the bundle is the scratch pad.
   The frontier is `plan list {ready: true}`.
3. Complete: distill — learn durable findings into the project brain and
   repeatable processes into `skills` — then `delete` the bundle. Never
   delete without distilling.
