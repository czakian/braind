# clients/review — reviewer skills for every harness

`/codex-review`, `/claude-review`, `/gemini-review` and `/muse-review`: a
headless, multi-turn review of the current work by another model, the same
way from Claude Code, Codex, Antigravity (agy) and Muse.

| File | Role |
|---|---|
| `reviewers.toml` | **Central config**: harness, model, effort, turn limit, timeout and tool permissions per reviewer |
| `reviewer-prompt.md` | The reviewer's fixed prompt: role and purpose, adopt the `Reviewer` (`dev/reviewer`) persona from braind, `/think` with explicit `brains` for cross-session decisions, Serena for code navigation, read-only, and the JSON reply format the runner parses |
| `agent-review` | The runner: `start`, `reply`, `wait`, `show`, `list`, `config` (Python 3.11+, stdlib only) |
| `skills/agent-review/SKILL.md` | **The one canonical skill**: invariant contract plus the JSON request/result formats; the procedure is fetched from the `skills/review` brain ([seeds/review](../../seeds/review/)) |
| `skills/<alias>/SKILL.md` | `claude-review`, `codex-review`, `gemini-review`, `muse-review`: generated aliases of `agent-review`, preset to one reviewer (`scripts/gen-aliases.sh`; edit the canonical skill, rerun, commit) |
| `install.sh` | Links `~/.agents/review`, `~/.agents/skills/<skill>`, each present harness's skill dir and `~/.local/bin/agent-review` (Muse reads `~/.agents/skills` directly — no per-harness link) |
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

## Formats and multi-turn protocol

The canonical **request** is one JSON object (`agent-review/request@1`),
passed with `start --request-file`: what to review (paths/diff/artifacts),
intent, requirements, recorded context (decisions, record refs, ruled-out
approaches), scrutiny, validation already run, `brains`, and authorization
(read-only, persona overlays). A markdown `--brief-file` still works for
ad-hoc reviews. Every reviewer **reply** is one JSON object
(`agent-review/result@1`: status, verdict, severity-ranked findings,
questions, verified / not-verified, knowledge-base notes) — the runner
parses it and `show <id> --json` returns it under `result`, so the calling
agent never eyeballs prose. (The legacy `REVIEW-STATUS:` trailer is still
recognized for old transcripts.) The calling agent answers questions with
`agent-review reply <id> --file answers.md`, which resumes the reviewer's
own native session:

| Reviewer | Turn 1 | Later turns | Notes |
|---|---|---|---|
| codex | `codex exec --json -s read-only` | `codex exec resume <thread_id>` | `brains.think` is pre-approved (`-c mcp_servers.brains.tools.think.approval_mode="approve"`): headless codex otherwise rejects MCP calls ("approval policy is never") |
| claude | `claude -p --session-id <uuid>` | `claude -p --resume <uuid>` | read-only tool allowlist; the calling session's `CLAUDE*` env vars are stripped |
| gemini | `agy --print=… --mode plan` | `agy --conversation <id>` | `gemini-4-neon` + `--effort` resolves to `gemini-4-neon-<effort>` (default `xhigh`); prompts over 100 kB go by file |
| muse | `muse exec --json --session-id <uuid>` | same `--session-id` reused | reply text is the `run.terminal.completed` payload; read-only via `--disable-write --disable-shell`; the workspace must be trusted for Muse to load MCP servers (`brains`, `serena`) |

Exit codes: 0 reply ready, 1 turn failed, 2 usage error, 3 still running
(`--detach`, or `wait` timed out — call `wait` again).

## Brains, personas and Serena

braind must be installed and its daemon reachable for any of this to ground
a review: `./install.sh --start --seed` installs it and seeds `personas`,
`skills/braind` and `skills/review`; `./install.sh` also registers the
`brains` MCP server (and Serena) with every harness present, Muse
included. Without braind the reviewer says so and reviews ungrounded.

`--brains` is required (the caller's attached brains, or `none`); the runner
writes them into the reviewer's prompt, and the reviewer passes them on every
`think` because its own MCP session has nothing attached — that is how it
reasons across sessions: prior decisions, earlier reviews, and the record
refs the request names, followed directly rather than re-searched. It adopts
the `Reviewer` persona (`dev/reviewer`) from `personas`, plus any overlays
the request's `authorization.persona_overlays` names. When a harness has the
Serena MCP server, the reviewer navigates code through its symbol tools
(the project is pre-activated by the author's root session; reviewers never
activate or switch it). Reviewers do not write to brains unless the request
authorizes it; they propose records for the author instead.
