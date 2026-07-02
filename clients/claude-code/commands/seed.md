---
description: Bootstrap a new brain region — research corpus (NotebookLM) or codebase archaeology
allowed-tools: mcp__brains__think, mcp__brains__learn, mcp__brains__create_brain, mcp__brains__import_corpus, mcp__brains__brain_status, mcp__brains__feedback, mcp__brains__maintenance
---

## Primary path — fetch live playbook (daemon connected)

1. Call `mcp__brains__think` with `query: "seed bootstrap region seeding protocol"`,
   `filter: {kind: "skill", topics: ["toolbox/seed"]}`, `brains: ["toolbox"]`.
2. `mcp__brains__expand` the top result to get the full body.
3. Follow the fetched playbook exactly — it is the current source of truth.

If the tool call fails or returns no results, use the **fallback playbook** below.

---

## Fallback playbook — daemon unreachable or toolbox empty

Seeding closes the gap between "attach a region" and "instant domain expertise" (§12.5).
Mechanics are cheap; the judgment is what corpus to assemble and how to distill it.

1. **Target.** Call `mcp__brains__create_brain { name, scope, seed: false }` for a new
   region (seed=false to skip auto-seed rounds — you are running them manually here), or
   attach a thin existing one.  Declare the seed scope: a topic outline for a domain
   region, or a repo root for a project brain.

2. **Pick the flow:**
   - **Flow A — research (NotebookLM MCP, if available):** Create a notebook named after
     the region.  Add sources — official docs, papers, blog posts, internal documents.
     Generate a topic outline, then interrogate the notebook topic by topic; every answer
     comes back with source citations.
   - **Flow B — codebase archaeology:** *Inventory* (mechanics): build a repo map —
     module layout, dependency graph, entry points, public APIs, build/test/CI commands,
     git hot spots (churn × recency).  *Explore* (judgment): read entry points and hot
     modules, trace main data/control flows, extract invariants and conventions, mine
     git/PR history for the *why* behind major decisions.

3. **Distill into atomic records via `mcp__brains__learn`.**
   - Flow A evidence: `{type: "url", ref: "..."}` for the underlying source plus
     `{type: "notebook", ref: "notebooklm://<notebook>/<source>"}`.
   - Flow B evidence: file refs pinned at the seeding commit SHA (`file.rs@9f3c2e1`) so
     re-ground has something concrete to verify against future HEADs.
   - Typical kinds: Flow B yields `decision` (architecture choices + rationale),
     `procedure` (build/test/release/debug), `fact` (module responsibilities, data flow),
     `insight` (invariants, gotchas, perf cliffs).
   - All seeded records enter at **moderate confidence (0.6–0.8)**; lean on
     `mcp__brains__learn`'s built-in near-duplicate gate rather than hand-deduping.

4. **Refresh the manifest immediately** — do not wait for the weekly synthesize cadence —
   by calling `mcp__brains__maintenance { brain, task: "synthesize", op: "candidates" }`,
   then applying so `suggest_brains` can route to the new region from day one.

5. **Write a seed report** for audit: record counts by kind and topic.  Point to the
   Markdown export view so the seeded brain is human-diff-able before anyone trusts it.

6. **Schedule a one-shot re-ground pass** shortly after seeding so weakly-grounded seeds
   surface early instead of sitting at 0.7 confidence unexamined for a week.

7. **Flow B only — wire the flywheel.** Record topics the archaeology left thin as initial
   query-miss entries so `deepen` knows where to pick up, and note the repo as an active
   project for `observe`.
