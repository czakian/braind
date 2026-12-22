#!/usr/bin/env bash
# braind v1 installer — build, install, and (optionally) start the daemon
# as a systemd user unit, then seed the skills/braind procedures.
#
#   ./install.sh [options]
#   ./install.sh --lean4 [--dry-run|--check]   standalone local proving tools
#     --name <n>      binary + unit name            (default braind)
#     --home <dir>    BRAIND_HOME                   (default ~/.braind)
#     --port <p>      loopback port                 (default 27246)
#     --prefix <dir>  binaries land in <dir>/bin    (default ~/.local): the
#                     daemon <name> and its auth helper <name>-auth-headers
#     --cpu           skip GPU auto-detect: candle on CPU (same geometry, slower)
#     --client-only   install ONLY the lightweight gRPC client binary (no candle/cuda,
#                     no local daemon or systemd unit) pointing at a remote server
#     --remote <url>  remote gRPC endpoint for --client-only (e.g. http://100.x.y.z:27247)
#     --start         enable + start the unit and wait for health
#     --seed          import seeds/braind into skills/braind, seeds/review into
#                     skills/review and personas/ into personas
#                     (needs --start or a running daemon)
#     --agents        link the reviewer skills (codex-review, claude-review,
#                     gemini-review, muse-review) into ~/.agents and each
#                     harness: clients/review/install.sh, run inside the
#                     same serialized section as the AGENTS.md publication
#
# Muse, when the `muse` CLI is on PATH, is always registered (no flag):
# the `brains` stdio bridge and the `serena` MCP server are added to its
# user settings (idempotent; a conflicting entry is refused unless
# --replace). The Muse skills themselves install via clients/muse/install.sh.
# The repo-root AGENTS.md is installed on EVERY run (not behind --agents):
# ~/.agents/AGENTS.md plus symlinks for Muse/Claude, Codex and agy —
# clients/agents/install.sh (digest-safe; honours --dry-run/--replace).
# So is docs/BRAIND.md, into the selected --home, with the home-pointer
# hint printed (never written for you): clients/braind-md/install.sh.
#     --replace       allow replacing a binary / unit / port this script did not install
#     --dry-run       print the plan; change nothing
#
# Side by side with another daemon:
#   ./install.sh --name braind-v1 --home ~/.braind-v1 --port 27247 --start --seed
#
# Safety: an existing binary or unit WITHOUT this installer's marker, a home
# that holds v0 brains, or a port another process listens on is refused
# unless --replace — this script never executes an unknown binary to find
# out what it is. v0 brains move into a v1 home with `braind migrate`.
# The bearer token is never printed or stored in Claude Code's config: the
# registration hint uses a headersHelper that reads it from the home each
# time Claude Code connects.
set -euo pipefail

# HOME is validated before it seeds any default or derived path (and
# long before the layout lock or a child installer can act on it): an
# empty HOME would otherwise turn $HOME/.agents into /.agents.
[ -n "${HOME:-}" ] || { echo "install: HOME is empty or unset" >&2; exit 2; }

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
if [ "${1:-}" = --lean4 ]; then
  shift
  # Keep the opt-in tools independent of daemon publication and its build.
  lean_build="$(mktemp -d "${TMPDIR:-/var/tmp}/braind-lean4.XXXXXXXX")"
  trap 'rm -rf -- "$lean_build"' EXIT
  # Keep Rust, Lake and Charon on the chosen filesystem too. A separate
  # /tmp quota can truncate Charon's output even when it exits successfully.
  export PATH="$HOME/.local/bin:$PATH" TMPDIR="$lean_build"
  CARGO_PROFILE_DEV_DEBUG=0 CARGO_TARGET_DIR="$lean_build" \
    cargo run --quiet --locked --manifest-path "$REPO_ROOT/clients/lean4/Cargo.toml" -- "$@"
  # Reuse the same digest-checked global instructions as a normal install.
  case "${1:---install}" in
    --install) "$REPO_ROOT/clients/agents/install.sh" ;;
    --dry-run) "$REPO_ROOT/clients/agents/install.sh" --dry-run ;;
  esac
  exit
