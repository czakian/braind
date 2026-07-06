---
title: "Maintenance job: re-ground"
topics: ["toolbox/jobs/reground"]
kind: skill
requires:
  mcp_servers: ["brains"]
---

# reground — verify evidence still holds

Cadence: weekly, all brains (DESIGN §12.3). The server orders stale-verification
candidates by access; your job is to actually re-check the evidence, per its kind's
contract, and act honestly on what you find.

1. Call `maintenance { brain, op: "candidates", task: "reground" }`. The server returns
   records with `last_verified_at` older than policy, most-accessed first — highest
   payoff for verifying (or correcting) first.

2. For each record, re-check evidence per its kind's contract (§3.3):
   - **`fact`/`procedure`/`insight` file refs** — does the file still exist at that path
     at current HEAD? If the path moved, check nearby (renames, module moves) before
     concluding it's gone.
   - **Commands** — re-run inside the evidence sandbox and compare actual output against
     the recorded `expect`. A command that now errors or produces a different result is
     a real signal, not noise to explain away.
   - **URLs** — refetch and confirm the page still supports the claim (not just that it
     200s).
   - **Notebook refs** — re-query the notebook, but the **web URL is ground truth**;
     only fall back to the notebook ref if the URL is gone or paywalled.
   - **`skill` records** — re-run the playbook's embedded commands themselves; a
     playbook whose commands no longer work is exactly what this job exists to catch
     before it silently rots and misleads the next agent that follows it.

3. **If everything checks out:** refresh `last_verified_at` and restore/raise
   confidence — don't leave a verified record sitting at decayed confidence.

4. **If evidence is partially stale but the core assertion still holds:** `relearn { id,
   patch: { evidence: [...], body?: ... } }` with the corrected references — this is a
   patch (meaning unchanged), not a supersede.

5. **If the evidence no longer supports the claim at all:** either decay confidence
   sharply and note why, or `relearn { id, supersede_with: {...} }` if the correction
   changes what the record actually asserts. Don't just leave a falsified record sitting
   at its old confidence — that's the exact failure mode this job exists to prevent.

6. Commit the decisions on their correct paths — `apply`'s reground op understands only
   two verdicts, `verified` and `failed`; patches and supersedes are `relearn`s, not
   apply payloads:
   - **verified** (including a step-4 patched record whose core assertion still holds):
     `maintenance { brain, op: "apply", task: "reground", payload: { verified: [ids],
     restore_confidence?: 0.9 } }` — refreshes `last_verified_at` and, when given,
     restores confidence. Do the `relearn { id, patch: {…} }` from step 4 first, then
     include that id in `verified` so its verification clock resets.
   - **failed / decayed**: `payload: { failed: [ids] }` — halves confidence (floored at
     0.05). This is the path for "evidence no longer supports the claim" when you are not
     superseding it.
   - **superseded**: handled entirely by `relearn { id, supersede_with: {…} }` in step 5
     — it does not go through `apply`.

7. Report counts per outcome — verified, patched, superseded, decayed — so a human can
   see how much of the corpus is actually holding up under re-check.
