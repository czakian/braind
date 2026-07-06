---
title: "Maintenance job: observe"
topics: ["toolbox/jobs/observe"]
kind: skill
requires:
  mcp_servers: ["brains"]
---

# observe — turn project activity into episodes

Cadence: hourly, over active-project brains (DESIGN §12.3). The server hands you raw
activity deltas; your job is to decide what's *worth remembering* and write it down as
what happened and why it matters — not to transcribe the diff.

1. Call `maintenance { brain, op: "candidates", task: "observe" }`. The server returns
   project-activity deltas since the last run: git commits, merged PRs, CI/build/test
   outcomes, dependency bumps.

2. Group deltas into coherent units of "what happened" — a PR plus the commits it landed
   plus the CI result it triggered is one story, not three unrelated facts.

3. Skip noise. Routine dependency bumps that changed nothing behaviorally, trivial
   commits (formatting, typo fixes) — these don't earn an `episode` record. This job
   exists to keep the brain abreast of what *matters*, not to log everything.

4. For each unit worth keeping, write an `episode` record: what happened, and — this is
   the part the raw delta can't tell you — why it matters (what it fixes, what it risks,
   what decision it reflects). Evidence: commit SHAs, CI run ids — concrete refs a
   re-ground pass can check later, not paraphrase.

5. Tag with the topics the activity actually touches so `deepen` and `synthesize` can
   find these episodes later.

6. Don't upgrade to `insight` or `decision` here even if the activity seems to warrant
   it — that's `synthesize`'s job, compacting episode clusters with hindsight. `observe`
   captures raw material; it doesn't editorialize.

7. Write each kept episode with `learn { brain, kind: "episode", title, body, topics,
   evidence: [{ type: "command", ref: "git show <sha>", … }, …] }`. There is **no
   `apply` path for `observe`** — episodes are ordinary `learn` writes. `apply` exists
   only for the batch tombstone/verify/graduate ops (prune, dedupe, synthesize, reground,
   taxonomy); calling it with `task: "observe"` errors.

8. In the job summary, note counts of episodes written vs. deltas skipped as noise — that
   ratio is a useful signal for tuning the job later.
