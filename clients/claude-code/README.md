# braind — Claude Code Plugin

Claude Code client plugin for **braind** composable knowledge partitions.
Installs nine slash-command stubs (`/learn`, `/think`, `/relearn`, `/forget`,
`/brains`, `/brain-export`, `/brain-import`, `/seed`, `/dev`), the
`braind-agent` sub-agent definition for orchestrated dispatch, and a set of
dev-tooling hook scripts (rustfmt-on-write, codex review-on-commit,
dispatch-contract guard).

> **v1 rebuild in progress.** The stubs speak the brains MCP verb surface
> (`think`, `learn`, `expand`, …). The v0 daemon that used to serve it was
> retired (see the repo README); the v1 daemon (thin, one per host,
> SQLite + Lance partitions) is forthcoming. Sessions will ride the MCP
> transport's own `Mcp-Session-Id`, so the v0 static-header workaround and
> SessionStart bootstrap hook do not return — `braind:attach` binds each
> session's merged search space directly. Until it lands, the stubs'
> embedded fallback playbooks still document each verb's protocol.

---

## Requirements

- **codex plugin (`codex@openai-codex`)** — optional. The plan-execution
  personas (`/dev architect|orchestrator|junior_dev`) invoke
  `/codex:adversarial-review` and `/codex:review`, and the review hooks in
  `hooks/scripts/codex-*.sh` ride its companion script
  (`claude plugin marketplace add openai/codex-plugin-cc && claude plugin
  install codex@openai-codex`, then `/codex:setup` once to authenticate).
  Everything fails open without it — reviews are skipped, never blocking.

---

## Install

### Marketplace-less local install

```sh
claude plugin install /path/to/braind/clients/claude-code
```

Or point Claude Code at this directory with the `--plugin-dir` flag:

```sh
claude --plugin-dir /path/to/braind/clients/claude-code
```

To install once and have it apply to all sessions, add it to your user plugin list:

```sh
claude plugin install --scope user /path/to/braind/clients/claude-code
```

### Seed the toolbox and personas partitions

Stubs fetch their current playbook from a `toolbox` brain at runtime; the
seed corpora live in this repo under `skills/` and `personas/`. The v1
import path (corpus → partition) replaces the retired daemon's
`import_corpus`.

---

## Stubs

Each stub under `commands/` follows a two-path design:

1. **Primary path** — fetches the current playbook record from the `toolbox`
   brain via `mcp__brains__think { filter: {kind: "skill"}, brains:
   ["toolbox"] }`, expands it, and executes it. The toolbox is the live
   source of truth; playbooks improve in place without redeploying the
   plugin.
2. **Fallback path** — each stub embeds a condensed copy of its verb's
   playbook (sourced from `skills/*.md` at plugin creation time). Used when
   no brains server is available or the toolbox partition is empty.

| Stub | Tools used |
|---|---|
| `/learn` | think, learn, relearn, expand, feedback |
| `/think` | think, expand, attach_brains, feedback, learn |
| `/relearn` | think, relearn, expand |
| `/forget` | think, forget, expand |
| `/brains` | attach_brains, detach_brains, list_brains, brain_status, create_brain |
| `/brain-export` | export_brain, brain_status |
| `/brain-import` | import_brain, list_brains |
| `/seed` | think, learn, create_brain, import_corpus, brain_status, feedback |
| `/dev` | think, expand, feedback, attach_brains |

---

## Hook scripts

`hooks/hooks.json` wires no lifecycle hooks in the v1 base — sessions ride
the MCP transport's own session id, so attachment needs no bootstrap. The
scripts under `hooks/scripts/` are dev-tooling, wired per-project via
`.claude/settings.json`:

- `rustfmt-on-write.sh` — PostToolUse(Edit|Write): format Rust files as
  they change.
- `codex-review-on-commit.sh` / `codex-plan-adversarial-review.sh` —
  async adversarial review on commits and plans (needs the codex plugin).
- `braind-dispatch-guard.sh` — PreToolUse(Agent): advisory reminder that
  sub-agent dispatches in a brain-enabled repo should deliver the brains
  contract (braind-agent type or an explicit prompt contract).

---

## Smoke check

```sh
bash clients/claude-code/scripts/smoke.sh
```

Checks: `bash -n` on hook scripts, JSON validity of `plugin.json` and
`hooks.json`, required plugin fields, and command file presence. Exits
nonzero on any failure.
