---
title: Procedure — write a review brief
kind: skill
topics: ["review/brief"]
evidence: [{"type": "command", "ref": "agent-review start --reviewer <name> --brains <list> --request-file <request.json>", "expect": "the JSON request is rendered into the reviewer's prompt as 'Review request (JSON)' under its fixed role prompt"}]
---

The request is all the reviewer knows of your intent. Give it facts and
intent, not your conclusions: an unanchored read is the point of asking.
Write it outside the repository (scratch or temp dir) as one JSON object,
`agent-review/request@1`:

```json
{
  "schema": "agent-review/request@1",
  "reviewer": "<codex|claude|gemini|muse>",
  "what": {"paths": ["exact paths"], "diff": "git diff <base>..<head> or uncommitted",
           "artifacts": ["files, outputs, commands that regenerate them"]},
  "intent": "what the work must achieve",
  "requirements": ["owner requirements and decisions, with paths or record refs"],
  "context": {"decisions": ["decisions it depends on"],
              "record_refs": ["brain:entity refs the reviewer must read"],
              "ruled_out": ["approaches ruled out, and why"]},
  "scrutinize": ["specific risks to challenge"],
  "out_of_scope": ["what not to review"],
  "validation": [{"command": "...", "result": "actual result, failures included"}],
  "brains": ["the same list passed to --brains"],
  "authorization": {"read_only": true, "may_learn": false,
                    "persona_overlays": ["overlays beyond dev/reviewer, if any"]}
}
```

Keep it short: point at files and records instead of pasting them. State
what you have not verified as plainly as what you have. The reviewer adopts
the `dev/reviewer` persona, grounds cross-session claims in `brains`
(decisions and earlier reviews, followed via refs), and navigates code
through Serena when a symbol indexer is attached. A markdown brief
(`--brief-file`) still works for ad-hoc reviews; the JSON request is the
canonical form because both the author and the reviewer parse it.