fi
NAME=braind
HOME_DIR="$HOME/.braind"
PORT=27246
PREFIX="$HOME/.local"
GPU=auto START=0 SEED=0 AGENTS=0 REPLACE=0 DRY=0 PORT_SET=0 CLIENT_ONLY=0 REMOTE_URL=""
while [ $# -gt 0 ]; do
  case "$1" in
    --name) NAME="$2"; shift 2 ;;
    --home) HOME_DIR="$2"; shift 2 ;;
    --port) PORT="$2"; PORT_SET=1; shift 2 ;;
    --prefix) PREFIX="$2"; shift 2 ;;
    --cpu) GPU=0; shift ;;
    --client-only) CLIENT_ONLY=1; shift ;;
    --remote) REMOTE_URL="$2"; shift 2 ;;
    --start) START=1; shift ;;
    --seed) SEED=1; shift ;;
    --agents) AGENTS=1; shift ;;
    --replace) REPLACE=1; shift ;;
    --dry-run) DRY=1; shift ;;
    -h|--help) sed -n '2,38p' "$0"; exit 0 ;;
    *) echo "install: unknown option $1" >&2; exit 2 ;;
  esac
done
if [ "$CLIENT_ONLY" = 1 ]; then
  [ "$START" = 0 ] || { echo "install: --client-only cannot be combined with --start (no local daemon)" >&2; exit 2; }
  [ "$PORT_SET" = 0 ] || { echo "install: --client-only does not use --port; pass --remote http://<host>:<port>" >&2; exit 2; }
fi
if [ -n "$REMOTE_URL" ]; then
  case "$REMOTE_URL" in
    http://*|https://*) ;;
    *) echo "install: --remote must start with http:// or https:// (got: $REMOTE_URL)" >&2; exit 2 ;;
  esac
fi
case "$NAME" in (*[!a-z0-9_-]*|'') echo "install: --name must be [a-z0-9_-]+" >&2; exit 2 ;; esac
# <name>-auth-headers is the helper path of the daemon <name>.
case "$NAME" in (*-auth-headers) echo "install: --name must not end in -auth-headers (another daemon's helper path)" >&2; exit 2 ;; esac
# With --agents, the reviewer child owns <prefix>/bin/agent-review:
# a daemon (or helper) of that name would be installed over it later
# in this same run. Refuse before any child publishes anything.
if [ "$AGENTS" = 1 ] && { [ "$NAME" = agent-review ] || [ "$NAME-auth-headers" = agent-review ]; }; then
  echo "install: --name $NAME with --agents would install over the reviewer launcher at <prefix>/bin/agent-review; pick another --name or drop --agents" >&2; exit 2
