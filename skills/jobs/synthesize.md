---
title: "Maintenance job: synthesize"
topics: ["toolbox/jobs/synthesize"]
kind: skill
requires:
  mcp_servers: ["brains"]
---

# synthesize — compact sprawl into durable lessons

Cadence: weekly, all brains (DESIGN §12.3). The server finds cohesive, low-recent-access
clusters; your job is to write the one record that actually distills them — or decide a
cluster isn't ready to compact yet.

1. Call `maintenance { brain, op: "candidates", task: "synthesize" }`. The server
   returns cohesive clusters of old `episode`/`fact` records — topic clusters with low
   recent access.

2. For each cluster, decide whether there's a genuine consolidated lesson: an `insight`
   (a "why" — a non-obvious conclusion the cluster's members support together) or a
   `procedure` (a "how" — if the episodes are really a recurring recipe). If a cluster is
   just a grab-bag of loosely related happenings with no single lesson, don't force a
   synthesis — leave it and let it come back around next cycle once it's more coherent
   or gets pruned on its own merits.

3. Write the consolidated record with `links` back to the originals
   (`links: [{ rel: "part_of", to: "<brain>:<member-id>" }, …]`) — a record reference is
   a **link**, never evidence (evidence is only file/command/url/notebook/transcript).
   Those links are what let a future re-ground or audit trace the lesson to its source
   episodes. Ground the new record's own claims with real evidence where the members
   carried it.

4. **Tier inheritance applies:** if any input is `tier: seed`, the synthesized record
   must be `tier: seed`.

5. **Write the record, then retire the members.** `apply`'s synthesize path only
   *tombstones* the ids you pass and refreshes the manifest — it has no supersede/merge
   path — so:
   - `learn { brain, kind: "insight"|"procedure", tier, …, links: […] }` the
     consolidated record. If `learn` returns `{ duplicate_of }`, `relearn` that existing
     record in place instead of adding a copy.
   - `maintenance { brain, op: "apply", task: "synthesize", payload: { tombstone:
     [<member ids>] } }`. This tombstones the members (seed-tier members are skipped
     server-side per §12.7) and refreshes the region manifest (§5.5) in one step — which
     is what keeps `suggest_brains` routing current, not a separate job.

6. Report what got consolidated into what, and which candidate clusters were left alone
   and why (not yet coherent, too small to be worth it, etc.).
