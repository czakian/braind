# Handoff — braind launch orchestration (updated 2026-12-07)

You are picking up a `/dev orchestrator` session for the pure-Rust hooks
port (`plan/braind-hooks`) and the bus / gRPC transport (`plan/braind-next`).
Read this file first, then follow the pointers into the two plan brains.
The ledgers are the source of truth.

## Launch Milestone Status (2026-12-07)

**All executable launch work (Agy, Codex, onyx deploy, Gate #60, Gate #66,
T5e/T5f/T5g, legacy `#56` cleanup, final direct gate, and `main` push) is
COMPLETE and LIVE on onyx.**

Only **Claude-quota-held items** (`plan/braind-hooks #73` live Step 4,
`plan/braind-next #58/#59 → #61` 24h soak) and **deferred / follow-up items**
(Muse `#77` / `next #49–#50`, Codex Stage-3 `#80` managed-daemon fix, and
later epics `#59`/`#11`/`#12`/`#14`/`#16`) remain.

### Live State on onyx (verified 2026-12-07)
- **Daemon & binary**: `~/.local/bin/braind` built at `f35cc345` (`--features
  grpc,candle,cuda`, `CUDA_COMPUTE_CAP=89`, RTX 4080 SUPER), `sha256:
  b1432670cdd625a70cc9212f534cde75b868e9393d647dc19854d0d0c2701ccf`, policy
  `{"interactive":"N","dedup":"C"}`. `braind.service` `active` (`MainPID=3421319`,
  `:27246` HTTP & `:27247` gRPC LISTEN). Backup binary kept in session scratch
  `deploy-52/braind.prev` (`68b005aa…`).
- **Agy (LIVE on Rust Stop + `shim`)**:
  - `~/.gemini/config/hooks.json` (`1259b25e…`) swapped to Rust Stop
    (`/home/czakian/.local/bin/braind hook stop --harness agy`, `#61`,
    `01M9776BQGYM5TFNMQJZW6DF12`, op `01M976WC…`, `cad-mcp` hooks untouched).
  - `~/.gemini/config/mcp_config.json` (`d7ad3834…`) flipped to
    `shim --harness agy` via minimal anchored JSON edit preserving
    `"gdrive": {"args": []}` (`braind-next #57`, `01M97T133XT541MSZJVRJ951NH`).
- **Codex (LIVE on Rust SessionStart + `shim`)**:
  - `~/.codex/config.toml` (`723bc4e0…`) flipped to `shim --harness codex`
    (`braind-next #55`, `01M976MJV2SBB4JPKR0B69QMRJ`) and carries trusted Rust
    SessionStart hash `sha256:58849e0ff4bd632277d2582010d963e79ae09405fc6a462a8cd10513bfd23541`.
  - `~/.codex/hooks.json` (`682500b5…`, v3 state `a736aef3…`) runs Rust
    `SessionStart` (`#63` `installed-passed`, Gate `#66` PASS `01M97WM8DH7HF3TP3BHZ9395RJ`,
    `10/10` pass, `10/10` `rust n=1`, `T_disc=90%`, `think_anywhere=100%`, `Z=0%`).
  - Codex Stage-3 Stop (`#76`) closed `not-entered` per owner Option A after
    Entry 3(d) caught `codex-cli 0.174.0` running interactive TUI hooks under
    `codex app-server --listen unix:// --analytics-default-enabled --managed-daemon`
    (`01M9786JN3XKXT94SZT9RM444H`); `#65` floor stays active and follow-up
    **`plan/braind-hooks #80`** tracks the `#74` redesign.
  - Parked legacy producer (`0555`, `826dd49c…`) stays at
    `~/.local/share/braind-parked/codex-legacy-producer/826dd49c…/braind-session-start.sh`
    until `#77` is terminal.
- **Muse (DEFERRED — legacy retained untouched)**:
  - `#62` closed `deferred-legacy-retained` (`#54` §2–§3 waived per Gate `#60`
    Option 2b `01M9762QE21SZV3H3XDA2A06VD`), `~/.config/muse/settings.json`
    (`0d871dc7…`) untouched, `muse-stop` retained in repo (`#56`
    `retained_seams: ["muse-stop"]`, handed off to `#77`).
- **Claude (READY — live Step 4 held on Claude quota)**:
  - `#73` pre-live scratch rehearsal PASSED 3/3 (zero model calls) and
    `hooks-enabled.json` (`4b588747…`) is durably parked at
    `~/.local/share/braind-parked/item72-claude-20261206/`. Live `~/.claude`
    (`1.0.0`, `f950cfaa…`) stays untouched until Claude quota returns.
- **`hook-ops` brain (`hook_registry`, 6 rows)**:
  - `agy--user--S2--braind-stop-sweep`: `installed_proven`
  - `codex--user--S1--braind-session-start`: `installed_proven`
  - `codex--user--S2--braind-stop-sweep`: `absent_proven`
  - `muse--user--S2--braind-stop-sweep`: `installed_unproven`
  - `claude--user--S6--braind-dispatch-guard`: `installed_unproven`
  - `muse--user--S6--dispatch-guard`: `absent_proven`

## Ledger Summary & Final Direct Gate (2026-12-07)

- **`plan/braind-hooks`**: **63 / 80 done** (`0 in_progress`, `3 blocked`,
  `12 open`, `2 dropped`). Merged `#56` at `49ff3dc` (`c05eb69`, `+95/-15,075`
  legacy lines removed; `agy-stop` + `codex-s1` deleted, `muse-stop` retained).
