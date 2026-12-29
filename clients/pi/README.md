# braind pi client

braind for the [pi coding harness](https://pi.dev): a session-start
pointer extension, the eleven braind skills, and the `braind-agent`
subagent, shipped as one pi package.

## What it installs

- `extensions/braind.ts` — daemon-free S1 pointer injection. On
  `session_start` it arms a one-shot pointer; the session's first
  user run injects one thin message naming the `brains` MCP server
  (`mcp__brains__<verb>`) and the think/learn discipline. It never
  talks to the daemon, renders no event previews, and acks nothing
  (seam law); any error drops the pointer and the session continues.
- `extensions/model-blocklist.ts` — hides blocked models from the
  `/model` picker and `Ctrl+P` model cycling using a persistent
  blocklist in `~/.pi/agent/model-blocklist.json` (`$PI_CODING_AGENT_DIR`
  honored). Run `/model-blocklist` for the interactive editor or
  `/model-blocklist add|remove|list|clear|toggle <pattern>`.
- `skills/*` — the eleven skill contracts (`attach`, `create-brain`,
  `create-skill`, `decide`, `detach`, `discover`, `forget`, `learn`,
  `prove-rs`, `relearn`, `scheme`). No conversational alias dirs:
  pi advertises each skill by name + description and loads on match,
  and `/skill:<name>` forces one, so aliases would only dilute
  selection.
- `agents/braind-agent.md` — pi-subagents custom agent rendering the
  item-7 canonical contract (`docs/braind-agent-canonical.draft.md`)
  verbatim under a pi wrapping preamble. Draft status: the canonical
  text is still a draft, and its "shared transport session" line
  describes the other harnesses — a pi child opens its own MCP
  connections, so the preamble restates the mechanism while keeping
  the never-attach rule intact.

## Prerequisites

- pi on `PATH` (`curl -fsSL https://pi.dev/install.sh | sh`).
- A running braind daemon (the `brains` MCP server relays to it).
- [pi-subagents](https://www.npmjs.com/package/pi-subagents)
  (`pi install npm:pi-subagents`) for the `braind-agent` definition
  to be selectable; without it the extension and skills still work.

## Install

Full install (recommended — registers MCP + package + `AGENTS.md`):

```sh
./install.sh
```

Package only (MCP registration stays with the root installer):

```sh
clients/pi/install.sh
```

Manual equivalents:

```sh
pi mcp add brains --env BRAIND_HOME=~/.braind -- braind shim --harness pi
pi install /path/to/braind/clients/pi
```

Uninstall the package (`clients/pi/install.sh --uninstall`,
`pi remove`); MCP entries remove with `pi mcp remove <name>`.

## MCP servers

The root `install.sh` registers `brains` (`braind shim --harness
pi`), `braind-decide`, `braind-prove-rs`, and `lean4` (when
`lean-beam-mcp` exists) via `pi mcp add`, with the usual
same/absent/different preflights against `~/.pi/agent/mcp.json`
(`$PI_CODING_AGENT_DIR` honored). Global instructions ride the
shared `~/.agents/AGENTS.md` through the
`~/.pi/agent/AGENTS.md` symlink owned by
`clients/agents/install.sh`.

## Troubleshooting

- `pi list` — is the braind package listed? If not, rerun
  `clients/pi/install.sh`.
- `pi mcp list` — do the servers connect? If `brains` is missing,
  the root install's MCP step was skipped or the daemon is down.
- `/mcp` inside a session, then `/reload` after changing anything
  outside the session.
- `clients/pi/scripts/smoke.sh` — static self-check (manifest,
  skills, extension seam law, agent verbatim rendering, installer
  wiring).
