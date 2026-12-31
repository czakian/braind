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

3. **Default to a tombstone.** Call `forget { ref, reason }`, one record at a time. The
   default is soft: the record leaves search immediately, but its history stays
   readable in the chain for audit. This is almost always the right choice.

4. **Reach for `hard: true` only when the content itself must not persist** — secrets that
   leaked into a body, a record written to the wrong brain entirely, or an explicit user
   request to actually delete. It erases every version of the record and cannot be undone;
   only a content-free marker with your reason remains, so keep the content out of the
   reason. Say plainly that copies made earlier (exports, other records that quote it)
   are not reached.

5. **Don't forget load-bearing records reflexively.** If the record is the target of a
   live record's `links` edge or cited as evidence elsewhere, flag that to the user
   before tombstoning — forgetting it will leave a dangling edge to repair
   later, which is fine occasionally but worth surfacing, not doing silently at scale.
   `think { ref, view: "backlinks" }` lists the records and ledger items that cite it
   (in its brain and the attached ones; `brains` names others), and `forget` returns them
   as `cited_by`.

6. Report what was forgotten (ref, title) and whether it was soft or hard. A tombstoned
   record cannot be revised; after a soft forget its content can still be read and
   learned again, after a hard forget it cannot.
