# Handoff — braind launch orchestration (updated 2026-12-07)

You are picking up a `/dev orchestrator` session for the pure-Rust hooks
port (`plan/braind-hooks`) and the bus / gRPC transport (`plan/braind-next`).
Read this file first, then follow the pointers into the two plan brains.
The ledgers are the source of truth.

## Launch Milestone Status (2026-12-07)

**Agy, Codex (SessionStart + Stage-3 Stop), Muse (Stop + shim), and remote
gRPC bearer-auth + `install.sh --client-only` are ALL COMPLETE, VERIFIED,
and LIVE on onyx.**

Only **Claude Code** (`plan/braind-hooks #73` live Step 4, `plan/braind-next
#58/#59 → #61` 24h soak — blocked on expired Claude OAuth login requiring
`claude auth login`) and **follow-up tracks** (`plan/braind-next #73` Docker +
Tailscale containerization, `#49–#50` Muse P6/P7, and later epics
`#59`/`#11`/`#12`/`#14`/`#16`) remain.

### Live State on onyx (verified 2026-12-07)
- **Daemon & binary**: `~/.local/bin/braind` built at `5fe5fb6e` (`--features
  grpc,candle,cuda`, `CUDA_COMPUTE_CAP=89`, RTX 4080 SUPER), `sha256:
  b1ea80fcf644f0c203e13380cf2b770944a17e3cf03011093a0755f477368c88`, policy
  `{"interactive":"N","dedup":"C"}`, `reason_sha256(codex)` =
  `be059357e4f5908b24583aec51fe8360775c98fe6f5875cb2466b918bb120a94`
  (deploy fact `plan/braind-hooks:01M98W8VY8T71E90BMSDMFRMY6`).
  `braind.service` `active` (`MainPID=941680`, `:27246` HTTP & `:27247` gRPC
  LISTEN). Backup previous binary kept in session scratch
  `deploy-80/braind.prev` (`b1432670…`).
- **Agy (LIVE on Rust Stop + `shim`)**:
  - `~/.gemini/config/hooks.json` (`1259b25e…`) runs Rust Stop
    (`/home/czakian/.local/bin/braind hook stop --harness agy`, `#61`,
    `01M9776BQGYM5TFNMQJZW6DF12`, op `01M976WC…`, `cad-mcp` hooks untouched).
  - `~/.gemini/config/mcp_config.json` (`d7ad3834…`) runs `shim --harness agy`
    preserving `"gdrive": {"args": []}` (`braind-next #57`,
    `01M97T133XT541MSZJVRJ951NH`).
- **Codex (LIVE on Rust SessionStart + Rust Stage-3 Stop + `shim`)**:
  - `~/.codex/config.toml` (`9c83dceb…`) runs `shim --harness codex`
    (`braind-next #55`, `01M976MJV2SBB4JPKR0B69QMRJ`) and carries trusted
    hashes for BOTH `session_start:0:0` (`58849e0f…`) and `stop:0:0`
    (`0bcc86f3…`).
  - `~/.codex/hooks.json` (`67967e14…`) runs Rust `SessionStart` (`#63`
    `installed-passed`, Gate `#66` PASS `01M97WM8DH7HF3TP3BHZ9395RJ`) AND
    Rust `Stop` (`#80` `done`, commit `6389952`, contract
    `01M900EEEANZD7NEJG92RK5C30` rev 6, op `01M98XBTMRF3BV3YS4HQJ1RHD0`,
    proof/live fact `01M98XG364KM3SWPEZ07G89TN2`).
  - Parked legacy codex producer removed cleanly once Gate `#66` and `#77`
    both reached terminal `done`.
- **Muse (LIVE on Rust Stop + `shim`)**:
  - `~/.config/muse/settings.json` (`3af8d006…`) runs `shim --harness muse`
    (`mcpServers` canonical sha256 `96369ffc…` unchanged) AND Rust Stop
    (`/home/czakian/.local/bin/braind hook stop --harness muse`, `#54 §2–§3`
    fired proof `01M98WZWTS9JYNNZTQ972RT04W`, `#77` live SWAP op
    `01M98X0EA2AVGMAZXGAJBJMXQ5`, live check `01M98X583RFKEYWJ68P71YWZNE`).
  - Legacy `clients/muse/hooks/scripts/braind-stop-sweep.sh` deleted in
    commit `0963ee1` (`-8,724` lines); `plan/braind-hooks #77` closed `done`.
