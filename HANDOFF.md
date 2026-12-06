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
- Deploy to onyx via hooks item 52 (DONE at `f35cc345`, `b1432670…`).
- Paid model runs in SCRATCH homes only, for hooks items 57, 72, 76, 78,
  plus 2026-12-06 additions (`01M959N3WPDB2SZNNQKCMREY4V`): hooks 53
  §2–§3, hooks 55 (incl. tmux scratch `/hooks` trust), and `braind-next`
  54 — all completed.
- Push `main` once the final integrated gate is green.
- Deleting agent worktrees once merged.

Still pauses for the owner (HARD WALL — currently paused here):
- Any LIVE hook-config write (`~/.claude`, `~/.codex`, `~/.gemini`,
  `~/.config/muse`), live `/hooks` trust, Gate 60 (or Partial Gate 60),
  live dispositions 61 / 62 / 63 / 73 / 76, `braind-next` Gate 50, the
  T5 live flips (55 / 57 / 59), `#76` Entry 3 scratch `/hooks` trust,
  `braind-next` item 49 paid Muse rerun (after quota resets 2026-12-07),
  and removing `~/code/braind-release`.

## Owner rulings in force (binding; all recorded in plan/braind-hooks)

- **Skip per-item external reviews; behavioral tests are the bar**
  (2026-12-05, `01M91YYHAGP9D4VXA9JBQXK2E0`). No agent-review design/code
  reviews per item. Exception (2026-12-06): hourly `/gemini-review`
  trajectory audit (`gemini-4-carbon`, `effort=high`) while driving the
  launch goal. Commit-hook Codex reviews still fire from the owner's
  harness config: present them briefly, do not fix unless asked, do not
  gate.
- "The writes to braind ARE the journal" — hook ops are convergent and
  idempotent, recorded in the `hook-ops` brain; no blob store, no
  journal files; braind never writes codex trust (`config.toml`).
- 2026-12-05 rulings `01M91Y25T9BMBQKVQ32W58ZNG2`: trust trade-off
  accepted (a revert may need `/hooks` re-trust, printed); codex eval
  children pinned to `TZ=Etc/UTC`; unsettled legacy v2 codex state
  refuses; user-added empty groups / user-replaced `hooks.json` are KEPT
  (delete only with `installed_sha256` continuity); runner cap 3,100.
- 2026-12-06 rulings `01M958JFYWQFP5E92SS85CZZZX`: commit-hook P2s
  #1–#3 fixed (`d81ab2e`), #4 skipped (onyx runs systemd 259); hooks 26
  scratch dispatch waived (`done`); hooks 15 waits for Rust port in epic
  59; hooks 6 needs no review item.
- 2026-12-06 Part 2 rulings `01M959N3WPDB2SZNNQKCMREY4V` (supersedes
  `01M92KZ3BXHQQX77T14WHHTGNE`): `crates/braind/src/install/*.rs` SC5
  cap raised to **3,000** (actual: `2,985`); scratch spend approved for
  hooks 53, 55 (incl. tmux scratch `/hooks` trust), and `braind-next`
  54; **skip Muse model runs for this session** (hooks 54 §2–§3 and
  `braind-next` 49 deferred until Muse quota resets `2026-12-07`).
- Runtime+adapters cap (`crates/braind/src/hook/*.rs`) 1,300 unchanged
  (actual non-test: `1,206`). Runner cap (`codex_matched/*.rs`) 3,100
  (actual: `3,007`).
- Policy N+C (`01M8ZZAW24ZV574KTGGK7Y2SZ8`); parity across all four
  harnesses (`01M90067E9GRS57VWEES8HNEV4`); Option A closure bar
  (single-owner, trusted-local).
- Item 76 case (c) exact-reply already ruled
  (`01M91TZ6XHEYV7JGZRMGJYAZP6` point 4): PASS iff `last_agent_message`
  is exact; `learn`/`relearn` allowed — do not pause again on case (c).

## State of main & onyx (2026-12-06)

- `main` = `02c383f5` (last code commit) + handoff refresh commits (ahead
  of `origin/main` `a893158`; not pushed until final integrated gate
  passes or owner asks). Working tree clean; zero agent worktrees; only
  the user's untouched `~/code/braind-release` (`4c9e177`) remains.
- **Live onyx service (`#52` DONE, `plan/braind-hooks:01M95DR5Q74PN2B932CWJRVEYQ`)**:
  - Deployed `~/.local/bin/braind` built from `f35cc345` (`--features
    grpc,candle,cuda`, `CUDA_COMPUTE_CAP=89`, RTX 4080 SUPER) —
    `sha256: b1432670cdd625a70cc9212f534cde75b868e9393d647dc19854d0d0c2701ccf`.
  - `braind.service` `active` (PID `514881`), `:27246` & `:27247` LISTEN.
  - `hook-ops` brain initialized (`hook_ops`: 0 rows; `hook_registry`: 2
    migrated rows); deploy procedure relearned to
    `01M90064DRJX5VPXGTJE3MSXBF` rev 6.
  - Previous binary backed up at session scratch `deploy-52/braind.prev`
    (`68b005aa…`).
