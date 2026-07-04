---
title: Relearn — correct existing knowledge
topics: ["toolbox/relearn"]
kind: skill
requires:
  mcp_servers: ["brains"]
---

# /relearn — patch or supersede

`relearn` gives you two mechanics; the judgment is picking the right one and writing a
correction that's actually better than what it replaces.

1. **Locate the target.** If you have an id, use it directly. If you have a description
   ("the note about mpsc fan-in"), call `think` to find it and read the hit back before
   mutating — confirm title and body actually match what the user means before you touch
   it. Never guess at an id.

2. **Correct in the brain that served you.** A `brain:ulid` ref from `think` carries
   its provenance — the correction happens *there*, in the source brain, even when
   that brain is outside your current task's scope. Writing a corrected copy into
   your plan/project brain while the wrong original stays live in its home brain
   leaves the lie in place for every other session that searches it. When a
   correction spans brains — the domain record was wrong *and* your project record
   built on it — correct both, each in its own brain. And if the record isn't merely
   outdated but **abjectly false** (asserts something that never was), relearn is the
   wrong tool: route to the Forget playbook and tombstone it in its home brain —
   false knowledge left live is a trap for every future session.

3. **Decide patch vs supersede — the rule of thumb (DESIGN §10):**
   - **Patch** when the correction touches wording, evidence, tags, or metadata and the
     record's underlying *meaning is unchanged* — e.g. fixing a stale file path, adding
     a missing benchmark link, tightening the title.
   - **Supersede** when the correction changes what the record actually *asserts* — e.g.
     "mpsc beats crossbeam" turns out to only hold under one workload shape, or a
     `decision` gets reversed. Decisions in particular never patch away their history —
     they get superseded, never silently edited.

4. **Patch:** call `relearn { id, patch: { title?, body?, tags?, evidence?,
   confidence? } }`. The server re-embeds automatically if `body` changed — you don't
   need to do anything extra for that.

5. **Supersede:** call `relearn { id, supersede_with: { <new record: title, body, kind,
   topics, evidence, ...> } }`. Write the new record to the same standard as a fresh
   `learn` — proper title, atomic body, real evidence for its kind's contract. The
   server inserts it, sets `supersedes: id` on the new record, `superseded_by` on the
   old, and journals both; you don't need to touch the old record directly.

6. **Explain why.** Whatever reason/note surface the correction offers, use it — a
   correction without a reason is exactly what dream's replay and future audits have to
   guess at later. State what was wrong and what evidence prompted the fix.

7. **Don't over-supersede.** If in doubt and the meaning is genuinely unchanged, prefer
   patch — supersede chains are useful but every extra link is one more hop a future
   `/think` has to follow.

8. Report which path you took (patch or supersede) and the resulting id(s) — for a
   supersede, report both the old and new id so the caller can find either.
