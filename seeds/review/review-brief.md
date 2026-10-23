---
title: Procedure — write a review brief
kind: skill
topics: ["review/brief"]
evidence: [{"type": "command", "ref": "agent-review start --reviewer <name> --brains <list> --brief-file <brief.md>", "expect": "the brief is appended to the reviewer's fixed role prompt as 'Brief from the author'"}]
---

The brief is all the reviewer knows of your intent. Give it facts and intent,
not your conclusions: an unanchored read is the point of asking. Write it
outside the repository (scratch or temp dir), in this shape:

```markdown
## What to review
Exact paths, diff range (`git diff <base>..<head>`, or "uncommitted changes"),
artifact files, commands that regenerate outputs.
## Intent and requirements
What the work must achieve; owner requirements and decisions, with paths or record refs.
## Context already established
Decisions it depends on, approaches ruled out (and why), relevant record refs.
## Scrutinize especially
Specific risks you want challenged.
## Out of scope
## Validation already done
Commands run and their actual results, failures included.
## Knowledge base
Brains: <the same list passed to --brains>.
## Authorization
Read-only review. (Say so explicitly if the reviewer may `learn` into a brain,
or should adopt a persona overlay beyond `Reviewer`.)
```

Keep it short: point at files and records instead of pasting them. State
what you have not verified as plainly as what you have.
