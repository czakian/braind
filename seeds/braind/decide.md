---
title: Procedure — decide
kind: skill
topics: ["braind/decide"]
evidence: [{"type": "command", "ref": "braind-decide:decide {blocks, questions, profile?, profiles?, render_format?}", "expect": "calibrated boolean, choice, and rubric answers with zero output tokens on native decision models"}]
---

Closed-set `boolean`/`choice`/`rubric` evaluation over shared `blocks`
(stateless, zero brains). For Rust verification triage use standalone
`braind-prove-rs` `triage` (`VERIFY_RUBRIC_V2`).

1. `blocks` (10 kinds): `prose`, `code`, `diff`, `spec`, `record`,
   `command_output`, `table`, `json` (object/array of objects; depth<=32,
   <=10k values, <=256 KiB), `image`, `document` (rejected by OpenAI).
2. `questions` (`qid -> spec`, `deny_unknown_fields`): `type` + `instructions`
   plus optional `true_description`/`false_description` (`boolean`), `options`
   (`choice`), or `levels` (`rubric`). Caps: 1-1000 questions and 2-255
   options/levels on Gemini/`openai_compat`/`fixture`; **OpenAI `gpt-6-luna`**:
   1-400 questions, 2-10 `rubric` levels, no `document`.
3. Modes: `profile` (`gemini`, `openai`, local `openai_compat`, or `fixture`)
   returns `answers[qid]`. `profiles: ["gemini", "openai"]` returns
   `results[profile].answers[qid]`, `comparisons[qid]`, `summary`
   (`shared_backends`: one model twice); all preflight before any send.
4. Keep `render_format` default (`structured_xml`, -16.5% tokens). Live calls
   need `gemini_api_key`/`GEMINI_API_KEY`, `openai_api_key`/`OPENAI_API_KEY`
   (`0600`), or local `openai_compat`; `fixture` is offline test data only.
5. No local throttle is enabled by default; upstream OpenAI/Gemini account
   spend and rate limits govern live API usage directly. Never retry
   `402`/`429` in a loop.
