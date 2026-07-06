---
title: "Maintenance job: deepen"
topics: ["toolbox/jobs/deepen"]
kind: skill
requires:
  mcp_servers: ["brains"]
---

# deepen — research the gaps agents keep hitting

Cadence: daily, activity-gated to active-project brains (DESIGN §12.3). The server
surfaces where `think` keeps coming up weak; your job is to actually close the gap with
real research, not filler.

1. Call `maintenance { brain, op: "candidates", task: "deepen" }`. The server returns
   high-access, low-coverage topics for active projects — frequent `think` queries whose
   top score was weak, from the query-miss log.

2. **Prioritize by miss frequency.** This job exists because agents keep asking and not
   finding — spend effort on the topics hit hardest, not on filling every hypothetical
   gap in the taxonomy.

3. Research each gap for real: read the codebase if this is a project brain, search the
   web/official docs for the topic, and — if the region still has an active NotebookLM
   research companion (§12.5, not yet dormant) — push the gap-questions into it and pull
   grounded answers back rather than researching cold.

4. `learn` new records with evidence that actually meets the target kind's contract.
   Don't write speculative or thin filler just to clear a miss-log entry — a wrong or
   unevidenced record is worse than leaving the gap open, because it will rank and
   mislead.

5. If a gap turns out to be broader than one or two records can cover, don't try to
   force it into this run — flag it in the report as a candidate for a full `/seed`
   round instead.

6. There is **no `apply` path for `deepen`** — the `learn` writes in step 4 are the whole
   action (`apply` only handles the batch tombstone/verify/graduate ops, and `task:
   "deepen"` errors). Once the new records rank for those queries, the serviced gaps stop
   resurfacing on their own.

7. Report which gaps were closed, which still need a human or a `/seed` round, and which
   were judged not worth pursuing (and why).
