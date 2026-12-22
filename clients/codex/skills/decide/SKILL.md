---
name: decide
description: "Run calibrated closed-set boolean, choice, and rubric decisions over typed InputBlocks using brain-decide, or triage verification routes with verify."
---

# $decide

**Contract** — fixed here; how to do it well evolves in the brain:

- **For:** closed-set classification, routing, gating, and rubric scoring over
  shared typed `InputBlock`s (`prose`, `code`, `diff`, `spec`, `record`,
  `command_output`, `table`, `image`, `document`). Stateless; works with zero
  attached brains. For verification routing, prefer `mcp__brains__verify`
  (`op: "triage"`).
- **Tools:** the `brains` MCP server's `mcp__brains__decide` (and
  `mcp__brains__verify` for triage/replay, `mcp__brains__think` to read the
  procedure). CLI equivalent:
  `braind decide --request <file.json|-> [--profile <name>]`.
- **Defaults:** keep `render_format` unset (`structured_xml`, `-16.5%` tokens
  vs `canonical_json`). Default profile is `gemini` (`gemini-decision-2`);
  use `fixture` for deterministic offline checks or a configured
  `openai_compat` profile.
- **Never:** paste API keys into requests or logs, bypass `BudgetGuard` caps,
  or retry `402`/`429` quota errors in a loop. Treat low confidence as
  uncertainty, not a forced verdict.

**The procedure** lives in the `skills/braind` brain, where agents improve
it by relearning — not in this file. Fetch it first:
`mcp__brains__think {query: "procedure decide InputBlock profile BudgetGuard", brains: ["skills/braind"], filter: {kind: "skill"}}`,
then follow the `Procedure — decide` record (`mcp__brains__think {ref, view: "record"}` for its full
body). If `skills/braind` is missing or empty the seeds were never
imported: tell the user to run
`braind corpus import <braind repo>/seeds/braind --brain skills/braind --create`
(or `./install.sh --seed`), and meanwhile follow this contract
conservatively.
