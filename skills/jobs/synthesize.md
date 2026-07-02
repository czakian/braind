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

3. Write the consolidated record with evidence `synthesized-from: [ids]` pointing at the
   originals — this is what lets a future re-ground or audit trace the lesson back to
   its source episodes.

4. **Tier inheritance applies:** if any input is `tier: seed`, the synthesized record
   must be `tier: seed`.

5. The original members get **superseded** by the new record (`supersedes` chain), not
   tombstoned directly — the journal and supersede chain keep them auditable, and
   anything still pointing at an original resolves forward through the chain.

6. As part of this cadence, also refresh the region's manifest (§5.5) — synthesize is
   what keeps `suggest_brains` routing current, not a separate job.

7. Call `maintenance { brain, op: "apply", task: "synthesize", payload: { syntheses:
   [{ record, members: [ids] }], manifest_refresh: true } }`.

8. Report what got consolidated into what, and which candidate clusters were left alone
   and why (not yet coherent, too small to be worth it, etc.).
