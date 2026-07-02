---
description: Agentic search loop — decompose, search, hop on leads, widen, synthesize with citations
allowed-tools: mcp__brains__think, mcp__brains__expand, mcp__brains__suggest_brains, mcp__brains__attach_brains, mcp__brains__feedback, mcp__brains__learn
---

## Primary path — fetch live playbook (daemon connected)

1. Call `mcp__brains__think` with `query: "think agentic search loop"`,
   `filter: {kind: "skill", topics: ["toolbox/think"]}`, `brains: ["toolbox"]`.
2. `mcp__brains__expand` the top result to get the full body.
3. Follow the fetched playbook exactly — it is the current source of truth.

If the tool call fails or returns no results, use the **fallback playbook** below.

---

## Fallback playbook — daemon unreachable or toolbox empty

`mcp__brains__think` (the tool) is one two-stage retrieval call.  `/think` (this skill)
is the loop the agent drives on top of it — the server supplies fast mechanics and honest
signals; you supply judgment about where to look next and what to trust.

**NOTE — static-header constraint:** Claude Code MCP sends fixed headers; there is no
per-session brain context.  Always pass `brains: [<list from additionalContext>]`
explicitly to every `mcp__brains__think` call.  If no brains are known, call
`mcp__brains__attach_brains { auto: true, cwd: "<cwd>" }` first.

1. **Decompose.** Turn the question into a small number of retrieval-friendly queries
   rather than one vague one.

2. **Search.** Call `mcp__brains__think { query, n?, brains: [...], filter?: { kind,
   topics, tags, min_confidence }, budget_tokens?, cursor?, include_stale? }` for each
   query.  Results are **envelopes** — title, kind, topics, brain attribution, score,
   confidence/staleness flags, an excerpt, and **leads** — not full documents.  Do not
   request a larger `budget_tokens` than you need.

3. **Hop on leads.** Every envelope carries leads: the hit's `links` (dependency edges in
   both directions, including unresolved edges into unattached brains), its supersede
   chain, neighbors sharing evidence or tags, and per-brain coverage stats.  Follow the
   load-bearing ones for the question; not every one.

4. **Go deeper with `mcp__brains__expand`, not a broader search**, once an envelope says
   the answer lives inside one document:
   - `expand { id, view: "outline" }` → document heading tree with chunk counts.
   - `expand { id, section: "..." }` → one section's chunks.
   - `expand { id, chunk, dir, n }` → neighbors around a hit chunk.
   - `expand { id, view: "dependencies", depth: 1 }` → `requires`/`produces` closure.
   Use `mcp__brains__think { within: { record: id } | { topic: path } }` for scoped
   re-search inside one document or taxonomy subtree.

5. **Widen when coverage is weak.** If results are thin or per-brain coverage shows a gap,
   call `mcp__brains__suggest_brains { query | task }`, read the `why` for each candidate,
   attach the best-ranked one with `mcp__brains__attach_brains`, and re-search.

6. **Respect the budget.** Check `truncated` in results — if true, page deeper with the
   returned `cursor` rather than assuming you saw everything.

7. **Synthesize with citations**, e.g. `[perf:01J9Z…]`, and call out anything cited
   despite being flagged stale or low-confidence — never let a shaky record pass as fact.

8. **Reinforce.** Call `mcp__brains__feedback { ids, outcome: used|misleading|stale,
   note? }` for the records that mattered, including those that misled you.  This is the
   raw material for the utility ranking prior.

9. **Write back non-obvious syntheses.** If the answer required real synthesis across
   records, offer to `mcp__brains__learn` it (`kind: "insight"`,
   `evidence: [{type: "synthesized-from", ref: "<id>"}]`) so the next search on this
   topic starts warm.