- **Live harness configs — 100% UNTOUCHED**:
  - `~/.codex/config.toml` (`df308ab1…`) — **IMPORTANT**: since
    `2026-12-06T06:36:08Z`, `[hooks.state."/home/czakian/.codex/hooks.json:session_start:0:0"]`
    is trusted (`sha256:c4802058…`, `legacy n = 1`). This must be
    resolved in Gate 60 Decision 3 before Item 63 Phase 0 runs.
  - `~/.codex/hooks.json` (`661fe819…`)
  - `~/.gemini/config/hooks.json` (`d59659cb…`) — carries `cad-mcp`
    `eng-guard-pre-tool` (`ask` on `brains.attach`) and
    `eng-guard-session-hint`.
  - `~/.config/muse/settings.json` (`0d871dc7…`)
  - `~/.claude/plugins/installed_plugins.json` (`f950cfaa…`)

### Completed on 2026-12-06 (100% of autonomous, pre-approved work)

- `plan/braind-hooks` (**53/79 done**):
  - P2 fixes #1–#3 (`d81ab2e`), `#26` (waived), `#70` (`ce736cb`),
    `codex_matched` SC5 trim (`2ae04b9`), `#64` (`c3bc5d2`), `#53` §1 &
    `#54` §1 (`20558d9`), `#78` code (`4eaef96`), `#75` (`f35cc345`),
    `#52` onyx deploy (`01M95DR5…`), `#53` Agy scratch fired proofs
    (`01M95ENE…`), `#72` Claude scratch rehearsal (`01M95F12…`), `#55`
    Codex scratch switchover + rehearsals 5A–5E (`01M95FVN…`, parked
    legacy producer at
    `~/.local/share/braind-parked/codex-legacy-producer/826dd49c…/braind-session-start.sh`)
    → Gate `#67` closing blocked `#33`, `skills/.system/` freeze
    (`6cfa24db`), `#57` BEFORE arm (`01M95HTJ…`, 10/10, `T=0 L=0 Z=10`),
    `#78` / `#76` Entry 4 stage-3 pre-flight arm (`01M95HTK…`, 10/10,
    `0` Stop blocks, `0` StopSweep lines), `#58` Python runner deletion
    + PROTOCOL Amendment 10 (`02c383f5`, protocol `01M8E3E8…` rev 4)
    closing blocked `#21`.
  - Blocked for Muse quota (`2026-12-07`): `#54` §2–§3.
- `plan/braind-next` (**60/72 done, 0 `in_progress`**):
  - `#60` T5j non-harness caller proof (`046a952`, holdouts wired to
    `#14` via `01M9583T…`), `#31` closed, epics `#7`–`#10` & `#13`
    closed, `#54` T5d Codex dry-run (`01M95EV0…`, PASS, live `~/.codex`
    untouched), `#68` closed (`done`; all 5 Analyst deliverables
    `F15`/`F4`/`F5`/`F6`/`F7` merged and verified).
  - Blocked for Muse quota (`2026-12-07`) + explicit owner go: `#49`,
    `#50`.

## Next steps (in exact live execution order after Owner Go)

1. **OWNER PAUSE — Partial Gate #60 + `braind-next #55` (T5e)**:
   Collect and record a Partial Gate `#60` + Gate `#66` decision record
   covering: Agy (`#61`), Claude (`#73`, `hooks-enabled.json` `4b588747…`
   parked at `~/.local/share/braind-parked/item72-claude-20261206/`),
   Codex Starting State (`legacy n = 1` must be cleared to `0` via
   Starting State B `--uninstall --stage 2` or owner `/hooks` untrust
   before `T5e`/`L`), `N+C` + `b1432670…` digest binding, `#76` Entry 3
   scratch `/hooks` trust, post-Gate-60 paid model-spend (`#63` `2d`,
   Gate `#66` live `codex exec` control/canary arms, `#61/#73/#76` +
   `next #55–#59` smokes), Gate `#66` live-revert comparator ratification
   (Stage 1 vs parked `BEFORE`; Stages 2 & 3 vs their `L`-bound live
   matched controls), and Muse either kept blocked until `2026-12-07` or
   explicitly `DEFER`; plus explicit `go` for `braind-next #55` (`T5e`
   live Codex shim flip + post-rollback re-flip + `#61` soak window).
2. **`braind-next #55` (`T5e` Codex live shim flip) FIRST** — MUST
   finish completely **before** Gate `#66` computes effective-layer
   fingerprint `L` so `~/.codex/config.toml` never mutates mid-control.
