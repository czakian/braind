---
title: Procedure — decide
kind: skill
topics: ["braind/decide"]
evidence: [{"type": "command", "ref": "braind:decide {blocks, questions, profile?, render_format?}", "expect": "calibrated boolean, choice, and rubric answers with zero output tokens on native decision models"}]
---

Evaluate closed-set questions (`boolean`, `choice`, `rubric`) over shared
typed context blocks in one stateless call (zero attached brains). For
verification routing, prefer `verify {op: "triage"}`.

1. Pass `blocks`: `prose`, `code`, `diff`, `spec`, `record`, `command_output`,
   `table`, `image`, or `document` (see `decide` schema for fields).
2. Pass `questions` map (`qid -> spec`, `deny_unknown_fields`): `type` +
   `instructions`, plus optional `true_description`/`false_description`
   (`boolean`), `options` map of 2–255 (`choice`), or `levels` array of 2–255
   strings (`rubric`). Response `answers[qid]` returns `answer`/`probability`
   (`boolean`), `selected`/`probabilities` (`choice`), or
   `expected_score`/`normalized_score`/`top_level`/`probabilities`/`legend`
   (`rubric`), each with `confidence`.
3. Keep `render_format` default (`structured_xml`, -16.5% input tokens vs
   `canonical_json` on M2 A/B, tied 3/3 accuracy).
4. Pick `profile` from `[decide]` in `~/.braind/config.toml`. Real inference
   needs an API key (`~/.braind/gemini_api_key` `0600` or `GEMINI_API_KEY` for
   `gemini`) or a local `openai_compat` model endpoint; `fixture` is offline
   test data only (ask the user to configure one if missing).
5. Stay inside `BudgetGuard` Free-Tier defaults (150 RPM, 40k TPM, 5k RPD,
   250k total tokens per scope). Unreconciled errors keep reservations; never
   blindly retry `402`/`429`.
