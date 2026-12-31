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
  (frontmatter `name` + `description` only — the C1 trial proved
  Codex excludes a skill whose `description` is missing, and that
  `disable-model-invocation: true` did not prevent implicit
  invocation of the trial skill; whether `allowed-tools` limits
  tools after a skill loads, and whether `user-invocable: false`
  blocks explicit user invocation of that same skill, were NOT
  established by that trial, so shipped skills rely on neither
  field) and fetching
  its current procedure from the `skills/braind` brain. No
  conversational-alias directories: Codex selects on
  name+description and needs no per-spelling dirs, so aliases are
  no-ship (item 24 disposition).
- **Agent** — Codex reads standalone per-agent `.toml` files from
  `$CODEX_HOME/agents/` (required `name`, `description`,
  `developer_instructions`; C1-proven). The shipped braind-agent
  definition (`clients/codex/agents/braind-agent.toml`, item 26)
  installs at stage 1 alongside the nine skills; `smoke.sh` requires
  it, and the installer tests assert its installed and reverted state.
- **`hooks/hooks.json` (`"$BRAIND_BIN" hook session-start --harness codex`)** — the S1 SessionStart
  pointer (fail-open, <300 tokens, self-subordinating, never talks
  to the daemon), shipped as the canonical `hooks/hooks.json`
  snippet (the legacy shell script was retired under item 56 after
  item 63 passed). `hooks.json` at `$CODEX_HOME` is the ONE canonical form:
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
braind install codex                             # stage 1: nine skills + braind-agent agent
braind install codex --hooks                     # stage 2: + SessionStart in $CODEX_HOME/hooks.json
braind install codex --stop-hook                 # stage 3: + Stop in $CODEX_HOME/hooks.json (implies --hooks)
braind install codex --uninstall --stage 3       # uninstall stage 3 (Stop) only
braind install codex --uninstall --stage 2       # uninstall stage 2 (SessionStart) only
braind install codex --uninstall --stage 1       # uninstall stage 1 (skills + agent) only
braind install codex --uninstall                 # full uninstall: stages 3, 2, 1 as one recorded op
braind install codex --revert <op>               # revert a recorded op by id
```

Target is `$CODEX_HOME` (default `~/.codex`; set-but-empty is
refused outright) — point it at a scratch directory to rehearse.
Guarantees: skill/agent copies are digest-tracked
(`.braind-codex-manifest.json` in `$CODEX_HOME`); an edited or
unmanaged destination is refused, never clobbered, unless
`--force`. Ownership intent is recorded *before* each payload
becomes visible (a `pending` manifest entry / an unsettled hooks
state), so an interruption between publishing a file and settling
its record is recoverable by the next run's retry or revert. A
pre-existing byte-identical unowned copy is left in place and
unowned, so a full install+revert preserves it, and uninstall
removes only a manifest entry matching its recorded digest exactly.
Stage 1 runs serialized under a stable never-unlinked home manifest
lock from manifest load through settle/uninstall, so overlapping
installs cannot lose each other's manifest entries, and one common
home lock (on the home directory descriptor itself, so it can
never alias a phase lock or be reopened through a swapped symlink)
is held across the *whole*
public install or uninstall — combined and single-stage commands
alike — so a combined install and a full uninstall cannot
interleave between phases and both succeed into a state matching
neither serial order. Destinations
are confined to `skills/`/`agents/`: manifest keys are validated
and symlinked parents and symlink/special-file leaves are refused,
never followed — including *any* `hooks.json` or installer
lock-path symlink, refused before stage 1 publishes (locks are
opened without following symlinks and verified regular), so no
path can ever create or alias `AGENTS.md` or the installer's own
records. Hook rollback reads the install-time record in
`.braind-codex-hooks-state.json` (original presence, published
digest, recorded commands, installer-appended groups) — validated
whole before any mutation, pending prior state included, with
script/stage/event/literal-command consistency required — never
the current checkout's snippet: cross-version revert restores the
original absence, a user-replaced `hooks.json` is kept
byte-for-byte, and reverting a stage that owns no recorded entries
touches nothing. A v1 (`created_hooks_json`-only) record restores
absence only for provably pristine shipped-legacy (07414d0) output;
anything else is preserved with the legacy rollback limitation
reported — on a v1-to-v2 *upgrade* too, which carries creation
ownership forward only for that same provably pristine pre-merge
document, so upgrading an edited v1 file never makes it deletable.
An installer-created file that gains user-authored edits
stops being installer-owned at the first observed divergence from
its recorded digest (a reinstall never re-claims edited bytes) —
likewise an installer-appended *group* whose recorded base gains a
user edit (e.g. a matcher) stops being installer-owned as a group:
the hook entry stays owned, the edited group is preserved on
revert. Reverting against an absent `hooks.json` retires that stage's
record so a later user configuration is a new baseline with its
own first backup. Hook entries are replaced/removed only on that
recorded identity (first-ever and legacy merges fall back to the exact
literal path identity under `clients/codex/hooks/scripts/`,
confined to the event that script ships for — an unrecorded
registration of the same path under another event is the user's
and is never touched by a reinstall), and
in place — removing a registration retains its empty group slot
where a following foreign group needs its index, and removes or
reuses an installer-appended trailing slot so install/revert
cycles do not accumulate empty groups; an unavoidable in-group
index shift names the affected foreign hook plus the `/hooks`
re-review step; shell expressions (`$vars`, globs), wrappers and
near-miss lookalikes are kept. `hooks.json` writes are atomic with
mode preserved under a stable never-unlinked advisory lock
(rollback state is read only after the lock is held; nothing is
ever deleted by filename pattern), the first pre-hooks backup
(`hooks.json.bak-braind-hooks`) is published atomically once and
never overwritten — only when first modifying a pre-existing user
configuration, never for an installer-created file — and reverting
an installer-created `hooks.json` removes it again, restoring its
original absence. `--dry-run` writes nothing.

### Hook trust is a human step

A merged hook is **inactive until trusted**: Codex silently skips
non-managed hooks until the user reviews them. After a stage-2
install, start Codex interactively, run `/hooks`, review the
braind-session-start definition, and trust it there. Trust records a
per-hook hash of the hook *definition* — updating the binary does not
invalidate it, but editing the definition (or changing the binary
path) requires `/hooks` re-review. Never use
`--dangerously-bypass-hook-trust` for live use; it is for scratch
probes only (verification against a scratch `CODEX_HOME` parses the
rollout JSONL and confirms a top-level `response_item` carries a
developer message payload whose
`internal_chat_message_metadata_passthrough.content_item_kinds`
names `hooks.additional_context` at an index whose corresponding
`payload.content` text *equals exactly* the startup pointer emitted by
`braind hook session-start --harness codex` — braind
strings elsewhere in a record, an unrelated sentence merely
containing the pointer's phrases, a tool-result embedding a copied
hook record, a probe codeword, a message merely mentioning the
kind, an older rollout, or a model reply proves nothing; the
matching negative control runs in a separate fresh scratch home
with a fresh rollout).

## Smoke check

```sh
bash clients/codex/scripts/smoke.sh
```

Runs the static checks of the eleven skills (`decide` and `prove-rs` also
name their server and its tools) and the agent, verifies `hooks/hooks.json`
carries the Rust `braind hook session-start --harness codex` command,
smokes the live Rust SessionStart hook against a startup payload, and
runs `stanzas/test_stanzas.sh`. Full contract coverage for the Rust
SessionStart hook and Codex installer lives in
`cargo test -p braind --test hook_session_start --test install_codex`.