fi
case "$PORT" in (*[!0-9]*|'') echo "install: --port must be a number" >&2; exit 2 ;; esac
# The unit runs from no particular directory: every path must be absolute.
# Characters systemd would reinterpret in Environment=/ExecStart= are
# refused rather than escaped.
HOME_DIR="$(realpath -m -- "$HOME_DIR")"
PREFIX="$(realpath -m -- "$PREFIX")"
for p in "$HOME_DIR" "$PREFIX"; do
  case "$p" in
    (*[\"%\$\\]*|*$'\n'*) echo "install: unsupported character in path $p (one of \" % \$ \\ or a newline)" >&2; exit 2 ;;
  esac
done
# An existing config.toml is kept, so ITS port is the daemon's: adopt it,
# and refuse a --port that contradicts it.
if [ "$CLIENT_ONLY" = 1 ]; then
  if [ -z "$REMOTE_URL" ]; then
    if [ -f "$HOME_DIR/config.toml" ]; then
      CFG_REMOTE="$(python3 - "$HOME_DIR/config.toml" 2>&1 <<'PY'
import sys, tomllib
try:
    with open(sys.argv[1], "rb") as f:
        r = tomllib.load(f).get("grpc", {}).get("remote", "")
except Exception as e:
    sys.exit(f"not readable as TOML ({e})")
print(r or "")
PY
)" || { echo "install: cannot read [grpc] remote from $HOME_DIR/config.toml: $CFG_REMOTE" >&2; exit 2; }
      REMOTE_URL="$CFG_REMOTE"
    fi
    [ -n "$REMOTE_URL" ] || { echo "install: --client-only requires --remote http://<host>:27247 (or [grpc] remote in $HOME_DIR/config.toml)" >&2; exit 2; }
  fi
elif [ -f "$HOME_DIR/config.toml" ]; then
  # Read it as the daemon does (TOML, `[daemon] port`); a config that
  # cannot be read that way is refused rather than guessed at.
  CFG_PORT="$(python3 - "$HOME_DIR/config.toml" 2>&1 <<'PY'
import sys
try:
    import tomllib
except ImportError:
    sys.exit("reading it needs python3 >= 3.11")
try:
    with open(sys.argv[1], "rb") as f:
        port = tomllib.load(f).get("daemon", {}).get("port", 27246)
except (OSError, tomllib.TOMLDecodeError, AttributeError) as e:
    sys.exit(f"not readable as TOML ({e})")
if type(port) is not int or not 0 < port < 65536:
    sys.exit(f"[daemon] port = {port!r} is not a TCP port")
print(port)
PY
)" || { echo "install: cannot take the port from $HOME_DIR/config.toml: $CFG_PORT" >&2; exit 2; }
  if [ "$PORT_SET" = 1 ] && [ "$CFG_PORT" != "$PORT" ]; then
    echo "install: $HOME_DIR/config.toml sets port $CFG_PORT, not $PORT — edit the config or drop --port" >&2
    exit 2
  fi
  PORT="$CFG_PORT"
fi

BIN="$PREFIX/bin"
UNIT_DIR="$HOME/.config/systemd/user"
UNIT="$UNIT_DIR/$NAME.service"
MARKER="# installed by braind v1 install.sh"
BIN_MARKER="$BIN/.$NAME.braind-v1"
# The headersHelper a user-scope registration runs: installed beside the
# binary so the registration outlives the source checkout.
HELPER="$BIN/$NAME-auth-headers"
HELPER_SRC="$REPO_ROOT/clients/claude-code/bin/braind-auth-headers.sh"
# Its own suffix: a name has no dots, so no daemon's `.<name>.braind-v1`
# can ever equal a helper's marker and vouch for replacing it.
HELPER_MARKER="$BIN/.$NAME-auth-headers.braind-v1-helper"

say() { printf '\033[1m[braind install]\033[0m %s\n' "$*"; }
die() { echo "install: $*" >&2; exit 1; }
run() { if [ "$DRY" = 1 ]; then echo "  would run: $*"; else "$@"; fi; }

# The AGENTS/reviewer serialized section: flock the ~/.agents directory
# descriptor itself (read-only, so acquiring it never truncates a file
# or follows a lock-path alias), hold it across BOTH the AGENTS child
# and the reviewer child, and tell those children via
# BRAIND_AGENTS_LOCK_HELD not to lock again. Overlapping root --agents
# runs from different checkouts then each publish instructions and
# reviewer links as one unit, never mixed. Only this script may set
# the claim, and only after actually taking the lock.
unset BRAIND_AGENTS_LOCK_HELD
acquire_agents_lock() {
  [ "$DRY" = 1 ] && return 0
  mkdir -p "$HOME/.agents" || die "cannot create $HOME/.agents for the install lock"
  exec 9<"$HOME/.agents" || die "cannot open $HOME/.agents for the install lock"
  if command -v flock >/dev/null 2>&1 && flock 9; then
    export BRAIND_AGENTS_LOCK_HELD=1; return 0
  fi
  python3 -c 'import fcntl; fcntl.flock(9, fcntl.LOCK_EX)' 9>&9 2>/dev/null \
    || die "cannot take the install lock on $HOME/.agents (need flock or python3 fcntl)"
  export BRAIND_AGENTS_LOCK_HELD=1
}
release_agents_lock() {
  [ "$DRY" = 1 ] && return 0
  exec 9>&-
  unset BRAIND_AGENTS_LOCK_HELD
}

# Muse registration helpers, defined early so a conflicting registration
# can be preflighted before any instruction file changes (see below).
# The default daemon registers as `brains`; a side-by-side daemon
# (--name braind-v1) registers under its own name.
MUSE_BRAINS_NAME=brains
[ "$NAME" = braind ] || MUSE_BRAINS_NAME="$NAME"
muse_state() {  # muse_state <name> <envkey-or-empty> <command> [args...] -> absent|same|different|unknown
  # `absent` is returned ONLY for a recognized successful list
  # response: a JSON object with no `error`, a `servers` list, and
  # every entry an object with a string `name`. A failed query, an
  # error object ({"error": ...} has no `servers` at all), an
  # unparseable body, or a malformed entry ({"servers": [null]}) is
  # `unknown`, never `absent`: callers deciding whether a conflict
  # exists must not guess.
  local out
  out="$(muse mcp list --user --json 2>/dev/null)" || { printf 'unknown\n'; return 0; }
  printf '%s' "$out" | python3 -c '
import json, sys
name, envkey, command, args = sys.argv[1], sys.argv[2], sys.argv[3], sys.argv[4:]
allow_alt_shim = args == ["connect"]
try:
    doc = json.load(sys.stdin)
except Exception:
    print("unknown"); raise SystemExit
if not isinstance(doc, dict) or "error" in doc or not isinstance(doc.get("servers"), list):
    print("unknown"); raise SystemExit
servers = doc["servers"]
for s in servers:
    if not isinstance(s, dict) or not isinstance(s.get("name"), str):
        print("unknown"); raise SystemExit
for s in servers:
    if s.get("name") == name:
        got_args = s.get("args") or []
        args_ok = got_args == args or (allow_alt_shim and got_args == ["shim", "--harness", "muse"])
        same = s.get("command") == command and args_ok
        if envkey:
            same = same and envkey in (s.get("env") or {})
        print("same" if same else "different")
        raise SystemExit
print("absent")
' "$@"
}
register_muse() {  # register_muse <name> <env-or-empty> <command> [args...]
  local name="$1" envkv="$2"; shift 2
  local add=(muse mcp add "$name" --user)
  [ -n "$envkv" ] && add+=(-e "$envkv")
  add+=(-- "$@")
  if [ "$DRY" = 1 ]; then echo "  would run: ${add[*]}"; return; fi
  case "$(muse_state "$name" "${envkv%%=*}" "$@")" in
    same) say "muse: $name already registered" ;;
    absent) run "${add[@]}" ;;
    different)
      if [ "$REPLACE" = 1 ]; then
        run muse mcp remove "$name" --user
        run "${add[@]}"
      else
        die "muse: an MCP server named $name already exists with a different command. Rerun with --replace to replace it."
      fi ;;
    *)  # unknown: the query or its parse failed — never guess absent
      if [ "$REPLACE" = 1 ]; then
        run muse mcp remove "$name" --user
        run "${add[@]}"
      else
        die "muse: cannot determine whether an MCP server named $name is already registered (the muse query failed or its output did not parse). Fix the muse CLI, or rerun with --replace to replace any such entry."
      fi ;;
  esac
}

