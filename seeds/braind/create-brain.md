---
title: Procedure — create a brain
kind: skill
topics: ["braind/create-brain"]
evidence: [{"type": "command", "ref": "braind:attach {brains: [\"<name>\"], create: true, description: \"<what it holds>\"}", "expect": "the brain exists, is attached, and discover ranks it by the description"}]
---

The ingestion blueprint (§8.1, §8.5). Classify the source first: a
research topic, an existing corpus, or raw text.

1. `discover {query: "<topic>"}` — if an existing brain covers the topic,
   propose spreading the material there instead of a new partition.
2. Agree an ingestion plan with the user: name (hierarchical, at most six
   segments), description (one sentence — discover ranks by it), sources.
3. `attach {brains: [name], create: true, write: name, description}`.
4. Each long source: `learn {kind: source, strict: true, evidence: [file
   path@sha | url]}` — it is chunked, and positions become pointers.
5. Read before you summarize: `think {ref, view: outline}`, then
   `section`/`context` reads.
6. Summary layer: one `insight` per chapter, `strict: true`, with `record`
   evidence on the chunk range it distills (`<source>#a-b`); a book
   summary grounded in the chapter summaries. Strict learns refuse
   ungrounded summaries — that is the standard, not an obstacle.
7. Verify: a detail question must land in the right chapter
   (snippet → `context` → its first backlink is the chapter summary).
