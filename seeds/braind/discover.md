---
title: Procedure — discover
kind: skill
topics: ["braind/discover"]
evidence: [{"type": "command", "ref": "braind:discover {query: \"<task>\", attach: <threshold>}", "expect": "partitions ranked by description; those at or above the threshold attached, plus skills/"}]
---

Find every partition relevant to the task so no other agent's insight is
missed.

1. `discover {query: "<the task in a sentence>"}` — or `{cwd}` to rank by
   the working directory (its project brain, its name, its README).
   Results come back highest `score` first, with descriptions, origins
   and counts; `mapped` marks the cwd's project brain, `always` the
   skills brains.
2. Show the ranking to the user and agree a threshold (a cosine in
   [0, 1]; pick the gap between relevant and irrelevant scores).
3. `discover {query, attach: <threshold>}` attaches those at or above it,
   the mapped brain, and `skills/` always.
4. A brain with a thin or empty description ranks poorly: improve it at
   creation (`attach {create, description}`).
5. `discover {rescan: true}` registers partitions copied in from another
   host.
