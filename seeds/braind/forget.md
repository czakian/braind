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
2. `forget {ref, reason}` appends a tombstone: the entity leaves search,
   its history stays auditable in the chain.
3. `hard: true` additionally records a durable drop intent: compaction
   removes the versions physically. Use it for content that must not be
   kept at all; retrying `hard` on an already-tombstoned record is safe.
4. Check what cites it (`think {ref}` leads show backlinks): records
   grounded in it may need relearning too.
