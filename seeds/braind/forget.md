---
title: Procedure — forget
kind: skill
topics: ["braind/forget"]
evidence: [{"type": "command", "ref": "braind:forget {ref, reason}", "expect": "a tombstone version; the record leaves search"}]
---

Remove information that is provably false and not redeemable, so no later
agent is confused by it.

1. Prefer `relearn` when the record can be corrected — forgetting loses
   the corrected version a reader would have found.
2. Check what cites it first: `think {ref, view: "backlinks"}` lists the
   records and ledger items citing it in its own brain and your attached
   ones (`brains: [...]` names others), paged by `offset`.
3. `forget {ref, reason}` appends a tombstone: the entity leaves search,
   and its history and reason stay readable (`view: "chain"`). The reply
   lists the citing refs: `cited_by` (at most 50 of `cited_by_total`). An
   attached brain it could not open is named in `unsearched`: look there
   for citations once it opens again.
4. Relearn or rewire what was grounded in it and no longer stands.
5. `hard: true` erases the content before replying, irreversibly: every
   version, chunk and feedback note goes, and the ref answers only with a
   forgotten marker carrying your reason. Use it for content that must not
   be kept at all, and keep that content out of the reason. It also erases
   an already-tombstoned record. Exports made earlier are not reached.
