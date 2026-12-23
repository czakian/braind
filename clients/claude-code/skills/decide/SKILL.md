---
name: decide
description: "Run calibrated closed-set boolean, choice, and rubric decisions over typed InputBlocks via standalone braind-decide, or Rust verification triage via braind-prove-rs."
allowed-tools: mcp__brains__think, mcp__braind-decide__decide, mcp__braind-prove-rs__triage, mcp__braind-prove-rs__replay, mcp__plugin_braind_brains__think
---

# /decide

**Contract** — fixed here; how to do it well evolves in the brain:

- **For:** closed-set classification, routing, gating, and rubric scoring over
  shared typed `InputBlock`s (`prose`, `code`, `diff`, `spec`, `record`,
  `command_output`, `table`, `json`, `image`, `document`). Stateless; works with zero
  attached brains. For Rust verification routing, use `braind-prove-rs` (`triage`).
- **Tools:** `braind-decide.decide` (or `braind-prove-rs.triage`/`replay`,
  `brains.think` to read the procedure). CLI equivalent:
  `braind decide --request <file.json|-> [--profile <name>]`.
- **Defaults:** keep `render_format` unset (`structured_xml`, `-16.5%` tokens
  vs `canonical_json`). Default profile is `gemini` (`gemini-decision-2`).
  Pass `profile: "gemini"` or `profile: "openai"` (`gpt-6-luna` on
  `/v1/decisions`; 1–400 questions, 2–10 rubric levels, no `document`) for a
  single model (`answers[qid]`), or `profiles: ["gemini", "openai"]`
  (`--profiles gemini,openai` on CLI) to evaluate both side-by-side
  (`results[profile].answers[qid]`; preflights every model before any call).
- **Credentials / Local Model:** live `decide` calls require **either** an API
  key (`~/.braind/gemini_api_key` `0600` / `GEMINI_API_KEY` for `gemini`;
  `~/.braind/openai_api_key` `0600` / `OPENAI_API_KEY` for `openai`) **or** a
  configured local/self-hosted `openai_compat` decision model under
  `[decide.providers.<name>]` in `~/.braind/config.toml` (live
  `braind-prove-rs.triage` requires `zero_output_tokens == true`: `gemini` or
  `openai` `/v1/decisions` only). `profile: "fixture"` produces deterministic
  offline test data only (not real inference); if a requested model has no key
  or local endpoint configured, stop and ask the user to configure one.
- **Never:** paste API keys into requests or logs or retry `402`/`429` quota
  errors in a loop. No local throttle is enabled by default — upstream
  OpenAI/Gemini account spend limits govern live usage. Treat low confidence
  as uncertainty, not a forced verdict.

**The procedure** lives in the `skills/braind` brain, where agents improve
it by relearning — not in this file. Fetch it first:
`think {query: "procedure decide InputBlock profile BudgetGuard", brains: ["skills/braind"], filter: {kind: "skill"}}`,
then follow the `Procedure — decide` record (`think {ref, view: "record"}` for its full
body). If `skills/braind` is missing or empty the seeds were never
imported: tell the user to run
`braind corpus import <braind repo>/seeds/braind --brain skills/braind --create`
(or `./install.sh --seed`), and meanwhile follow this contract
conservatively.
