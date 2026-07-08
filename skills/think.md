---
title: Think — the agentic search loop
topics: ["toolbox/think"]
kind: skill
requires:
  mcp_servers: ["brains"]
---

# /think — search, hop, widen, synthesize

`think` (the tool) is one two-stage retrieval call. `/think` (the skill) is the loop the
agent drives on top of it (DESIGN §5.5) — the server supplies fast mechanics and honest
signals; you supply judgment about where to look next and what to trust.

1. **Decompose.** Turn the question into a small number of retrieval-friendly queries
   rather than one vague one.

2. **Search.** Call `think { query, n?, brains?, filter?: { kind, topics, tags,
   min_confidence }, budget_tokens?, cursor?, include_stale?, focus? }` for each query.
   Results come back as **envelopes** — title, kind, topics, brain attribution, score,
   confidence/staleness flags, an evidence summary, an excerpt, and **leads** — not full
   documents. That's deliberate (§5.6); don't ask for a bigger `budget_tokens` than you
   actually need to read. Working inside one brain's scope (a plan executor)? Pass
   `focus: "<that brain>"` — the response adds a rank-based focus report
   (`leading`/`trailing`/`absent` + margin), the advisory drift telemetry the Agentic
   playbook's focus guard reads. It informs your escalation judgment; it never blocks
   the search. The report also carries a `locus` block — the daemon's running EMA
   centroid of the focused query stream: `step_drift` (this query vs the stream so
   far), `seam` (that drift broke the stream's own rolling μ+σ boundary — a measured
   semantic phase transition; the Agentic-fork playbook's re-planning cue), and
   `anchor_drift` (the stream vs the brain's manifest centroid, re-pinned whenever
   the manifest is refreshed). All advisory and relative; raw values are not
   comparable across streams.

3. **Hop on leads.** Every envelope carries leads: the hit's `links` (both directions —
   including unresolved edges into unattached brains), its supersede chain, neighbors
   sharing evidence or tags, and per-brain coverage stats. Leads move *sideways* between
   records — follow the ones that look load-bearing for the question, not every one.

4. **Go deeper with `expand`, not a broader search**, once an envelope says the answer
   lives inside one document: `expand { id, view: "outline" }` to see its shape,
   `expand { id, section: "..." }` for one section's chunks, `expand { id, chunk, dir,
   n }` for neighbors around a hit, or `expand { id, view: "dependencies", depth }` to
   pull in the `requires`/`produces` closure. Use `think { within: { record: id } |
   { topic: path } }` for a scoped re-search inside one document or taxonomy subtree.
   `expand`/`within` move *vertically*; leads move *sideways* — use the right one.

5. **Widen when coverage is weak.** If results are thin, low-confidence, or per-brain
   coverage stats show a gap, call `suggest_brains { query | task }`, read the `why` for
   each candidate, and attach the best-ranked one before re-searching. If nothing
   relevant exists anywhere, say so plainly — that's the signal for `/brains` to escalate
   to auto-create, not something `/think` does itself.

6. **Respect the budget.** Check `truncated` — if true, page deeper with the returned
   `cursor` rather than assuming you saw everything above threshold.

7. **Synthesize with citations**, e.g. `[perf:01J9Z…]`, and call out anything you're
   citing despite it being flagged stale or low-confidence — never let a shaky record
   pass as settled fact.

8. **Reinforce.** Call `feedback { ids, outcome: used|misleading|stale, note? }` for the
   records that actually mattered — including the ones that misled you. This is the raw
   material for `utility`; skipping it starves the ranking signal.

9. **Write back non-obvious syntheses.** If the answer required real synthesis across
   records, offer to `learn` it (kind: `insight`, evidence `synthesized-from: [ids]`) so
   the next search on this topic starts warm instead of re-deriving.
