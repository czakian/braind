---
title: Procedure — learn
kind: skill
topics: ["braind/learn"]
evidence: [{"type": "command", "ref": "braind:learn {title, kind, body, evidence, topics}", "expect": "a new record; refuses a duplicate title, an over-cap body, or unresolved citations"}]
---

Cache a hard-won learning so the next fresh session does not re-derive it.

1. Route it (§8.4): a claim you would cite later → `learn`; a value that
   must be exact and will change → `plan` / `state`; a body of source
   text → `learn {kind: source}`, then summarize.
2. `think` for it first; if it exists, `relearn` instead.
3. Kind is a contract: fact, insight, decision, procedure, metric,
   episode, source, skill, persona, view. Pick what the record asserts.
4. One claim, paragraph-sized (non-source bodies cap at 600 tokens).
5. Evidence to the kind's contract: `file` as `path@sha`, `url`,
   `command`, or `record` — a pointer you read (`brain:entity#a-b`),
   which must resolve. Unmet contracts flag `needs_evidence` and cap
   confidence at 0.5 (seed tier exempt); `strict` refuses instead.
6. Topics are taxonomy paths (`rust/async`); links are `[rel, pointer]`.
7. Read the reply: `search: "deferred"` means `think` cannot find the
   record yet (the embedder failed). The daemon embeds it at the next open
   or write; do not learn it again.
