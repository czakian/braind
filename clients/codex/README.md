# braind — Codex client

The Codex half of **braind** v1: one daemon per host serves brain
partitions over MCP; this client connects Codex to it and carries the
same nine user-facing skills as the other clients. Codex facts below
were proven on codex-cli 0.171.0 in scratch rollouts (the C1 probe,
hooks plan item 20), not inferred from docs or from other harnesses.

## What it installs

- **MCP registration (not here — the root installer):** `./install.sh`
  prints the Codex registration
  (`codex mcp add brains --env BRAIND_HOME=<braind home> -- braind connect`);
  run that once. Codex surfaces the server's tools verbatim as
  `mcp__brains__<verb>`, and the skill stubs name exactly those.
- **`skills/`** — the nine user-facing skills (`create-brain`,
  `create-skill`, `attach`, `detach`, `learn`, `relearn`, `forget`,
  `discover`, `scheme`), each carrying only the invariant contract
  (frontmatter `name` + `description` only — Codex ignores
  `allowed-tools` / `disable-model-invocation` / `user-invocable`,
  and excludes a skill whose `description` is missing) and fetching
  its current procedure from the `skills/braind` brain. No
  conversational-alias directories: Codex selects on
  name+description and needs no per-spelling dirs, so aliases are
  no-ship (item 24 disposition).
- **Agent** — Codex reads standalone per-agent `.toml` files from
  `$CODEX_HOME/agents/` (required `name`, `description`,
  `developer_instructions`; C1-proven). The braind-agent definition
  is item 26 and does not ship yet; when `clients/codex/agents/*.toml`
  exists, stage 1 installs it alongside the skills.
- **`hooks/scripts/braind-session-start.sh`** — the S1 SessionStart
  pointer (fail-open, <300 tokens, self-subordinating, never talks
  to the daemon), shipped as the canonical `hooks/hooks.json`
  snippet. `hooks.json` at `$CODEX_HOME` is the ONE canonical form:
  Codex treats an inline `[hooks]` TOML table as equivalent, and
  having both fires every hook twice. Delivery as
  `hooks.additional_context` developer items is C1-proven, salience
  3/3 hook-only codewords in that probe — effectiveness is claimed
  only at that measured rate. There is **no Stop learn-sweep**: the
  C5a spike captured zero ordered learn traces, item 31 closed it as
  the early-learning floor, and no Pre/PostCompact hooks ship
  (Codex gives them no `additionalContext` channel).
- **No `AGENTS.md`**: this installer writes none, anywhere.
  `~/.codex/AGENTS.md` symlinks the shared `~/.agents/AGENTS.md` and
  the bootstrap item owns that layer — one owner, no double-writes.

## Install — staged, one canary stage at a time

Stages match the item-21 regression protocol exactly; never bundle
stages, and a regression revert is one command per stage.

```sh
clients/codex/install.sh                    # stage 1: skills (+agent when shipped)
clients/codex/install.sh --hooks            # stage 2: + SessionStart in $CODEX_HOME/hooks.json
clients/codex/install.sh --hooks --stop-hook  # stage 3: REFUSED today (item 31 floor; no Stop ships)
clients/codex/install.sh --uninstall --stage 2   # revert stage 2 only
clients/codex/install.sh --uninstall --stage 1   # revert stage 1 only
clients/codex/install.sh --uninstall             # revert everything managed
```

Target is `$CODEX_HOME` (default `~/.codex`) — point it at a scratch
directory to rehearse. Guarantees: skill/agent copies are
digest-tracked (`.braind-codex-manifest.json` in `$CODEX_HOME`); an
edited or unmanaged destination is refused, never clobbered, unless
`--force`, and uninstall keeps edited copies. Hook entries are
replaced/removed only on an exact literal identity (the absolute
shell-quoted path under `clients/codex/hooks/scripts/` this
installer writes); same-directory foreign scripts, wrappers and
near-miss lookalikes are kept. `hooks.json` writes are atomic with
mode preserved, and the first pre-hooks backup
(`hooks.json.bak-braind-hooks`) is created once and never
overwritten. `--dry-run` writes nothing.

### Hook trust is a human step

A merged hook is **inactive until trusted**: Codex silently skips
non-managed hooks until the user reviews them. After a stage-2
install, start Codex interactively, run `/hooks`, review the
braind-session-start definition, and trust it there. Trust records a
per-hook hash of the hook *definition* — editing the script does not
invalidate it, but editing the definition (or reinstalling from a
different checkout path) requires `/hooks` re-review. Never use
`--dangerously-bypass-hook-trust` for live use; it is for scratch
probes only (the installer's own closing verify command runs it
against a scratch `CODEX_HOME`).

## Smoke check

```sh
bash clients/codex/scripts/smoke.sh
```

Runs the static skill checks plus both hook test files
(`hooks/tests/test_lifecycle_hooks.sh` and
`hooks/tests/test_install_hooks.sh`, the latter entirely against
scratch `CODEX_HOME`s).
