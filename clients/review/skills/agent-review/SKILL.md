---
name: agent-review
description: "The single harness behind every external review (claude-review, codex-review, gemini-review, muse-review are aliases of this skill, preset to one reviewer): a headless, multi-turn review of the current work by another model through the agent-review runner, with a JSON review request in and a JSON review result out. Use when the user asks for an external review by another model without naming which, or asks how reviews are requested and handled."
---

# /agent-review

**Contract** — fixed here; how to do it well evolves in the brain:

- **For:** an independent, multi-turn review by another model through
  `~/.agents/review/agent-review` (`start`, `wait`, `reply`, `show`). The
  named skills — `claude-review`, `codex-review`, `gemini-review`,
  `muse-review` — are aliases of this skill, preset to the reviewer of the
  same name; model and effort come from the central
  `~/.agents/review/reviewers.toml`, and the invocation may override them
  (`model=`, `effort=`, `turns=`, `timeout=`). The reviewer's role, persona,
  and reply protocol are fixed in `~/.agents/review/reviewer-prompt.md`.
- **Always:** pass the brains attached to *your* session with `--brains` and
  name them in the request; brief with facts and intent, not your
  conclusions; answer the reviewer's questions from evidence; verify every
  finding before acting on it.
- **Confirm with the user:** questions only the user or owner can decide.
- **Never:** let the reviewer edit files, or authorize it to write to a brain
  unless the user asked for that.
- **Report:** reviewer, model and effort, verdict, findings with your
  disposition, the review id and its transcript path.

**Formats** — the machine-readable contract both sides speak:

- *Request in* (`agent-review start --request-file <f>`): one JSON object,
  `{"schema": "agent-review/request@1", "reviewer": "<name>", "what":
  {"paths": [...], "diff": "<git range or uncommitted>", "artifacts": [...]},
  "intent": "...", "requirements": [...], "context": {"decisions": [...],
  "record_refs": [...], "ruled_out": [...]}, "scrutinize": [...],
  "out_of_scope": [...], "validation": [{"command": "...", "result": "..."}],
  "brains": [...], "authorization": {"read_only": true, "may_learn": false,
  "persona_overlays": []}}`. Write it outside the repo (scratch or temp).
  A markdown brief (`--brief-file`) is still accepted for ad-hoc reviews,
  but the JSON request is the canonical form. The reviewer grounds itself
  in your brains (prior decisions and learnings, followed across sessions
  via record refs) and — when a symbol indexer is attached — in Serena,
  adopts the `Reviewer` persona (`dev/reviewer`) plus any overlays the
  request names, and never attaches: it passes `brains` explicitly.
- *Result out*: every reviewer reply is one JSON object,
  `{"schema": "agent-review/result@1", "status": "questions" | "complete",
  "verdict": "ready" | "ready_with_nits" | "needs_changes" | null,
  "summary": "...", "questions": [{"id": "q1", "question": "...",
  "changes": "what the answer changes"}], "findings": [{"severity":
  "critical" | "high" | "medium" | "low", "title": "...", "location":
  "file:line", "evidence": "...", "why": "...", "suggested_fix": "..."}],
  "verified": [...], "not_verified": [...], "knowledge_base_notes":
  {"records_consulted": [...], "proposed_records": [...]}}`. Parse it, do
  not eyeball it: `agent-review show <id> --json` returns the reply already
  parsed under `result`. While `status` is `questions`, answer each
  question from evidence and `agent-review reply <id> --file <answers>`.

**The procedure** lives in the `skills/review` brain, where agents improve it
by relearning — not in this file. Fetch it first:
`think {query: "procedure request an external review", brains: ["skills/review"], filter: {kind: "skill"}}`,
then follow `Procedure — request an external review` and
`Procedure — write a review brief` (`think {ref, view: "record"}` for each
full body). If `skills/review` is missing or empty, the seeds were never
imported: tell the user to run `./install.sh --seed` in the braind checkout,
and meanwhile follow this contract with
`agent-review start --reviewer <name> --brains "<yours>" --request-file <f> --detach`,
`agent-review wait <id>` (exit 3: still running) and
`agent-review reply <id> --file <answers>` while the status is `questions`.
