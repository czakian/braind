---
title: "Maintenance job: dedupe"
topics: ["toolbox/jobs/dedupe"]
kind: skill
requires:
  mcp_servers: ["brains"]
---

# dedupe — merge true duplicates, not just close neighbors

Cadence: daily, all brains (DESIGN §12.3). The server finds similarity clusters; your
job is to confirm they're actually the same claim before merging, and to merge well.

1. Call `maintenance { brain, op: "candidates", task: "dedupe" }`. The server returns
   cosine-similarity clusters (≥ 0.92) among live records, per brain.

2. **Verify before merging.** Cosine similarity ≥ 0.92 is a candidate filter, not a
   verdict — two records can be textually close while asserting subtly different things
   (e.g. two benchmark results under different configs). Read each cluster and confirm
   the members really are redundant statements of the same fact before merging them.

3. For each confirmed cluster, build the merged record:
   - **Title/body**: best-of, not automatically-newest — pick or synthesize from
     whichever member is most complete and best-evidenced.
   - **Evidence and tags**: union across all members — don't drop evidence just because
     it came from the "losing" record.

4. **Tier inheritance is mandatory.** If *any* member of the cluster is `tier: seed`,
   the merged record must be `tier: seed`. Getting this wrong silently launders the seed
   corpus into prunable space — a seed record's permanence guarantee depends on this
   rule holding every time, not just usually.

5. **Write the merger yourself, then retire the originals.** `apply`'s dedupe path only
   *tombstones* the ids you hand it — it has no merge-write path — so you write the
   merged record via `learn` and then give `apply` the originals to retire:
   - `learn { brain, title, body, kind, tier, evidence, tags,
     links: [{ rel: "see_also", to: "<brain>:<member-id>" }, …] }` — one link back to
     each cluster member so the merge stays traceable after they're retired. Inherit
     `tier: seed` per step 4; union evidence/tags per step 3.
   - If `learn` returns `{ duplicate_of }` (the merged text is ~identical to a member
     the gate already holds), `relearn` that record in place instead of adding a copy.
   - Then `maintenance { brain, op: "apply", task: "dedupe", payload: { tombstone:
     [<member ids>] } }`. The server re-checks §12.7 (seed tier is never tombstoned by
     a job) and skips any protected id, so keep the merged record's tier correct.

6. Report cluster count considered, clusters actually merged (vs. rejected as false
   positives), and records retired.
