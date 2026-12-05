# Handoff — braind launch orchestration (updated 2026-12-05)

You are picking up a `/dev orchestrator` session driving the pure-Rust
hooks port (`plan/braind-hooks`) and the bus / gRPC transport
(`plan/braind-next`) to launch. Read this file first, then follow the
pointers into the two plan brains. Do not re-derive state from old
session transcripts; the ledgers are the source of truth.

## The goal and what is pre-approved

LAUNCH GOAL: `plan/braind-hooks:01M903BSYG1KCMSKVH5BKDWNQN`, "deployed +
switched". Everything merged and gate-green; braind deployed on onyx;
scratch proofs passed; live switchovers done at the owner-go points,
through soak closeout (next gate 61, hooks gate 66); ledgers reconciled;
this file refreshed; main pushed.

Pre-approved by the owner (no need to ask):
- Deploy to onyx via hooks item 52, including restarting `braind.service`.
- Paid model runs in SCRATCH homes only, for hooks items 57, 72, 76 and 78.
- Push `main` once the final integrated gate is green.
- Deleting agent worktrees once merged.

Still pauses for the owner: any LIVE hook-config write (~/.claude,
~/.codex, ~/.gemini, ~/.config/muse), `/hooks` trust, gate 60,
braind-next gate 50, the T5 live flips, and anything not listed above.

## Owner rulings in force (binding; all recorded in plan/braind-hooks)

- **Skip reviews; behavioral tests are the bar** (2026-12-05,
  `01M91YYHAGP9D4VXA9JBQXK2E0`). No agent-review design/code reviews.
  An item is done on its red→green tests + the integrated gate + the
  scratch proofs it already names. Gate 43b (item 68) closed on this.
  Commit-hook Codex reviews still fire from the owner's harness config:
  present them briefly, do not fix unless the owner asks, do not gate.
- "The writes to braind ARE the journal" — hook ops are convergent and
  idempotent, recorded in the `hook-ops` brain; no blob store, no
  journal files; braind never writes codex trust (config.toml).
- 2026-12-05 rulings `01M91Y25T9BMBQKVQ32W58ZNG2`: trust trade-off
  accepted (a revert may need `/hooks` re-trust, printed); codex eval
  children pinned to `TZ=Etc/UTC`; unsettled legacy v2 codex state
  refuses; user-added empty groups / user-replaced hooks.json are KEPT
  (delete only with `installed_sha256` continuity); runner cap 3100.
- Install cap `crates/braind/src/install/*.rs` <= 1050
  (`01M92KZ3BXHQQX77T14WHHTGNE`). Runtime+adapters cap 1300 unchanged.
- Policy N+C (`01M8ZZAW24ZV574KTGGK7Y2SZ8`); parity across all four
  harnesses (`01M90067E9GRS57VWEES8HNEV4`); Option A closure bar
  (single-owner, trusted-local).

## State of main (2026-12-05)

`main` = `699c494` + the handoff commit, ~70 commits ahead of
`origin/main` (NOT pushed; push is pre-approved only at the end, after
the final gate). Last integrated gate on `699c494`: fmt clean, core
797/0, evals 73/0, default-feature build, t5 backup, agy bus pointer 43,
claude session-start 28, codex lifecycle 74, muse lifecycle 777, agy
stop sweep 1297, muse smoke 71, agy smoke 35 — all 0 failed.

CAUTION — the gate script used this session
(`/tmp/claude-1000/s/267192922449/scratchpad/gate.sh`, session scratch)
PRINTS pass/fail counts but ALWAYS EXITS 0, and its core step runs
`-p brain-store -p braind --features grpc`, not the whole workspace. Its
output was read by hand each time. Before the final push, run a gate
that exits nonzero on any failure or skip:
`cargo fmt --all --check && cargo test --workspace --features grpc && cargo test -p brain-evals && cargo build --workspace && scripts/test_t5_backup.sh`
plus the five client hook suites and `clients/{muse,agy}/scripts/smoke.sh`,
each checked for exit status (or make the script `set -euo pipefail`).

Done this session (plan/braind-hooks): 44–51, 68 (gate 43b), 69, 71,
74, 79; plan/braind-next: 69, 71, 72.
- Hook runtime `crates/braind/src/hook/`: compiled N+C policy; shared
  `runtime::parse_object` (object-only typed parse) used by every
  adapter; adapters agy, muse, codex (Stop + session-start), claude
  (Stop + session-start, positive-TTY interactive gate).
- Codex stage-2 installer `crates/braind/src/install/hooks.rs` (item 49
  + item 79: planned-write accessors, unsettled-v2 refusal,
  continuity-gated deletion; unit tests in `install/hooks/tests.rs`).
- `codex-matched` Rust runner `crates/brain-evals/src/bin/codex_matched/`
  (item 51: execute, rollout ownership, frozen probe, hook-stage behind
  an exact allowlist + required `--bypass-hook-trust`, UTC-pinned
  children, results@2, report). 2869 lines.
- `install.sh` (`97b2e24`): the braind unit restarts on ANY exit with
  exponential backoff (2s → 2min, `StartLimitIntervalSec=0`). Live unit
  on onyx updated and reloaded the same day.

## Open findings the owner has NOT yet ruled on (do not fix unasked)

Commit-hook Codex P2s, each a small fix plus a red test:
1. Item 79 `hooks.rs` (~:444): `plan_install` re-stamps
   `installed_sha256` when it rewrites a file that carries a user-added
   empty group (e.g. braind binary path changed), so a later uninstall
   deletes the file AND the user's group. Violates the owner's
   keep-user-groups ruling. Recommended fix: keep the prior stamp when a
   rewrite carries content braind did not write. FIX BEFORE item 64.
