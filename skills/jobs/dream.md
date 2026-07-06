---
title: "Maintenance job: dream"
topics: ["toolbox/jobs/dream"]
kind: skill
requires:
  mcp_servers: ["brains"]
---

# dream — nightly replay, expand, ground, defragment

Cadence: nightly, over `active-today` brains (journal activity OR session attachment in
the last 24h — a session that wrote nothing is exactly the one dream must read;
DESIGN §12.6). Dream doesn't replace the atomic jobs above — prune and promote keep
their own cadences — it composes replay-completion, grounding, and defrag over what the
day actually produced. One orchestrated run per touched brain-set, journaled as
`actor.job = "dream"`.

1. **Replay.** Call `maintenance { brain, op: "candidates", task: "dream" }`. The
   server assembles the day's raw material: session transcripts from configured
   collector paths, the day's journal deltas, and the query-miss log. Diff what
   *happened* in the transcripts against what was actually *harvested* into records —
   decisions, dead ends, and insights that appear in the conversation but never became
   knowledge form the expansion queue.

2. **Expand.** Mine the missed material into records — `episode`/`insight`/`decision`,
   each with a transcript ref as provenance evidence — and chase the day's unanswered
   questions deepen-style while the context is still warm enough for the research to
   land well.

3. **Ground.** Every record learned today — whether hook-harvested during the session or
   dream-expanded just now — gets its **first re-ground pass**: file refs checked at
   HEAD, commands run, URLs fetched. Knowledge should enter the corpus *verified*, not
   just remembered. Where a transcript claim contradicts an existing record, queue a
   `relearn` correction rather than adding a second, conflicting record.

4. **Defragment.** Over the regions touched today: curate the taxonomy boundary (merge
   synonym tags, and where a free tag has recurred across enough records, graduate it
   into a topic and retag via `relearn` patches), dedupe clusters formed today,
   synthesize today's episode sprawl into insights where it's genuinely ready, re-score
   utility from today's `feedback`, and refresh region manifests. Reuse the same
   judgment as the `dedupe`/`synthesize`/`prune` playbooks — don't relax the bar just
   because this is the nightly pass.

5. **Watch for skill and persona playbooks failing in the transcripts.** If a `skill` or
   `persona` record visibly produced a bad outcome during the day (an agent followed it
   and it misled, or the constraints didn't fit), queue the `relearn` correction here —
   this is how the toolbox self-corrects without anyone noticing the failure by hand.

6. **Commit each sub-action on its own path — there is no single `dream` apply** (`apply`
   with `task: "dream"` errors; dream is a composition, not a batch op). Expansions are
   `learn` writes (step 2). Grounding is `apply { task: "reground", payload: { verified |
   failed } }` plus `relearn` for patches/supersedes (step 3, per the reground playbook).
   Defrag commits through the real ops: write the merger/synthesis with `learn`, then
   `apply { task: "dedupe" | "synthesize", payload: { tombstone: […] } }`; graduate tags
   with `apply { task: "taxonomy", payload: { graduate: [{ tag, topic }] } }`; prune with
   `apply { task: "prune", payload: { tombstone: […] } }`; refresh manifests with `apply {
   task: "manifest" }`. Every one of these carries `actor.job = "dream"` automatically.

7. **Report.** Write the dream report: what the day produced, what hooks missed and
   dream caught, what failed grounding, what got consolidated — this is the human's
   window into a night's worth of autonomous decisions, all reversible via the journal.
