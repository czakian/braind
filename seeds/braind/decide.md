---
title: Procedure — decide
kind: skill
topics: ["braind/decide"]
evidence: [{"type": "command", "ref": "braind:decide {blocks, questions, profile?, render_format?}", "expect": "calibrated boolean, choice, and rubric answers with zero output tokens on native decision models"}]
---

Evaluate closed-set questions (`boolean`, `choice`, `rubric`) over one shared
bundle of typed context blocks in a single call.

1. Use `decide` for classification, routing, gating, and rubric scoring — not
   free-form prose generation. It is stateless (zero attached brains, never
   mutates state). For verification routing specifically, prefer
   `verify {op: "triage"}`.
2. Assemble typed `InputBlock`s across all 9 variants: `prose` (`role`, `title`,
   `text`), `code` (`path`, `language`, `symbol`, `source`, `traits`), `diff`
   (`path`, `unified_diff`), `spec` (`id`, `domain`, `quantifier`, `statement`,
   `assumptions`, `counterexample_or_boundary`), `record` (`reference`,
   `record_kind`, `title`, `confidence`, `body`, `evidence_refs`),
   `command_output` (`command`, `exit_code`, `summary`, `output_excerpt`),
   `table` (`name`, `schema_note`, `columns`, `rows`), `image`, and `document`
   (`mime_type`, `source` base64 or URI).
3. Batch 1–1000 closed-set questions over that shared context: `boolean`
   (`probability`, `answer`, `confidence`), `choice` (`selected`,
   `probabilities`, `confidence`, 2–255 options), and `rubric` (`expected_score`,
   `normalized_score`, `top_level`, `probabilities`, `legend`, `confidence`).
   Keep `render_format` at its default `structured_xml` (`-16.5%` input tokens
   vs `canonical_json` on the M2 A/B probe with tied `3/3` accuracy).
4. Pick `profile` from `[decide]` in `~/.braind/config.toml`: implicit `gemini`
   (`gemini_decisions`, `gemini-decision-2`, key in `~/.braind/gemini_api_key`
   or `GEMINI_API_KEY`), `openai_compat` (local/custom endpoint), or implicit
   `fixture` (deterministic offline testing, zero network I/O).
5. Respect `BudgetGuard` discipline: Free-Tier defaults (`150` RPM, `40_000`
   TPM, `5_000` RPD, `250_000` total tokens) are shared per quota scope.
   Multimodal preflight estimates are conservative (~3.38x slack) and
   unreconciled errors retain their reservation; never blindly retry `402`/`429`.
