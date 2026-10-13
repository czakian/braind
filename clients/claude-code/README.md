# braind — Claude Code plugin

The client half of **braind** v1 (see the repo's `docs/DESIGN-v1.md` §8):
one daemon per host serves brain partitions over MCP; this plugin connects
Claude Code to it and carries the nine user-facing skills.

## What it installs

- **`.mcp.json`** — the `brains` server: streamable HTTP on loopback
  (`${BRAIND_URL:-http://127.0.0.1:27246/mcp}`), authenticated by
  `bin/braind-auth-headers.sh`, a `headersHelper` that reads the bearer
  token from `$BRAIND_HOME/token` (default `~/.braind/token`) at connect
  time — the token is never stored in the plugin. Sessions ride the MCP
  transport's own `Mcp-Session-Id`: no custom headers, no SessionStart
  bootstrap.
- **`skills/`** — the nine user-facing skills, invoked as
  `/braind:<skill>`: `create-brain`, `create-skill`, `attach`, `detach`,
  `learn`, `relearn`, `forget`, `discover`, `scheme`. Each `SKILL.md`
  carries only the **invariant contract** — what it is for, which tools it
  may call, what it must confirm with the user. The current best
  **procedure** is a record in the `skills/braind` brain that the skill
  tells the agent to fetch; agents improve it by relearning, and every
  agent on the host shares the improvement (§8.1). `think` is deliberately
  not a skill: agents search without being told to.
- **`agents/braind-agent.md`** — the sub-agent for orchestrated dispatch:
  an assignment is `brain` + item id, fetched exact with `plan get`;
  explicit `brains` / `brain` on every call (sub-agents share the
  parent's transport session, so they never `attach`).
- **`hooks/scripts/`** — dev tooling, wired per project via
  `.claude/settings.json` (`hooks/hooks.json` wires nothing):
  `rustfmt-on-write.sh`, `codex-review-on-commit.sh`,
  `codex-plan-adversarial-review.sh` (need the codex plugin; fail open),
  and `braind-dispatch-guard.sh` (an advisory nudge when a dispatch in a
  brain-enabled repo carries no braind contract).

Tool names depend on who registers the server: `mcp__brains__<verb>` for a
user-scope registration, `mcp__plugin_braind_brains__<verb>` when this
plugin provides it. A plugin server at the same endpoint as a user-scope
one is deduplicated and the user-scope entry wins, so register ONE: this
plugin, or `claude mcp add` — not both. The skills accept either name.

## Install

1. The daemon: from the repo root, `./install.sh --start --seed` (see
   `./install.sh --help`; it refuses to replace a daemon it did not
   install). `--seed` imports `seeds/braind` into `skills/braind`.
2. The plugin: `claude plugin install --scope user <repo>/clients/claude-code`
   (or `claude --plugin-dir <repo>/clients/claude-code` for one session).
   For a daemon on another port or home, export `BRAIND_URL` and
   `BRAIND_HOME` before starting Claude Code.

Coming from v0: import the v0 brains with
`braind migrate --from <v0 home> --dry-run` (plan) and then without
`--dry-run` into a fresh v1 home (daemon stopped); remove the v0 `brains`
user-scope registration (`claude mcp remove brains`) and the v0 hooks it
installed under `~/.claude/` before relying on this plugin.

## Trial session

To try the skills against a v1 daemon installed beside another one (e.g.
`./install.sh --name braind-v1 --home ~/.braind-v1 --port 27247`) without
installing the plugin or writing to `~/.claude`:

```sh
clients/claude-code/scripts/trial-session.sh ~/.braind-v1 [claude args…]
```

For that one session it registers the daemon as `brains` (shadowing a
user-scope `brains`, so a v0 daemon is never called), loads this
checkout's plugin, defines `braind-agent` from it (outranking a
user-scope copy), and allows the braind tools — no permission prompts.
Bare v0 commands still installed under `~/.claude/commands` (`/think`,
`/learn`, …) speak v0 tool names; use the `/braind:*` skills.

## Smoke check

```sh
bash clients/claude-code/scripts/smoke.sh
```

Static checks always: hook scripts parse, manifests are valid JSON, the
nine skills carry their contract frontmatter and point at `skills/braind`.
With `BRAIND_SMOKE_HOME=<a v1 home>` it also runs a live round trip
against that daemon (initialize → tools/list → attach a throwaway brain →
learn → think → delete), and refuses to write unless the server exposes
the v1 verbs. For a throwaway daemon with no models:
`cargo run -p braind --example smoke_daemon -- <empty dir> <port>`.