2. Item 51 `prepare.rs:388`: an unreadable / dangling `auth.json` is
   silently omitted instead of refused.
3. Item 51 `execute.rs:523`: a bare `--codex-bin` not on PATH spends the
   claim before failing.
4. `install.sh`: `RestartSteps`/`RestartMaxDelaySec` need systemd >= 254;
   older systemd would restart every 2s forever. onyx runs 259 —
   unaffected.

## Next steps (in ledger dependency order)

The ledger `requires` edges are authoritative; `plan list ready:true`
gives the frontier. Order checked against item_deps on 2026-12-05:

1. Ask the owner about the open findings above (recommend fixing #1
   before item 64; offer one builder for #1–#3).
2. Ready now: item 64 (codex ops settle/revert/abandon; requires
   49, 68, 79 — done); item 57 (runner pre-flight, PAID scratch,
   pre-approved); item 70 (observe, scratch). Item 26 is ready but
   its codex dispatch run is NOT pre-approved spend — ask first.
3. Then 75 (requires 64, 74) → 78 (stage-3 pre-flight; requires 75;
   PAID scratch, pre-approved) and 52 DEPLOY to onyx (requires 64 + 75;
   pre-approved; procedure `01M90064DRJX5VPXGTJE3MSXBF` rev 5; bare
   `braind` stays in the Claude plugin, resolved via PATH).
4. After the deploy (52): 53, 54, 72 (Claude scratch rehearsal, PAID,
   pre-approved); 55 (also requires 64, 70); 58 (requires 57, 70).
5. Gate 60 (OWNER; requires 53, 54, 55, 57, 72) → owner-gated live
   61, 62, 63, 73 → 56 (deletes legacy scripts; requires 53–55 AND the
   live dispositions 61–63) → 59, 77.
6. Gate 66 (codex stage-2/3 canary) also requires items 21 and 33, both
   still BLOCKED: 21 closes via item 58; 33 via gate 67 (requires 26 and
   55). Close those before entering 66; item 76 runs within 66 (requires
   60, 63, 75, 78).
7. braind-next: T5 is a strict chain — 54 codex dry-run → 55 codex LIVE
   flip (owner) → 56 agy dry-run → 57 agy LIVE flip (owner) → 58 claude
   dry-run → 59 claude LIVE flip (owner); 60 non-harness caller proof
   (requires 51); soak gate 61 requires 59 AND 60. Gate 50 (owner)
   requires 45–49; item 49 (Muse scratch rerun) is blocked and its paid
   rerun is NOT pre-approved even after the Muse quota returns
   (2026-12-07) — ask first. Item 68 is in_progress and needs a live P6
   re-run.
8. Closeout: final gate (see CAUTION above), refresh this file, push
   main. Clean ONLY what this launch owns, after checking it is idle
   (no process using it): `~/.cache/braind-tgt-main` (`cargo clean`
   with that CARGO_TARGET_DIR) and `~/code/braind-release` (detached at
   4c9e177; ask the owner before removing it).

PAID RUNS: the launch goal pre-approves scratch spend ONLY for hooks
items 57, 72, 76 and 78. Anything else (hooks 26, next 49, …) needs the
owner's go first.

Watch points (designed stops, not defects):
- Item 54: Muse must load a Stop group `{matcher, hooks: []}` (the F2
  fix leaves such groups). If Muse rejects it, stop for an architect
  revision.
- Item 64 test 4 assumes the live hooks.json still has continuity; on
  2026-12-05 the v2 `installed_sha256` equalled the live file
  (661fe819…).
- Owner questions still open from earlier: hooks 15 (recommended:
  wait for the Rust version) and hooks 6 (recommended: no review item).

## Environment and hygiene

- braind: `BRAIND_HOME=~/.braind`, MCP 127.0.0.1:27246, gRPC 27247,
  `systemctl --user {status,restart} braind`. On 2026-12-05 01:36
  earlyoom SIGTERMed it (memory + swap exhausted by parallel builds,
  agy and chrome); the old `Restart=on-failure` left it down. Fixed —
  see `install.sh` above. If the brains MCP tools vanish mid-session,
  check `systemctl --user status braind` first; an agent can still
  reach the daemon through `braind connect` (stdio MCP).
- Memory is tight on onyx: run builds with `CARGO_BUILD_JOBS=4`, one
  cargo build per builder, and keep parallel builders to a few.
- Disk 77% at handoff. All agent worktrees were merged and removed;
  only `~/.cache/braind-tgt-main` remains as a build cache. Builders
  `cargo clean` their own target dir (never `rm -rf`).
- Builder rules pack: `/tmp/claude-1000/s/267192922449/scratchpad/common_pack.txt`
  (session scratch; if gone, the rules are: TDD red→green, own target
  dir, CARGO_BUILD_JOBS=4, `cargo clean` at end, commit with the
  Sonnet trailer, never push/merge, report sha + test output + wc).
- Personas: Junior dev `personas:01KWMH77TZAW6KEAV20TVN65QJ`, Architect
  `personas:01KWMH77TZZ015C7VAH8QPE5JA`, Orchestrator
  `personas:01KWMH77TZFNDVEYXH9BKP6EQJ`.
- Mount brains: `plan/braind-hooks`, `plan/braind-next`, `braind`,
  `personas`, `skills/` (explicit `brains`/`brain` on every call).