3. **Owner-gated live dispositions**:
   - `#61` (Agy live `~/.gemini/config/hooks.json`) and `#73` (Claude
     live `1.0.0 → 1.1.0` commit + `claude plugin update`).
   - **Schema guardrail for manual `hook-ops:hook_ops` `state put`
     (`#61`, `#62`, `#73`)**: `CollectionSchema::validate` requires
     exact `OpRow::to_body()` shape — `"abandoned": false`, JSON-encoded
     strings for `"argv"`, `"parts"`, `"inverse"`, `"forward"`,
     `"trust_seen"`, and `post` nested inside `"parts"` (no top-level
     `"post"`). Verify in scratch first for `#73`.
   - **Coexistence note for `#61` Step 3**: live
     `~/.gemini/config/hooks.json` keeps `cad-mcp` `eng-guard-pre-tool`
     (`ask` on `brains.attach`); follow the owner's Gate `#60` ruling on
     whether `.braind/brain.toml` fallback (`#53` §2b) suffices or
     approve `ask` interactively in tmux.
4. **Gate `#66` (Codex live exposure canary)**:
   - `#63` Phase 0 (per Gate `#60` Decision 3) → Stage 1 vs parked
     BEFORE → `#63` Branch `2a–2d` Stage-2-only scratch arm → Stage 2
     control with `L` + `L` self-check → `#63` `O_2` live `--hooks`
     install + owner `/hooks` trust + Stage 2 canary arm.
   - On Stage-2 PASS: `#76` Stage 3 (Entry 3 scratch product run; Entry
     4 already PASS `01M95HTK…`; Entry 5 Stage-3 control with `L`; Entry
     6 owner go → `O_3` live install + owner `/hooks` trust + live
     product check + headless exec Stage-3 canary; case (c) settled by
     `01M91TZ6…` point 4).
5. **`braind-next` T5 serial continuation**:
   `#56` (Agy dry-run) → `#57` (Agy LIVE flip, owner go) → `#58` (Claude
   dry-run) → `#59` (Claude LIVE flip, owner go) → Gate `#61` (soak
   closeout). When Muse quota resets `2026-12-07`: `#54` §2–§3 → `#62`
   (if kept open) and (with explicit owner go) `braind-next #49` → `#50`.
6. **Item `#56` cleanup** (deletes non-retained legacy scripts & updates
   smoke scripts) runs ONLY after `#53`–`#55` AND all three live
   dispositions `#61`, `#62`, `#63` have recorded their outcomes → then
   `#59`, `#77`.
7. **Final Closeout & Integrated Gate**:
   Do NOT rely on any `gate.sh` wrapper that masks failures (`|| echo`)
   or trips `pipefail` on quiet builds. Run every check directly and
   verify its exit status:
   - `cargo fmt --all --check`
   - `cargo test --workspace --features grpc`
   - `cargo test -p brain-evals`
   - `cargo build --workspace`
   - `scripts/test_t5_backup.sh`
   - Surviving client hook test suites (after `#56` deletes non-retained
     legacy suites `clients/agy/hooks/tests/test_stop_sweep.sh`,
     `clients/codex/hooks/tests/test_install_hooks.sh`, and
     `clients/codex/hooks/tests/test_lifecycle_hooks.sh`, run only the
     suites that remain — e.g. `clients/agy/hooks/tests/test_bus_pointer.sh`,
     `clients/agy/hooks/tests/test_install_hooks.sh`,
     `clients/claude-code/hooks/tests/test_session_start.sh`,
     `clients/muse/hooks/tests/test_lifecycle_hooks.sh`,
     `clients/muse/hooks/tests/test_install_hooks.sh`, plus any retained
     seam's suite)
   - Updated `clients/{agy,muse,codex}/scripts/smoke.sh`, requiring
     `command -v muse` on `PATH` (otherwise `clients/muse/scripts/smoke.sh`
     skips `muse skills validate` and exits 0; if a run ever
     intentionally omits Muse, record that skip explicitly as allowed).
   - Refresh this file, push `main`, and ask the owner before removing
     `~/code/braind-release`.

## Environment and hygiene

- braind: `BRAIND_HOME=~/.braind`, MCP `127.0.0.1:27246`, gRPC `27247`,
  `systemctl --user {status,restart} braind`. Unit uses `Restart=always`
  with exponential backoff (`install.sh` `97b2e24`).
- CUDA builds on onyx: NVML mismatch breaks `nvidia-smi`; pass
  `CUDA_COMPUTE_CAP=89` (RTX 4080 SUPER) with `CARGO_BUILD_JOBS=4
  RAYON_NUM_THREADS=4 NVCC_THREADS=2`.
- Memory & disk hygiene: `/tmp` is tmpfs (RAM) — always put
  `CARGO_TARGET_DIR` under `~/.cache/braind-tgt-<name>` and `cargo clean`
  on exit. Never exceed 90% disk usage (`/home` at 85%, 108 GiB free;
  zero `braind-tgt-*` caches; zero leaked `auth.json`).
- Personas: Junior dev `personas:01KWMH77TZAW6KEAV20TVN65QJ`, Architect
  `personas:01KWMH77TZZ015C7VAH8QPE5JA`, Orchestrator
  `personas:01KWMH77TZFNDVEYXH9BKP6EQJ`.
- Mount brains: `plan/braind-hooks`, `plan/braind-next`, `braind`,
  `personas`, `skills/` (always pass explicit `brains`/`brain`; AGY
  pre-tool guard blocks `brains.attach`).
