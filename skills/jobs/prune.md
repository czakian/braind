---
title: "Maintenance job: prune"
topics: ["toolbox/jobs/prune"]
kind: skill
requires:
  mcp_servers: ["brains"]
---

# prune — retire records that stopped earning their keep

Cadence: daily, all brains (DESIGN §12.3). The server scores candidates; your job is to
spare anything still load-bearing before tombstoning the rest.

1. Call `maintenance { brain, op: "candidates", task: "prune" }`. The server returns
   `tier: learned` records scored low on `f(age, access recency/count, utility,
   confidence, superseded, kind)`, plus episodes past their TTL. **`tier: seed` is never
   a valid candidate** — the seed corpus is permanent by presence even if its confidence
   has decayed to near zero; if one somehow appears in the list, skip it and flag it as a
   server bug, don't apply it.

2. For every candidate, check whether it's load-bearing before touching it:
   - Is it cited as `evidence` by any live record?
   - Is it the target of a live record's `links` edge?
   If either is true, **spare it** regardless of its score — a live record's
   dependencies are never pruned out from under it, full stop.

3. For superseded records already past the point anyone would reasonably want to see
   them (old enough, no longer a lead anyone follows), tombstoning is safe — the
   supersede chain and journal keep the history.

4. For everything else that clears the bar, tombstone with a **specific reason** (e.g.
   "zero utility 180d", "superseded 90d ago, no longer referenced", "episode TTL
   expired") — the reason lands in the journal and is what makes this job auditable
   later, not a black box that quietly thins the corpus.

5. Call `maintenance { brain, op: "apply", task: "prune", payload: { tombstone: [{id,
   reason}], spare: [{id, reason}] } }` — report spares too, so it's clear the load-
   bearing check actually ran rather than being skipped.

6. Summarize counts by reason in the job report.
