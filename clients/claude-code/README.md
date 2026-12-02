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
- **Aliases** — the conversational spellings of the nine (`/learned`,
  `/learning`, `/forgot`, `/attaching`, `/created-brain`, …): thirty more
  `skills/<alias>/SKILL.md`, user-only (`disable-model-invocation`, so the
  model's skill listing stays the nine), each a copy of its skill's
  contract and tools. They are generated: edit the table in
  `scripts/gen-aliases.sh` (or the skill) and rerun it; `smoke.sh` fails
  on drift.
- **`agents/braind-agent.md`** — the sub-agent for orchestrated dispatch:
  an assignment is `brain` + item id, fetched exact with `plan get`;
  explicit `brains` / `brain` on every call (sub-agents share the
  parent's transport session, so they never `attach`).
- **`hooks/scripts/`** — dev tooling, wired per project via
  `.claude/settings.json` (`hooks/hooks.json` wires nothing):
  `rustfmt-on-write.sh`, `codex-review-on-commit.sh`,
  `codex-plan-adversarial-review.sh` (need the codex plugin; fail open),
  and the item-15 dispatch seam (advisory only, brain-enabled repos,
  contract-tested via scratch-installed copies in
  `hooks/tests/test_dispatch_hooks.sh`; live wiring is gated on
  item 14): `braind-dispatch-guard.sh` (`PreToolUse` `Agent|Task` —
  verifies brain+item, persona and explicit brains are carried and
  names what is missing, braind-agent types included),
  `braind-planning-exit.sh` (`PreToolUse` `ExitPlanMode` — injects the
  braind-flow checklist when the plan lacks it; never a
  permissionDecision, so the native plan-approval prompt is
  preserved) and `braind-dispatch-return.sh` (`PostToolUse`
  `Agent|Task` — flags an executor return with no braind refs and no
  explicit nothing-durable/read-only result). The item-8 rare seams
  (also advisory, brain-gated, contract- and scratch-tested in
  `hooks/tests/test_lifecycle_hooks.sh`; live wiring gated on
  item 14): `braind-session-start.sh` (`SessionStart` — thin pointer
  at the `brains` server, with a post-compaction re-injection text
  for `source=compact`), `braind-stop-sweep.sh` (`Stop` — opt-in
  only via `.braind/stop-sweep.enabled` or `BRAIND_STOP_SWEEP=1`;
  asks the model to learn anything durable before finishing, and
  stays silent whenever restrictions, scope or eligibility are not
  verifiable) and `braind-compact-observe.sh` (`PreCompact`/
  `PostCompact` — counts boundaries only; on Muse a
  PreCompact hook's stdout reaches just the compaction summarizer,
  so it is never a learn channel and this hook emits nothing).

Tool names depend on who registers the server: `mcp__brains__<verb>` for a
user-scope registration, `mcp__plugin_braind_brains__<verb>` when this
plugin provides it. A plugin server at the same endpoint as a user-scope
one is deduplicated and the user-scope entry wins, so the two may coexist
when they point at the SAME daemon (the tools are then `mcp__brains__*`);
never point them at different daemons. The skills accept either name.

## Install

1. The daemon: from the repo root, `./install.sh --start --seed` (see
   `./install.sh --help`; it refuses to replace a daemon it did not
   install). `--seed` imports `seeds/braind` into `skills/braind` and
   `personas/` into `personas`.
2. The plugin: the repo root is a local marketplace —
   `claude plugin marketplace add <repo>`, then
   `claude plugin install braind@braind` (it reads from the checkout, so a
   pull updates it). For one session instead:
   `claude --plugin-dir <repo>/clients/claude-code`. The plugin's server
   reads `BRAIND_URL` (default `http://127.0.0.1:27246/mcp`) and
   `BRAIND_HOME` (default `~/.braind`): for a daemon on another port or
   home, export BOTH wherever Claude Code starts — always, while the plugin
   is installed. A user-scope registration (the `add-json` command
   `install.sh` prints; a headersHelper, so the token is never stored in
   `~/.claude.json`) is optional on top of it, and must name the same URL,
   or the session sees two daemons.
3. The agent type: the plugin's agent is `braind:braind-agent`, but
   personas and the dispatch guard name the bare `braind-agent` — install
   it user-scope too (and again after pulling a change to it):
   `install -D -m644 clients/claude-code/agents/braind-agent.md ~/.claude/agents/braind-agent.md`.

Other MCP clients — Codex, agy, Muse, anything without a headersHelper —
register `braind connect`, a stdio server the binary relays to the
daemon, so the token never enters their config (`install.sh` prints both
commands for its home):

```sh
codex mcp add brains --env BRAIND_HOME=$HOME/.braind -- ~/.local/bin/braind connect
agy mcp add --env BRAIND_HOME=$HOME/.braind brains ~/.local/bin/braind connect
```

Muse needs no manual step: `install.sh` always registers `brains` (and
`serena`) in its user settings when the `muse` CLI is present, and
[clients/muse/](../muse/) carries its skills, agent overlay and hooks.

Without it, those agents hand-roll HTTP calls with the token from
`~/.braind/token`, and every such script shares one sessionless space.

Coming from v0 (the onyx cutover, 2026-10-15), in this order:
1. Stop and disable the v0 unit and its timers; move the v0 home aside
   (`mv ~/.braind ~/.braind-v0`) with its units and binaries, since
   `install.sh` refuses all three.
2. `./install.sh` (no `--start`); link the v0 model cache into the new
   home; `braind migrate --from ~/.braind-v0 --dry-run`, then without
   `--dry-run`.
3. `./install.sh --start --seed`, then
   `braind corpus import personas --brain personas --update` so the v1
   persona text replaces migrated v0 records of the same title.
4. Remove the v0 client pieces under `~/.claude`: the `brains`
   registration (it carries the old token as a static header), the bare
   commands (`think`, `learn`, `relearn`, `forget`, `brains`, `seed`,
   `dev`, `brain-export`, `brain-import`, `agentic`, `agentic-fork`), the
   v0 `agents/braind-agent.md`, and the `braind-precompact-rearm.sh`
   PreCompact hook.
5. Only then install the v1 side: re-register `brains` with the helper
   command, install the plugin and the bare agent as above, and replace
   `hooks/braind-dispatch-guard.sh` with `hooks/scripts/`'s.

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
nine skills carry their contract frontmatter and point at `skills/braind`,
and the aliases are exactly what `scripts/gen-aliases.sh` writes.
With `BRAIND_SMOKE_HOME=<a v1 home>` it also runs a live round trip
against that daemon (initialize → tools/list → attach a throwaway brain →
learn → think → delete), and refuses to write unless the server exposes
the v1 verbs. For a throwaway daemon with no models:
`cargo run -p braind --example smoke_daemon -- <empty dir> <port>`.
