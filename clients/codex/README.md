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
  only at that measured rate. The pointer also appends the P1 bus
  seam text verbatim (`SEAM_POINTER_TEXT` in
  `crates/braind/src/bus.rs`, plan/braind-next item 47) — static,
  daemon-free text naming the bus digest/inbox pull. There is **no
  Stop learn-sweep and no Stop presentation**: the C5a spike
  captured zero ordered learn traces, item 31 closed it as the
  early-learning floor, and item 47 records the same envelope-only
  floor for bus presentation (Codex S2 = envelope piggyback on the
  next verb call plus explicit bus pulls; the S1 pointer above is
  the only seam). No Pre/PostCompact hooks ship (Codex gives them
  no `additionalContext` channel).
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

Target is `$CODEX_HOME` (default `~/.codex`; set-but-empty is
refused outright) — point it at a scratch directory to rehearse.
Guarantees: skill/agent copies are digest-tracked
(`.braind-codex-manifest.json` in `$CODEX_HOME`); an edited or
unmanaged destination is refused, never clobbered, unless
`--force`, and uninstall removes only a manifest entry matching
its recorded digest exactly, so copies this installer never wrote
(including byte-identical ones) always survive. Destinations are
confined to `skills/`/`agents/`: manifest keys are validated and
symlinked parents, symlink/special-file leaves, and a `hooks.json`
symlinked out of `$CODEX_HOME` are refused, never followed. Hook
entries are replaced/removed only on an exact literal identity (a
supported literal spelling of the absolute path under
`clients/codex/hooks/scripts/` this installer writes), only for
stages this checkout actually ships, and in place — foreign groups
keep their values and positions (Codex trust keys are positional);
shell expressions (`$vars`, globs), wrappers and near-miss
lookalikes are kept. `hooks.json` writes are atomic with mode
preserved, the first pre-hooks backup
(`hooks.json.bak-braind-hooks`) is published atomically once and
never overwritten, and reverting an installer-created `hooks.json`
removes it again, restoring its original absence. `--dry-run`
writes nothing.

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
against a scratch `CODEX_HOME`, and prints its sentinel only when
the scratch rollout contains the hook's `hooks.additional_context`
item — a model reply parroting a codeword proves nothing; the
installer also prints the matching negative control).

## Smoke check

```sh
bash clients/codex/scripts/smoke.sh
```

Runs the static skill checks plus both hook test files
(`hooks/tests/test_lifecycle_hooks.sh` and
`hooks/tests/test_install_hooks.sh`, the latter entirely against
scratch `CODEX_HOME`s).
