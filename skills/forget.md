---
title: Forget — retire a record
topics: ["toolbox/forget"]
kind: skill
requires:
  mcp_servers: ["brains"]
---

# /forget — locate, confirm, tombstone

`forget` is one call; the judgment is making sure you're forgetting the right thing and
that the person asking understands what "forgotten" actually means here.

1. **Locate the target.** An explicit id needs no further check. A description needs a
   `think` lookup first, and you must be confident the hit is the right record before
   proceeding — don't chain a fuzzy match straight into a destructive-ish call.

2. **Confirm before acting on a description match.** Forgetting by id is unambiguous;
   forgetting by description is a judgment call the user should get to veto. Show them
   the matched title/body and ask before calling `forget`, unless they've already been
   explicit enough that the match is beyond doubt.

3. **Default to a tombstone.** Call `forget { id }` (or `filter` for a bulk sweep — use
   this sparingly and only when the filter is narrow and reviewed). The default is soft:
   the record is excluded from `think` immediately, but the row stays in Lance and the
   journal for audit. This is almost always the right choice.

4. **Reach for `hard: true` only when the row itself must not persist** — secrets that
   leaked into a body, a record written to the wrong brain entirely, or an explicit user
   request to actually delete. Even then, explain that the *journal entry* (with the
   full prior record) remains as the audit trail — `hard` removes the live row, not the
   history. If the user's intent is "I never want this discoverable again," `hard` still
   isn't erasure from the journal; say so plainly rather than implying otherwise.

5. **Don't forget load-bearing records reflexively.** If the record is the target of a
   live record's `links` edge or cited as evidence elsewhere, flag that to the user
   before tombstoning — forgetting it will leave a dangling edge for dream to repair
   later, which is fine occasionally but worth surfacing, not doing silently at scale.

6. Report what was forgotten (id, title), whether it was soft or hard, and remind the
   user that a soft forget is reversible via `relearn`/journal replay if they change
   their mind — a hard forget is not.
