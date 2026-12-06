# Handoff — braind launch orchestration (updated 2026-12-06)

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

`main` = `699c494` + the handoff commits, pushed to `origin/main` on
2026-12-05 at the owner's request (fast-forward 7e4f223..04e0db7). Last integrated gate on `699c494`: fmt clean, core
797/0, evals 73/0, default-feature build, t5 backup, agy bus pointer 43,
claude session-start 28, codex lifecycle 74, muse lifecycle 777, agy
stop sweep 1297, muse smoke 71, agy smoke 35 — all 0 failed.

CAUTION — the gate script used in the 2026-12-05 session
(`/tmp/claude-1000/s/267192922449/scratchpad/gate.sh`, session scratch)
PRINTS pass/fail counts but ALWAYS EXITS 0 (`|| echo` masks failures,
and a quiet build can trip `pipefail` with a false failure), and its
core step runs `-p brain-store -p braind --features grpc`, not the
whole workspace. Do NOT rely on patching `gate.sh` with
`set -euo pipefail`. Before the final push, run each gate check
directly and verify its own exit status:
- `cargo fmt --all --check`
- `cargo test --workspace --features grpc`
- `cargo test -p brain-evals`
- `cargo build --workspace`
- `scripts/test_t5_backup.sh`
- The surviving client hook test suites (after item 56 deletes the
  non-retained legacy suites `clients/agy/hooks/tests/test_stop_sweep.sh`,
  `clients/codex/hooks/tests/test_install_hooks.sh`, and
  `clients/codex/hooks/tests/test_lifecycle_hooks.sh`, run only the
  suites that remain — e.g. `clients/agy/hooks/tests/test_bus_pointer.sh`,
  `clients/claude-code/hooks/tests/test_session_start.sh`,
  `clients/muse/hooks/tests/test_lifecycle_hooks.sh`, plus any retained
  seam's suite)
- Updated `clients/{agy,muse,codex}/scripts/smoke.sh`, requiring
  `command -v muse` on `PATH` (because `clients/muse/scripts/smoke.sh`
  otherwise skips `muse skills validate` and exits 0; if a run ever
  intentionally omits Muse, record that skip explicitly as allowed).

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

## Open findings — dispositioned 2026-12-06

Commit-hook Codex P2s (owner approved fixing #1–#3 in one builder; #4 skipped):
1. Item 79 `hooks.rs` (~:444): `plan_install` re-stamps
   `installed_sha256` when it rewrites a file that carries a user-added
   empty group (e.g. braind binary path changed), so a later uninstall
   deletes the file AND the user's group. Violates the owner's
   keep-user-groups ruling. Fix before item 64: keep the prior stamp
   when a rewrite carries content braind did not write.
2. Item 51 `prepare.rs:388`: an unreadable / dangling `auth.json` is
   silently omitted instead of refused.
3. Item 51 `execute.rs:523`: a bare `--codex-bin` not on PATH spends the
   claim before failing.
4. `install.sh`: `RestartSteps`/`RestartMaxDelaySec` need systemd >= 254;
   older systemd would restart every 2s forever. onyx runs 259 —
   unaffected (no fix).

## Next steps (in ledger dependency order)

The ledger `requires` edges are authoritative; `plan list ready:true`
gives the frontier. Order verified against `item_deps` on 2026-12-06:

1. Fix open P2s #1–#3 in one builder (approved 2026-12-06; #1 before
   item 64), in parallel with ready zero-spend item 70 (`codex-matched
   observe`). Item 26 closed `done` on 2026-12-06 (owner waived the
   scratch dispatched run).
2. Ready next: item 64 (codex ops settle/revert/abandon; after P2 #1)
   and item 57 (runner pre-flight, PAID scratch, pre-approved; after P2
   #2–#3).
3. Then 75 (requires 64, 74) → 78 (stage-3 pre-flight; requires 75;
   PAID scratch, pre-approved) and 52 DEPLOY to onyx (requires 64 + 75;
   pre-approved; procedure `01M90064DRJX5VPXGTJE3MSXBF` rev 5; bare
   `braind` stays in the Claude plugin, resolved via PATH).
4. After the deploy (52): 53, 54, 72 (Claude scratch rehearsal, PAID,
   pre-approved); 55 (also requires 64, 70); 58 (requires 57, 70).
   Gate 67 closes blocked item 33 once 55 is done (item 26 is done);
   item 58 closes blocked item 21.
5. Gate 60 (OWNER; requires 53, 54, 55, 57, 72) → owner-gated live
   61 (agy), 62 (muse), 73 (claude) AND Gate 66 (codex live canary;
   requires 21, 33, 60, 65, 68).
6. Inside Gate 66: item 63 (codex stage-2 live disposition) runs first,
   then item 76 (codex stage-3 live enablement; requires 60, 63, 75,
   78; case (c) exact-reply already ruled in
   `plan/braind-hooks:01M91TZ6XHEYV7JGZRMGJYAZP6` point 4 — exact
   `last_agent_message`, `learn`/`relearn` allowed, no second owner
   pause on case (c)).
7. Item 56 (deletes legacy scripts for non-retained seams) runs ONLY
   after 53–55 AND all three live dispositions 61, 62, and 63 have
   recorded their outcomes → then 59, 77.
8. braind-next: T5 is a strict chain — 54 codex dry-run (paid scratch;
   needs explicit owner go) → 55 codex LIVE flip (owner) → 56 agy
   dry-run → 57 agy LIVE flip (owner) → 58 claude dry-run → 59 claude
   LIVE flip (owner); 60 non-harness caller proof (ready now, zero
   spend; requires 51); soak gate 61 requires 59 AND 60. Gate 50
   (owner) requires 45–49; item 49 (Muse scratch rerun) is blocked and
   its paid rerun is NOT pre-approved even after the Muse quota returns
   (2026-12-07) — ask first. Item 68 is in_progress and awaits the P6
   re-run.
9. Closeout: final gate (run each check directly per CAUTION above,
   using only the post-56 surviving suites + updated smoke scripts with
   `muse` on PATH), refresh this file, push main. Clean ONLY what this
   launch owns, after checking it is idle (no process using it):
   `~/.cache/braind-tgt-main` (`cargo clean` with that CARGO_TARGET_DIR)
   and `~/code/braind-release` (detached at 4c9e177; ask the owner
   before removing it).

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
- Owner rulings recorded 2026-12-06: hooks 15 waits for the Rust port
  in epic 59; hooks 6 needs no review item; hooks 26 scratch dispatch
  run waived (item 26 marked `done`).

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