- **Claude (READY — blocked on expired OAuth login)**:
  - `#73` pre-live scratch rehearsal PASSED 3/3 (zero model calls) and
    `hooks-enabled.json` (`4b588747…`) is durably parked at
    `~/.local/share/braind-parked/item72-claude-20261206/`. Live `~/.claude`
    (`1.0.0`, `f950cfaa…`) and `~/.claude.json` (HTTP `/mcp`) stay untouched
    until the owner runs `claude auth login` (or `claude setup-token`).
- **Remote gRPC & Client-Only Install (LANDED @ `5fe5fb6`)**:
  - `[grpc] allow_remote = true` permits binding non-loopback / container
    interfaces (`0.0.0.0` or Tailscale IP) and enforces mandatory bearer-token
    auth (`~/.braind/token`) on every gRPC verb RPC and bidirectional
    `Session` stream.
  - Clients (`braind shim`, `braind corpus import`) resolve `--remote <url>` >
    `BRAIND_GRPC_URL` > `[grpc] remote` > local `[grpc] bind:port` (rewriting
    `0.0.0.0`/`::` to loopback locally) and attach `Authorization: Bearer`.
  - `./install.sh --client-only --remote http://<host>:27247` compiles ONLY
    `--features grpc` (no `candle`/`cuda`, no local systemd daemon) for
    laptops/secondary devices.
  - Follow-up `plan/braind-next #73` tracks packaging the central server as a
    self-contained CUDA Docker container with a dedicated Tailscale sidecar
    address.
- **`hook-ops` brain (`hook_registry`, 6 rows)**:
  - `agy--user--S2--braind-stop-sweep`: `installed_proven` (`b1ea80fc…`)
  - `codex--user--S1--braind-session-start`: `installed_proven` (`b1ea80fc…`)
  - `codex--user--S2--braind-stop-sweep`: `installed_proven` (`b1ea80fc…`)
  - `muse--user--S2--braind-stop-sweep`: `installed_proven` (`b1ea80fc…`)
  - `claude--user--S6--braind-dispatch-guard`: `installed_unproven`
  - `muse--user--S6--dispatch-guard`: `absent_proven`

## Owner Rulings in Force (binding; recorded in `plan/braind-hooks`)

- `01M9762QE21SZV3H3XDA2A06VD` rev 3 (2026-12-07): Gate `#60` closure +
  2026-12-07 live switch authorization (`"do all the switches now"`).
- `01M959N3WPDB2SZNNQKCMREY4V` (2026-12-06): `install/*.rs` SC5 cap = **3,000**
  (actual `2,985`); `codex_matched/*.rs` cap = **3,100** (actual `3,007`);
  `hook/*.rs` non-test cap = **1,300** (actual `1,221`).
- `01M91YYHAGP9D4VXA9JBQXK2E0`: skip per-item external code reviews; behavioral
  tests are the bar.
- `01M91TZ6XHEYV7JGZRMGJYAZP6`: Stage 1 vs parked BEFORE; Stage 3 arm = headless
  exec; `#76` case (c) exact-reply settled (point 4).

## Next Steps

1. **Once owner runs `claude auth login`**:
   - Execute `plan/braind-hooks #73` live enablement (`1.0.0 → 1.1.0` commit
     copying `~/.local/share/braind-parked/item72-claude-20261206/hooks-enabled.json`
     `4b588747…`, recorded `plugin-set` in `hook-ops:hook_ops`, fresh tmux
     session + `-p` & redirected negatives, `hook_registry` updates, delete
     superseded Claude shell scripts).
   - Execute `plan/braind-next #58` (`T5h` Claude dry-run) → `#59` (`T5i`
     Claude LIVE flip) → **24h soak** → close Gate `#61` (`T5k`).
2. **Centralized Docker + Tailscale server (`plan/braind-next #73`)**:
   - Build self-contained CUDA `Dockerfile` + `docker-compose.yml` with a
     dedicated Tailscale sidecar (`network_mode: service:tailscale`, e.g.
     hostname `braind`), serving `[grpc] bind = "0.0.0.0"`, `allow_remote =
     true`, and cut over `onyx` + laptop clients to `http://braind:27247`.
3. **Optional follow-ups**:
   - `plan/braind-next #49 → #50`: paid Muse P6 rerun + P7 presentation gate.
   - Ask owner before removing detached `~/code/braind-release` (`4c9e177`).

## Environment and Hygiene

- CUDA builds on onyx: pass `CUDA_COMPUTE_CAP=89` (RTX 4080 SUPER) with
  `CARGO_BUILD_JOBS=4 RAYON_NUM_THREADS=4 NVCC_THREADS=2`.
- Mount brains with explicit `brains`/`brain` on every call (AGY pre-tool
  guard blocks `brains.attach`): `plan/braind-hooks`, `plan/braind-next`,
  `braind`, `personas`, `skills/`.
