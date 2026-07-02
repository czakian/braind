---
title: Seed — bootstrap a new region
topics: ["toolbox/seed"]
kind: skill
requires:
  mcp_servers: ["brains"]
---

# /seed — the seeding protocol

Seeding closes the gap between "attach a region" and "instant domain expertise"
(DESIGN §12.5). Mechanics (create, embed, insert) are cheap and scripted; the judgment
is what corpus to assemble and how to distill it into records worth trusting.

1. **Target.** Call `create_brain` for a brand-new region, or attach an existing thin
   one. Declare the seed scope up front: a topic outline for a domain region, or a repo
   root for a project brain.

2. **Pick the flow:**
   - **Flow A — research (NotebookLM MCP).** Create a notebook named after the region.
     Assemble the corpus: add official docs, papers, blog posts, internal documents —
     NotebookLM handles ingestion and grounding. Generate a topic outline from the
     notebook, then interrogate it topic by topic; every grounded answer comes back with
     source citations.
   - **Flow B — codebase archaeology.** *Inventory* (mechanics): repo map, module
     layout, dependency graph, entry points, public APIs, build/test/CI commands, git
     hot spots (churn × recency). *Explore* (judgment): read entry points and hot
     modules, trace the main data/control flows, extract invariants and conventions,
     mine git/PR history for the *why* behind major decisions.

3. **Distill into atomic records via `learn`.** Proper titles, correct `kind`
   classification (§3.3) — Flow B typically yields `decision` (architecture choices +
   rationale), `procedure` (build/test/release/debug), `fact` (module responsibilities,
   data flow), `insight` (invariants, gotchas, perf cliffs); Flow A yields whatever kind
   the grounded answer actually is. Evidence: Flow A carries `{"type":"url"}` for the
   source plus `{"type":"notebook","ref":"notebooklm://<notebook>/<source>"}`; Flow B
   pins file refs at the seeding commit SHA so re-ground has something concrete later.
   Seeded records enter at **moderate confidence (0.6–0.8)** — they haven't earned full
   confidence yet, re-ground does that. Lean on `learn`'s near-duplicate gate rather than
   hand-deduping as you go.

4. **Refresh the manifest immediately** — don't wait for the weekly synthesize cadence —
   so `suggest_brains` can route to the new region from day one.

5. **Write a seed report** for audit: record counts by kind and topic. Point to the
   Markdown export view so the seeded brain is human-diff-able before anyone trusts it.

6. **Schedule a one-shot re-ground pass** shortly after seeding so weakly-grounded seeds
   surface early instead of sitting at 0.7 confidence for a week unexamined.

7. **Flow B only — wire the flywheel.** Register the repo as an active project so
   `observe` keeps the picture current, and record the topics the archaeology left thin
   as initial query-miss entries so `deepen` knows where to pick up.
