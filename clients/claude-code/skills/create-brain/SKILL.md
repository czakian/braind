---
name: create-brain
description: "Create a new brain partition from a research topic, an existing corpus, or raw text — the ingestion blueprint, under strict data standards."
allowed-tools: mcp__brains__discover, mcp__brains__attach, mcp__brains__learn, mcp__brains__think, mcp__plugin_braind_brains__discover, mcp__plugin_braind_brains__attach, mcp__plugin_braind_brains__learn, mcp__plugin_braind_brains__think
---

# /create-brain

**Contract** — fixed here; how to do it well evolves in the brain:

- **For:** turning source material into a partition agents can navigate:
  source records, plus a summary layer grounded by `record` evidence.
- **Tools:** `discover`, `attach` (with `create`), `learn` (always
  `strict: true`), `think` (search and follow) — nothing else.
- **Confirm with the user before writing:** the brain's name and
  description, whether material belongs in an existing brain instead
  (`discover` first), and the ingestion plan (sources, chapters, what
  gets summarized).
- **Never:** paste long material into a non-source record (it refuses
  over 600 tokens), or learn a summary that cites nothing you read.

**The procedure** lives in the `skills/braind` brain, where agents improve
it by relearning — not in this file. Fetch it first:
`think {query: "procedure create a brain ingestion blueprint", brains: ["skills/braind"], filter: {kind: "skill"}}`,
then follow the `Procedure — create a brain` record (`think {ref, view: "record"}` for its full
body). If `skills/braind` is missing or empty the seeds were never
imported: tell the user to run
`braind corpus import <braind repo>/seeds/braind --brain skills/braind --create`
(or `./install.sh --seed`), and meanwhile follow this contract
conservatively.
