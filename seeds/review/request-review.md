---
title: Procedure — request an external review
kind: skill
topics: ["review/request"]
evidence: [{"type": "command", "ref": "agent-review start --reviewer <codex|claude|gemini|muse> --brains <attached brains> --request-file <request.json> --detach", "expect": "prints a review-id; `agent-review wait <id>` returns the reply and `agent-review show <id> --json` its parsed result"}]
---

Get an independent, multi-turn review from another model through the
`agent-review` skill harness and its runner `~/.agents/review/agent-review`
(config: `reviewers.toml` beside it); `claude-review`, `codex-review`,
`gemini-review` and `muse-review` are its aliases, preset to one reviewer.

1. **Invocation.** `model=`, `effort=`, `turns=`, `timeout=` map to
   `--model`, `--effort`, `--max-turns`, `--timeout`; the rest says what to
   review. If that is unclear, review this session's work (the current diff,
   the files you changed) and say so in the request.
2. **Brains.** The reviewer's session has nothing attached. Pass yours with
   `--brains`: the `attached` list your `attach` returned (keep prefixes);
   else the `coverage` keys of a `think` without `brains`; else the brains
   your project instructions name, or `.braind/brain.toml`. `none` only if no
   brain applies. `think` yourself for earlier reviews of the subject. The
   request's `brains` field repeats the same list.
3. **Request.** Write the JSON request outside the repo:
   `Procedure — write a review brief`.
4. **Start.** `agent-review start --reviewer R --brains "a,b" --request-file F --detach`,
   then `agent-review wait ID --timeout 540`, with your shell timeout above
   that. Exit 3: still running, wait again; 1: the turn failed (`error:`
   line); 2: usage. High effort takes 5–30 minutes; do independent work meanwhile.
5. **Result.** Parse it, never eyeball it: `agent-review show ID --json`
   returns the reviewer's `agent-review/result@1` object under `result`
   (verdict, findings, verified, not_verified). While its `status` is
   `questions`, answer each question from evidence — "unknown" beats a
   guess, owner decisions go to the user — with
   `agent-review reply ID --file answers.md --detach`, then wait. After
   `complete`, one more `reply` can ask for a re-check of fixes.
6. **Judge.** Verify every finding (confirmed, plausible, or rejected with
   evidence) before acting on it. Report the reviewer, model, effort,
   verdict, findings with your disposition, what you changed, and the review
   id and transcript path. Learn durable outcomes per the project's rules;
   relearn any record the review proved wrong.
