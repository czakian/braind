# braind — Claude Code plugin

The client half of **braind** v1 (see the repo's `docs/DESIGN-v1.md` §8):
one daemon per host serves brain partitions over MCP; the repo's
`install.sh` registers that daemon with Claude Code, and this plugin
carries the nine user-facing skills.

## What it installs

The plugin declares no MCP server. `install.sh` registers `brains` for the
user as the stdio shim (`braind shim --harness claude` with `BRAIND_HOME`),
so a session is one registered bus agent and the token stays in the braind
home.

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
- **`hooks/hooks.json` & `hooks/scripts/`** — plugin release `1.1.0`
  (`hooks/hooks.json`, item 73) wires the compiled Rust hooks
  `braind hook session-start --harness claude` (`SessionStart`: the
  think/learn pointer and the bus seam pointer on startup, resume, clear,
  fork and compaction) and `braind hook stop --harness claude` (`Stop` interactive
  learn-sweep under policy N/C; `-p` and non-tty redirected runs stay
  silent). Legacy `braind-stop-sweep.sh` and `braind-bus-session-start.sh`
  were removed after the 1.1.0 release. Remaining optional scripts in
  `hooks/scripts/` (wired per project via `.claude/settings.json`):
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
  explicit nothing-durable/read-only result). Remaining item-8 scripts
  (tested in `hooks/tests/test_lifecycle_hooks.sh`):
  `braind-session-start.sh` (`SessionStart` — the same think/learn pointer
  for a session without the plugin; do not wire it beside the plugin)
  and `braind-compact-observe.sh` (`PreCompact`/`PostCompact` — counts
  boundaries only, emits no stdout).

The tools are `mcp__brains__<verb>`, from the one user-scope registration.
A side-by-side daemon registers under its own `--name`.

## Install

1. The daemon and the MCP registration: from the repo root,
   `./install.sh --start --seed` (see `./install.sh --help`; it refuses to
   replace a daemon it did not install). `--seed` imports `seeds/braind`
   into `skills/braind` and `personas/` into `personas`. To register by
   hand:
   `claude mcp add -s user brains -e BRAIND_HOME=$HOME/.braind -- ~/.local/bin/braind shim --harness claude`.
2. The plugin: the repo root is a local marketplace —
   `claude plugin marketplace add <repo>`, then
   `claude plugin install braind@braind` (it reads from the checkout, so a
   pull updates it). For one session instead:
   `claude --plugin-dir <repo>/clients/claude-code`.
3. The agent type: the plugin's agent is `braind:braind-agent`, but
   personas and the dispatch guard name the bare `braind-agent` — install
   it user-scope too (and again after pulling a change to it):
   `install -D -m644 clients/claude-code/agents/braind-agent.md ~/.claude/agents/braind-agent.md`.

Other MCP clients register the same stdio shim under their own harness
name, so the token never enters their config (`install.sh` registers the
ones it detects and prints the command for the others):

```sh
codex mcp add brains --env BRAIND_HOME=$HOME/.braind -- ~/.local/bin/braind shim --harness codex
agy mcp add --env BRAIND_HOME=$HOME/.braind brains -- ~/.local/bin/braind shim --harness agy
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
5. Only then install the v1 side: register `brains` as above, install
   the plugin and the bare agent, and replace
   `hooks/braind-dispatch-guard.sh` with `hooks/scripts/`'s.

## Trial session

To try the skills against a v1 daemon installed beside another one (e.g.
`./install.sh --name braind-v1 --home ~/.braind-v1 --port 27346`, which
listens for gRPC on 27347) without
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
eleven skills carry their contract frontmatter and point at `skills/braind`
(`decide` and `prove-rs` also pre-approve their server's tools), no skill
lacks a contract, the plugin declares no MCP server, and the aliases are
exactly what `scripts/gen-aliases.sh` writes.
With `BRAIND_SMOKE_HOME=<a v1 home>` it also runs a live round trip
against that daemon (initialize → tools/list → attach a throwaway brain →
learn → think → delete), and refuses to write unless the server exposes
the v1 verbs. For a throwaway daemon with no models:
`cargo run -p braind --example smoke_daemon -- <empty dir> <port>`.