# --- refuse to clobber what this installer did not create ---------------
if [ -e "$BIN/$NAME" ] && [ ! -e "$BIN_MARKER" ] && [ "$REPLACE" = 0 ]; then
  die "$BIN/$NAME exists and was not installed by this script (another braind?). Pick another --name, or pass --replace."
fi
# The helper has its own marker: an install from before the helper existed
# left the binary's marker, which cannot vouch for a file at the helper's
# path. A byte-identical copy of ours is adopted.
if [ "$CLIENT_ONLY" = 0 ]; then
  if [ -e "$HELPER" ] && [ ! -e "$HELPER_MARKER" ] && [ "$REPLACE" = 0 ] \
     && ! cmp -s "$HELPER" "$HELPER_SRC"; then
    die "$HELPER exists and was not installed by this script. Pick another --name, or pass --replace."
  fi
  if [ -e "$UNIT" ] && ! grep -qF "$MARKER" "$UNIT" && [ "$REPLACE" = 0 ]; then
    die "$UNIT exists and was not written by this script. Pick another --name, or pass --replace."
  fi
  if [ -d "$HOME_DIR/brains" ]; then
    for d in "$HOME_DIR"/brains/*/; do
      if [ -f "${d}store/records.jsonl" ]; then
        die "$HOME_DIR holds v0 brains (${d}). Install into a new --home and import them with: $NAME migrate --from $HOME_DIR"
      fi
    done
  fi
  OURS_ACTIVE=0
  if command -v systemctl >/dev/null && systemctl --user is-active --quiet "$NAME.service" 2>/dev/null \
     && [ -e "$UNIT" ] && grep -qF "$MARKER" "$UNIT"; then
    OURS_ACTIVE=1
  fi
  if command -v ss >/dev/null && ss -ltn "sport = :$PORT" 2>/dev/null | grep -q LISTEN \
     && [ "$OURS_ACTIVE" = 0 ] && [ "$REPLACE" = 0 ]; then
    die "port $PORT is in use by another process. Pick another --port, or pass --replace."
  fi
fi

command -v cargo >/dev/null || die "cargo not found — install Rust first: https://rustup.rs"

if [ "$CLIENT_ONLY" = 1 ]; then
  FEATURES=grpc
  say "plan (client-only): $NAME → $BIN/$NAME, home $HOME_DIR, remote $REMOTE_URL, features $FEATURES"
else
  FEATURES=grpc,candle
  if [ "$GPU" = auto ] && command -v nvcc >/dev/null && command -v nvidia-smi >/dev/null; then
    FEATURES=grpc,candle,cuda
  fi
  say "plan: $NAME → $BIN/$NAME, home $HOME_DIR, port $PORT, features $FEATURES"
fi
[ "$DRY" = 1 ] && say "dry run — nothing will change"

# --- downstream preflight, BEFORE the AGENTS step writes anything --------
# Predictable downstream refusals fail before global instructions
# change or Cargo runs: a differing Muse MCP registration is probed
# here (the reviewer harness snapshot and its destination preflight
# run below, under the layout lock — harness discovery must never be
# able to observe another publisher's transient entries). (The Muse
# probe runs the real CLI, so it is skipped in a dry run, where
# nothing is at risk.)
REVIEW_HARNESSES=
MUSE_BRAINS_CMD=("$BIN/$NAME" connect)
if [ "$CLIENT_ONLY" = 1 ]; then
  MUSE_BRAINS_CMD=("$BIN/$NAME" shim --harness muse)
fi
if [ "$DRY" = 0 ] && command -v muse >/dev/null && [ "$REPLACE" = 0 ]; then
  # Anything but a proven absent/same stops the run here: `different` is
  # a known conflict, `unknown` (query or parse failure) might hide one.
  case "$(muse_state "$MUSE_BRAINS_NAME" BRAIND_HOME "${MUSE_BRAINS_CMD[@]}")" in
    absent|same) ;;
    different) die "muse: an MCP server named $MUSE_BRAINS_NAME already exists with a different command. Rerun with --replace to replace it." ;;
    *) die "muse: cannot determine whether an MCP server named $MUSE_BRAINS_NAME is already registered (the muse query failed or its output did not parse); nothing has been changed yet. Fix the muse CLI, or rerun with --replace to replace any such entry." ;;
  esac
  if command -v uvx >/dev/null; then
    case "$(muse_state serena "" uvx --from git+https://github.com/oraios/serena serena start-mcp-server)" in
      absent|same) ;;
      different) die "muse: an MCP server named serena already exists with a different command. Rerun with --replace to replace it." ;;
      *) die "muse: cannot determine whether an MCP server named serena is already registered (the muse query failed or its output did not parse); nothing has been changed yet. Fix the muse CLI, or rerun with --replace to replace any such entry." ;;
    esac
  fi
fi

# --- global AGENTS.md + reviewer links: one serialized section ------------
# Every run, before the build so a refusal (an unmanaged instruction
# file) fails fast with nothing half-installed. Not gated on --agents
# (that flag is the reviewer skills only). The reviewer child runs
# HERE — still inside the lock held across the AGENTS publication, fed
# the harness set snapshotted above — not after Cargo, so two
# overlapping root --agents runs can never leave instructions from one
# checkout beside reviewer links from the other.
agents_args=()
[ "$DRY" = 1 ] && agents_args+=(--dry-run)
[ "$REPLACE" = 1 ] && agents_args+=(--replace)
acquire_agents_lock
# The reviewer harness set is snapshotted HERE — under the layout lock
# (in a dry run the snapshot child takes the shared lock itself) and
# before this run's AGENTS step creates any harness entry — so a
# concurrent publisher's transient rollback replica can never select
# a harness, and a dry run previews exactly the links a real run
# makes. The reviewer destination preflight still runs before the
# AGENTS child publishes, so its refusals change nothing.
if [ "$AGENTS" = 1 ]; then
  REVIEW_HARNESSES="$("$REPO_ROOT/clients/review/install.sh" --print-harnesses)" \
    || die "cannot determine which harnesses the reviewer skills should target"
  if [ "$DRY" = 0 ]; then
    if ! review_preflight="$("$REPO_ROOT/clients/review/install.sh" --prefix "$PREFIX" \
          --dry-run --harnesses "$REVIEW_HARNESSES" 2>&1)"; then
      printf '%s\n' "$review_preflight" >&2
      die "the reviewer skill install would refuse (above); nothing has been changed yet"
    fi
  fi
fi
"$REPO_ROOT/clients/agents/install.sh" ${agents_args[@]+"${agents_args[@]}"}
if [ "$AGENTS" = 1 ]; then
  if [ "$DRY" = 1 ]; then
    "$REPO_ROOT/clients/review/install.sh" --prefix "$PREFIX" --dry-run --harnesses "$REVIEW_HARNESSES"
  else
    "$REPO_ROOT/clients/review/install.sh" --prefix "$PREFIX" --harnesses "$REVIEW_HARNESSES"
  fi
fi
release_agents_lock

# --- BRAIND.md into the selected home ---------------------------------------
# Every run, still before the build so a refusal (an edited or
# unmanaged BRAIND.md) fails fast. Digest-safe like the AGENTS step;
# prints the home-pointer hint with the resolved path rendered in.
braind_md_args=(--home "$HOME_DIR")
[ "$DRY" = 1 ] && braind_md_args+=(--dry-run)
[ "$REPLACE" = 1 ] && braind_md_args+=(--replace)
"$REPO_ROOT/clients/braind-md/install.sh" "${braind_md_args[@]}"

# --- build + install ----------------------------------------------------
TARGET_DIR="${CARGO_TARGET_DIR:-$REPO_ROOT/target}"
run cargo build --release --manifest-path "$REPO_ROOT/Cargo.toml" -p braind --features "$FEATURES"
if [ "$CLIENT_ONLY" = 1 ]; then
  run mkdir -p "$BIN" "$HOME_DIR"
  run install -m755 "$TARGET_DIR/release/braind" "$BIN/$NAME"
  if [ "$DRY" = 0 ]; then
    git -C "$REPO_ROOT" rev-parse HEAD >"$BIN_MARKER" 2>/dev/null || date -u >"$BIN_MARKER"
    say "installed client-only binary $BIN/$NAME (no local daemon)"
  fi
else
  run mkdir -p "$BIN" "$HOME_DIR" "$UNIT_DIR"
  run install -m755 "$TARGET_DIR/release/braind" "$BIN/$NAME"
  run install -m755 "$HELPER_SRC" "$HELPER"
  if [ "$DRY" = 0 ]; then
    git -C "$REPO_ROOT" rev-parse HEAD >"$BIN_MARKER" 2>/dev/null || date -u >"$BIN_MARKER"
    cp "$BIN_MARKER" "$HELPER_MARKER"
    say "installed $BIN/$NAME and $HELPER"
  fi
fi

# --- config: written once, never overwritten ------------------------------
if [ ! -f "$HOME_DIR/config.toml" ]; then
  if [ "$CLIENT_ONLY" = 1 ]; then
    if [ "$DRY" = 1 ]; then
      echo "  would write $HOME_DIR/config.toml ([grpc] remote = \"$REMOTE_URL\")"
    else
      cat >"$HOME_DIR/config.toml" <<CFG
[grpc]
remote = "$REMOTE_URL"
CFG
      say "wrote $HOME_DIR/config.toml (remote = $REMOTE_URL)"
    fi
  else
    DEVICE_LINE=""
    case ",$FEATURES," in (*,cuda,*) DEVICE_LINE='device = "cuda:0"' ;; esac
    if [ "$DRY" = 1 ]; then
      echo "  would write $HOME_DIR/config.toml (port $PORT${DEVICE_LINE:+, $DEVICE_LINE})"
    else
      cat >"$HOME_DIR/config.toml" <<CFG
[daemon]
bind = "127.0.0.1"
port = $PORT

[model]
$DEVICE_LINE
CFG
      say "wrote $HOME_DIR/config.toml"
    fi
  fi
else
  say "keeping existing $HOME_DIR/config.toml"
fi

# --- systemd user unit (skipped for --client-only) ------------------------
if [ "$CLIENT_ONLY" = 0 ]; then
  if [ "$DRY" = 1 ]; then
    echo "  would write $UNIT"
  else
    cat >"$UNIT" <<UNITFILE
$MARKER
[Unit]
Description=braind v1 knowledge daemon ($NAME)
After=network.target
# Never give up restarting: the backoff below paces retries instead.
StartLimitIntervalSec=0

[Service]
Environment="BRAIND_HOME=$HOME_DIR"
Environment="PATH=$HOME/.local/bin:$HOME/.elan/bin:$HOME/.cargo/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"
ExecStart="$BIN/$NAME" serve
# Restart on ANY exit, including a SIGTERM from earlyoom or a clean exit
# (on-failure treats SIGTERM as clean and leaves the daemon down). An
# explicit `systemctl --user stop` still stops it. Exponential backoff:
# 2s growing over 8 restarts to at most 2 min between attempts.
Restart=always
RestartSec=2
RestartSteps=8
RestartMaxDelaySec=120

[Install]
WantedBy=default.target
UNITFILE
    say "wrote $UNIT"
  fi
fi

if [ "$START" = 1 ]; then
  run systemctl --user daemon-reload
  run systemctl --user enable "$NAME.service"
  run systemctl --user restart "$NAME.service"
  if [ "$DRY" = 0 ]; then
    say "waiting for http://127.0.0.1:$PORT/healthz (the first start downloads the models)"
    for _ in $(seq 1 600); do
      curl -fsS "http://127.0.0.1:$PORT/healthz" >/dev/null 2>&1 && break
      sleep 1
    done
    curl -fsS "http://127.0.0.1:$PORT/healthz" >/dev/null 2>&1 \
      || die "the daemon did not become healthy — journalctl --user -u $NAME -n 50"
    say "$NAME is up"
  fi
fi

if [ "$SEED" = 1 ]; then
  # Evidence paths are recorded relative to where the import runs: the repo.
  (cd "$REPO_ROOT" && run env BRAIND_HOME="$HOME_DIR" "$BIN/$NAME" corpus import seeds/braind \
    --brain skills/braind --create \
    --description "how to use braind: the procedures behind the ten skills")
  (cd "$REPO_ROOT" && run env BRAIND_HOME="$HOME_DIR" "$BIN/$NAME" corpus import seeds/review \
    --brain skills/review --create \
    --description "how to request and handle independent reviews by other models (codex, claude, gemini, muse)")
  (cd "$REPO_ROOT" && run env BRAIND_HOME="$HOME_DIR" "$BIN/$NAME" corpus import personas \
    --brain personas --create \
    --description "agent roles: mandate, constraints and focus for each persona")
fi

# (The --agents reviewer links were published above, inside the
# serialized AGENTS section, not here.)

# --- Muse: always registered when the CLI is present ---------------------
# Muse has no headersHelper, so it gets the same stdio bridge as codex/agy
# (the token stays in $HOME_DIR, never in Muse's settings). Idempotent: an
# existing entry with the same command and args is kept; a different entry
# under the same name is refused unless --replace. The default daemon
# registers as `brains` (the name the skills and reviewer config use); a
# side-by-side daemon (--name braind-v1) registers under its own name so it
# never clobbers the main registration. Serena is daemon-independent: the
# same `uvx ... serena start-mcp-server` Claude's plugin runs.
# (Helpers are defined near the top, for the preflight there.)
if command -v muse >/dev/null; then
  register_muse "$MUSE_BRAINS_NAME" "BRAIND_HOME=$HOME_DIR" "${MUSE_BRAINS_CMD[@]}"
  if command -v uvx >/dev/null; then
    register_muse serena "" uvx --from git+https://github.com/oraios/serena serena start-mcp-server
  else
    say "muse: uvx not found — skipping the serena MCP registration"
  fi
else
  say "muse: CLI not found — skipping Muse registration"
fi
command -v muse >/dev/null && say "muse: install the Muse skills with clients/muse/install.sh (rerun it after pulling skill changes)"

if [ "$CLIENT_ONLY" = 1 ]; then
  if [ ! -f "$HOME_DIR/token" ]; then
    say "NEXT STEP: copy the bearer token from your central braind server (0600):"
    echo "  scp <server>:~/.braind/token $HOME_DIR/token && chmod 600 $HOME_DIR/token"
  fi
  say "register MCP clients against remote gRPC ($REMOTE_URL) via braind shim:"
  H=$(printf %q "BRAIND_HOME=$HOME_DIR") B=$(printf %q "$BIN/$NAME")
  echo "  claude mcp add -s user brains -e $H -- $B shim --harness claude"
  echo "  codex mcp add brains --env $H -- $B shim --harness codex"
  echo "  agy mcp add --env $H brains $B shim --harness agy"
  echo "  muse mcp add brains --user -e $H -- $B shim --harness muse"
else
  # headersHelper runs in a shell at connect time, so the token stays in the
  # home; every path is shell-quoted twice (inside the helper command, then
  # the JSON as one argument), so any prefix or home path survives.
  say "register with Claude Code (the token is read from $HOME_DIR at each connect, never stored):"
  python3 - "$NAME" "$PORT" "$HOME_DIR" "$HELPER" <<'PY'
import json, shlex, sys
name, port, home, helper = sys.argv[1:]
spec = {
    "type": "http",
    "url": f"http://127.0.0.1:{port}/mcp",
    "headersHelper": f"BRAIND_HOME={shlex.quote(home)} {shlex.quote(helper)}",
}
print(f"  claude mcp add-json -s user {shlex.quote(name)} {shlex.quote(json.dumps(spec))}")
PY
  echo "  (or install the plugin from clients/claude-code — register one of the two, not both)"
  # Clients without a headersHelper run the binary's stdio bridge, which
  # reads the token from the home the same way.
  say "other MCP clients (codex, agy) — a stdio bridge; the token stays in $HOME_DIR:"
  H=$(printf %q "BRAIND_HOME=$HOME_DIR") B=$(printf %q "$BIN/$NAME")
  echo "  codex mcp add $NAME --env $H -- $B connect"
  echo "  agy mcp add --env $H $NAME $B connect"
fi
