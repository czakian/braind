---
name: gemini-review
description: "Get an independent, multi-turn review of the current work (code, a diff, a design note, CAD outputs, an analysis) from Gemini, run headless through agent-review. Use when the user asks for gemini-review, a review by Gemini, or a second opinion from Gemini. Overrides go in the invocation, e.g. `/gemini-review model=<id> effort=<level> <what to review>`."
---

# /gemini-review

**Contract** — fixed here; how to do it well evolves in the brain:

- **For:** a review by reviewer `gemini` through
  `~/.agents/review/agent-review` (`start`, `wait`, `reply`, `show`). Model
  and effort come from the central `~/.agents/review/reviewers.toml` (default:
  `gemini-4-neon` with `xhigh` thinking); the invocation may override them
  (`model=`, `effort=`, `turns=`, `timeout=`).
  The reviewer's role, `/think` rule and reply protocol are fixed in
  `~/.agents/review/reviewer-prompt.md`.
- **Always:** pass the brains attached to *your* session with `--brains` and
  name them in the brief; brief with facts and intent, not your conclusions;
  answer the reviewer's questions from evidence; verify every finding before
  acting on it.
- **Confirm with the user:** questions only the user or owner can decide.
- **Never:** let the reviewer edit files, or authorize it to write to a brain
  unless the user asked for that.
- **Report:** reviewer, model and effort, verdict, findings with your
  disposition, the review id and its transcript path.

**The procedure** lives in the `skills/review` brain, where agents improve it
by relearning — not in this file. Fetch it first:
`think {query: "procedure request an external review", brains: ["skills/review"], filter: {kind: "skill"}}`,
then follow `Procedure — request an external review` and
`Procedure — write a review brief` (`think {ref, view: "record"}` for each
full body). If `skills/review` is missing or empty, the seeds were never
imported: tell the user to run `./install.sh --seed` in the braind checkout,
and meanwhile follow this contract with
`agent-review start --reviewer gemini --brains "<yours>" --brief-file <f> --detach`,
`agent-review wait <id>` (exit 3: still running) and
`agent-review reply <id> --file <answers>` while the status is `QUESTIONS`.