- **`plan/braind-next`**: **63 / 72 done** (`0 in_progress`, `7 open`,
  `2 blocked`). Completed `#54` (T5d), `#55` (T5e Codex live), `#56` (T5f Agy
  dry-run), `#57` (T5g Agy live), `#60` (T5j), `#68`.
- **Final direct exit-checked gate on `main` (`49ff3dc`, zero `gate.sh`, zero `|| echo`)**:
  - `cargo fmt --all --check`: **PASS** (`rc=0`)
  - `cargo test --workspace --features grpc` (detached from `agy` ancestor): **970 passed, 0 failed** (`rc=0`)
  - `cargo test -p brain-evals`: **95 passed, 0 failed** (`rc=0`)
  - `cargo build --workspace`: **PASS** (`rc=0`)
  - `scripts/test_t5_backup.sh`: **PASS** (`rc=0`)
  - Surviving client hook test suites (**1,269 passed, 0 failed**, `rc=0`):
    `agy/test_bus_pointer.sh` (43/0), `agy/test_install_hooks.sh` (141/0),
    `agy/test_session_start.sh` (58/0), `claude-code/test_lifecycle_hooks.sh`
    (62/0), `claude-code/test_bus_session_start.sh` (28/0),
    `muse/test_lifecycle_hooks.sh` (777/0), `muse/test_install_hooks.sh` (160/0)
  - Updated smoke scripts with `command -v muse` (`/home/czakian/.local/bin/muse`, **159 passed, 0 failed**, `rc=0`):
    `agy` (32/0), `muse` (71/0), `codex` (21/0), `claude-code` (35/0)
  - Frozen `evals/firing-baseline/test_probe.py`: **49 passed, 0 failed**

## Owner Rulings in Force (binding; recorded in `plan/braind-hooks`)

- `01M9762QE21SZV3H3XDA2A06VD` rev 3 (2026-12-07): Gate `#60` full closure
  (Agy SWAP w/ `.braind/brain.toml` Step 3 fallback; Muse DEFER `#62` + `#54`
  waiver; Codex State B `--uninstall --stage 2` + `O_2` go; `N+C` + `b1432670…`
  binding; Claude `#73` ENABLE go; `#76` Entry 3 scratch trust; post-Gate-60
  spend & Gate `#66` comparator; `T5e #55` & `T5g #57` live flips + 24h `#61`
  soak; `#76` Option A `not-entered` + `#80` follow-up).
- `01M959N3WPDB2SZNNQKCMREY4V` (2026-12-06): `install/*.rs` SC5 cap = **3,000**
  (actual `2,985`); `codex_matched/*.rs` cap = **3,100** (actual `3,007`);
  `hook/*.rs` non-test cap = **1,300** (actual `1,206`).
- `01M91YYHAGP9D4VXA9JBQXK2E0`: skip per-item external code reviews; behavioral
  tests are the bar.
- `01M91TZ6XHEYV7JGZRMGJYAZP6`: Stage 1 vs parked BEFORE; Stage 3 arm = headless
  exec; `#76` case (c) exact-reply settled (point 4).

## Next Steps (When Claude / Muse Quota Returns)

1. **When Claude quota returns**:
   - Execute `plan/braind-hooks #73` live enablement (`1.0.0 → 1.1.0` commit
     using durably parked `~/.local/share/braind-parked/item72-claude-20261206/hooks-enabled.json`
     `4b588747…`, recorded `plugin-set` in `hook-ops:hook_ops` using verified
     `OpRow::to_body()` schema, fresh tmux session + `-p` & redirected
     negatives, `hook_registry` updates, delete superseded Claude shell scripts).
   - Execute `plan/braind-next #58` (`T5h` Claude dry-run) → owner go for `#59`
     (`T5i` Claude LIVE flip) → **24h soak** → close Gate `#61` (`T5k`).
2. **Follow-ups**:
   - `plan/braind-hooks #80`: Architect revision of `01M900EEEANZD7NEJG92RK5C30`
     + `#74` (`crates/braind/src/hook/codex.rs`) distinguishing interactive TUI
     `codex app-server --listen unix:// ... --managed-daemon` from plain broker
     `codex app-server`, then redeploy & re-qualify Codex Stage-3 Stop.
   - `plan/braind-hooks #77`: later explicit owner disposition (swap / remove /
     keep) for retained `muse-stop` (and remove parked codex producer
     `826dd49c…` once `#77` closes).
   - `plan/braind-next #49 → #50`: paid Muse P6 rerun (requires explicit owner
     go) + P7 presentation gate.

## Environment and Hygiene

- Disk `/home`: **56% used (311 GiB free)**; zero `~/.cache/braind-tgt-*`
  caches; zero agent worktrees (only user's untouched `~/code/braind-release`
  at `4c9e177` — ask before removing).
- CUDA builds on onyx: pass `CUDA_COMPUTE_CAP=89` (RTX 4080 SUPER) with
  `CARGO_BUILD_JOBS=4 RAYON_NUM_THREADS=4 NVCC_THREADS=2`.
- Mount brains with explicit `brains`/`brain` on every call (AGY pre-tool
  guard blocks `brains.attach`): `plan/braind-hooks`, `plan/braind-next`,
  `braind`, `personas`, `skills/`.
