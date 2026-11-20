# clients/review — reviewer skills for every harness

`/codex-review`, `/claude-review` and `/gemini-review`: a headless,
multi-turn review of the current work by another model, the same way from
Claude Code, Codex and Antigravity (agy).

| File | Role |
|---|---|
| `reviewers.toml` | **Central config**: harness, model, effort, turn limit, timeout and tool permissions per reviewer |
| `reviewer-prompt.md` | The reviewer's fixed prompt: role and purpose, adopt the `Reviewer` persona, `/think` with explicit `brains`, read-only, the Q&A protocol and the `REVIEW-STATUS` trailer the runner parses |
| `agent-review` | The runner: `start`, `reply`, `wait`, `show`, `list`, `config` (Python 3.11+, stdlib only) |
| `skills/<skill>/SKILL.md` | Invariant contracts; the procedure is fetched from the `skills/review` brain ([seeds/review](../../seeds/review/)) |
| `install.sh` | Links `~/.agents/review`, `~/.agents/skills/<skill>`, each present harness's skill dir and `~/.local/bin/agent-review` |
| `smoke.sh`, `test_agent_review.py` | Static checks and offline round trips against fake CLIs |

## Install

    ./install.sh --agents --seed      # from the repo root, with the daemon running
    clients/review/install.sh         # links only

## Configuration and overrides

`reviewers.toml` holds the defaults; a skill invocation overrides `model` and
`effort` for one review (`/codex-review effort=high model=gpt-6-sol …`).
`efforts` lists what each harness accepts. `AGENT_REVIEW_CONFIG` points the
runner at another config, `AGENT_REVIEW_STATE` moves the per-review state
(default `~/.local/state/agent-review/<review-id>/`: prompts, replies, raw CLI
output, `meta.json`).

## Multi-turn protocol

Each reviewer reply ends with `REVIEW-STATUS: QUESTIONS` or
`REVIEW-STATUS: COMPLETE`. The calling agent answers with
`agent-review reply <id> --file answers.md`, which resumes the reviewer's own
native session:

| Reviewer | Turn 1 | Later turns | Notes |
|---|---|---|---|
| codex | `codex exec --json -s read-only` | `codex exec resume <thread_id>` | `brains.think` is pre-approved (`-c mcp_servers.brains.tools.think.approval_mode="approve"`): headless codex otherwise rejects MCP calls ("approval policy is never") |
| claude | `claude -p --session-id <uuid>` | `claude -p --resume <uuid>` | read-only tool allowlist; the calling session's `CLAUDE*` env vars are stripped |
| gemini | `agy --print=… --mode plan` | `agy --conversation <id>` | `gemini-4-neon` + `--effort` resolves to `gemini-4-neon-<effort>` (default `xhigh`); prompts over 100 kB go by file |

Exit codes: 0 reply ready, 1 turn failed, 2 usage error, 3 still running
(`--detach`, or `wait` timed out — call `wait` again).

## Brains

`--brains` is required (the caller's attached brains, or `none`); the runner
writes them into the reviewer's prompt, and the reviewer passes them on every
`think` because its own MCP session has nothing attached. It also reads its
persona from `personas`. Reviewers do not write to brains unless the brief
authorizes it; they propose records for the author instead.
