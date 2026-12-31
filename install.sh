#!/usr/bin/env bash
# braind v1 installer — build, install, start, seed, set up Lean 4 tools,
# register MCP servers across detected harnesses (Claude Code, Codex, agy,
# Muse and Pi), and install client skills by default.
#
#   ./install.sh [options]
#   ./install.sh --lean4 [--dry-run|--check|--verify-braind]  standalone Lean 4 tools
#     --name <n>      binary + unit name            (default braind)
#     --home <dir>    BRAIND_HOME                   (default ~/.braind)
#     --port <p>      loopback HTTP port            (default 27246)
#     --grpc-port <p> loopback gRPC port, written as [grpc] port and dialed by
#                     the registered shims          (default --port + 1)
#     --prefix <dir>  binaries land in <dir>/bin    (default ~/.local): the
#                     daemon <name> and its auth helper <name>-auth-headers
#     --cpu           skip GPU auto-detect: candle on CPU (same geometry, slower)
#     --client-only   install ONLY the lightweight gRPC client binary (no candle/cuda,
#                     no local daemon or systemd unit) pointing at a remote server
#     --remote <url>  remote gRPC endpoint for --client-only (e.g. http://100.x.y.z:27247).
#                     http:// is plaintext: use it over an encrypted network such as a
#                     VPN. https:// is verified against the system trust roots and needs
#                     a TLS terminator in front of the server. Either way the client
#                     presents the server's bearer token from <home>/token.
#     --start         force enable + start the unit and wait for health (default: auto)
#     --no-start      do not enable/start/restart the systemd user unit
#     --seed          force importing seeds/braind, seeds/review, personas (default: auto)
#     --no-seed       skip seeding skills/braind, skills/review, and personas
#     --no-mcp        skip registering MCP servers in detected harnesses
#     --artifacts     install temporary file hosting (default for a standard host)
#     --no-artifacts  skip the artifact server and its MCP registration
#     --artifacts-host <dns-name>  use this host's HTTPS origin instead of loopback
#     --ferron        install Ferron if absent and emit a site for --artifacts-host
#     --lean4         force Lean 4/Charon/Aeneas setup (default: auto when real user session)
#     --no-lean4      skip Lean 4/Charon/Aeneas setup
#     --skills        force installing client skills/agents (default: auto)
#     --no-skills     skip installing client skills/agents
#     --agents        link the reviewer skills (codex-review, claude-review,
#                     gemini-review, muse-review) into ~/.agents and each
#                     harness: clients/review/install.sh, run inside the
#                     same serialized section as the AGENTS.md publication
#
# By default, on a real systemd user session (when `systemctl --user`'s HOME
# matches `$HOME`) for `--name braind`, this script starts the daemon, seeds
# the built-in brains, runs Lean 4/Charon/Aeneas setup (when all four harness
# CLIs are present), installs the standalone MCP tools including temporary
# artifact previews, registers detected clients and installs client skills.
# Scratch-HOME runs keep auto-enabled session steps off automatically.
# The repo-root AGENTS.md is installed on EVERY run (not behind --agents):
# ~/.agents/AGENTS.md plus symlinks for Muse/Claude, Codex and agy —
# clients/agents/install.sh (digest-safe; honours --dry-run/--replace).
# So is docs/BRAIND.md, into the selected --home, with the home-pointer
# hint printed (never written for you): clients/braind-md/install.sh.
#     --replace       allow replacing a binary / unit / port / MCP entry not installed here
#     --dry-run       print the plan; change nothing
#
# Side by side with another daemon:
#   ./install.sh --name braind-v1 --home ~/.braind-v1 --port 27346 --start --seed
# (HTTP 27346, gRPC 27347; the default daemon keeps 27246 and 27247).
#
# Safety: an existing binary or unit WITHOUT this installer's marker, a home
# that holds v0 brains, a port another process listens on, or a conflicting MCP
# entry is refused unless --replace — this script never executes an unknown
# binary to find out what it is. v0 brains move into a v1 home with `braind migrate`.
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
GPU=auto START=auto SEED=auto AGENTS=0 REPLACE=0 DRY=0 PORT_SET=0 CLIENT_ONLY=0 REMOTE_URL=""
GRPC_PORT="" GRPC_PORT_SET=0
MCP_REGISTER=1 LEAN4=auto CLIENT_SKILLS=auto
ARTIFACTS=auto ARTIFACTS_HOST="" FERRON=0
while [ $# -gt 0 ]; do
  case "$1" in
    --name) NAME="$2"; shift 2 ;;
    --home) HOME_DIR="$2"; shift 2 ;;
    --port) PORT="$2"; PORT_SET=1; shift 2 ;;
    --grpc-port) GRPC_PORT="${2:?--grpc-port requires a port}"; GRPC_PORT_SET=1; shift 2 ;;
    --prefix) PREFIX="$2"; shift 2 ;;
    --cpu) GPU=0; shift ;;
    --client-only) CLIENT_ONLY=1; shift ;;
    --remote) REMOTE_URL="$2"; shift 2 ;;
    --start) START=1; shift ;;
    --no-start) START=0; shift ;;
    --seed) SEED=1; shift ;;
    --no-seed) SEED=0; shift ;;
    --no-mcp) MCP_REGISTER=0; shift ;;
    --artifacts) ARTIFACTS=1; shift ;;
    --no-artifacts) ARTIFACTS=0; shift ;;
    --artifacts-host) ARTIFACTS_HOST="${2:?--artifacts-host requires a DNS name}"; shift 2 ;;
    --ferron) FERRON=1; shift ;;
    --lean4) LEAN4=1; shift ;;
    --no-lean4) LEAN4=0; shift ;;
    --skills) CLIENT_SKILLS=1; shift ;;
    --no-skills) CLIENT_SKILLS=0; shift ;;
    --agents) AGENTS=1; shift ;;
    --replace) REPLACE=1; shift ;;
    --dry-run) DRY=1; shift ;;
    -h|--help) sed -n '2,62p' "$0"; exit 0 ;;
    *) echo "install: unknown option $1" >&2; exit 2 ;;
  esac
done
if [ "$CLIENT_ONLY" = 1 ]; then
  [ "$START" != 1 ] || { echo "install: --client-only cannot be combined with --start (no local daemon)" >&2; exit 2; }
  [ "$SEED" != 1 ] || { echo "install: --client-only cannot be combined with --seed (no local daemon)" >&2; exit 2; }
  [ "$LEAN4" != 1 ] || { echo "install: --client-only cannot be combined with --lean4 (use ./install.sh --lean4 standalone)" >&2; exit 2; }
  [ "$CLIENT_SKILLS" != 1 ] || { echo "install: --client-only cannot be combined with --skills (no local daemon)" >&2; exit 2; }
  [ "$PORT_SET" = 0 ] || { echo "install: --client-only does not use --port; pass --remote http://<host>:<port>" >&2; exit 2; }
  [ "$GRPC_PORT_SET" = 0 ] || { echo "install: --client-only does not use --grpc-port; pass --remote http://<host>:<port>" >&2; exit 2; }
fi
if [ -n "$REMOTE_URL" ]; then
  case "$REMOTE_URL" in
    http://*|https://*) ;;
    *) echo "install: --remote must start with http:// or https:// (got: $REMOTE_URL)" >&2; exit 2 ;;
  esac
fi
case "$NAME" in (*[!a-z0-9_-]*|'') echo "install: --name must be [a-z0-9_-]+" >&2; exit 2 ;; esac
case "$NAME" in (braind-artifacts|braind-decide|braind-prove-rs) echo "install: reserved MCP binary name $NAME" >&2; exit 2 ;; esac
# <name>-auth-headers is the helper path of the daemon <name>.
case "$NAME" in (*-auth-headers) echo "install: --name must not end in -auth-headers (another daemon's helper path)" >&2; exit 2 ;; esac
# With --agents, the reviewer child owns <prefix>/bin/agent-review:
# a daemon (or helper) of that name would be installed over it later
# in this same run. Refuse before any child publishes anything.
if [ "$AGENTS" = 1 ] && { [ "$NAME" = agent-review ] || [ "$NAME-auth-headers" = agent-review ]; }; then
  echo "install: --name $NAME with --agents would install over the reviewer launcher at <prefix>/bin/agent-review; pick another --name or drop --agents" >&2; exit 2
fi
case "$PORT" in (*[!0-9]*|'') echo "install: --port must be a number" >&2; exit 2 ;; esac
if [ "$GRPC_PORT_SET" = 1 ]; then
  case "$GRPC_PORT" in (*[!0-9]*) echo "install: --grpc-port must be a number" >&2; exit 2 ;; esac
  GRPC_PORT="$((10#$GRPC_PORT))"
fi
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
# An existing config.toml is kept, so ITS ports are the daemon's: adopt
# them, and refuse a --port or --grpc-port that contradicts them.
GRPC_SOURCE=new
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
  elif [ -f "$HOME_DIR/config.toml" ]; then
    CFG_REMOTE="$(python3 - "$HOME_DIR/config.toml" 2>&1 <<'PY'
import sys, tomllib
try:
    with open(sys.argv[1], "rb") as f:
        doc = tomllib.load(f)
    grpc = doc.get("grpc", {})
    if grpc is None:
        grpc = {}
    if not isinstance(grpc, dict):
        sys.exit("[grpc] must be a table")
    r = grpc.get("remote", "")
    if r is None:
        r = ""
    if not isinstance(r, str):
        sys.exit("[grpc] remote must be a string")
except Exception as e:
    sys.exit(f"not readable as TOML ({e})")
print(r)
PY
)" || { echo "install: cannot read [grpc] remote from $HOME_DIR/config.toml: $CFG_REMOTE" >&2; exit 2; }
    if [ "$CFG_REMOTE" != "$REMOTE_URL" ]; then
      if [ -z "$CFG_REMOTE" ]; then
        echo "install: $HOME_DIR/config.toml has no [grpc] remote (looks like a local daemon config), not --remote $REMOTE_URL — update [grpc] remote in $HOME_DIR/config.toml or pick another --home" >&2
      else
        echo "install: $HOME_DIR/config.toml sets [grpc] remote = \"$CFG_REMOTE\", not \"$REMOTE_URL\" — edit the config, drop --remote, or pick another --home" >&2
      fi
      exit 2
    fi
  fi
elif [ -f "$HOME_DIR/config.toml" ]; then
  # Read it as the daemon does (TOML, `[daemon] port` and `[grpc]`); a
  # config that cannot be read that way is refused rather than guessed at.
  CFG_PORTS="$(python3 - "$HOME_DIR/config.toml" 2>&1 <<'PY'
import sys
try:
    import tomllib
except ImportError:
    sys.exit("reading it needs python3 >= 3.11")
try:
    with open(sys.argv[1], "rb") as f:
        doc = tomllib.load(f)
    port = doc.get("daemon", {}).get("port", 27246)
    grpc = doc.get("grpc", {})
    enabled = grpc.get("enabled")
    grpc_port = grpc.get("port", 27247)
    source = "set" if "port" in grpc else "default"
except (OSError, tomllib.TOMLDecodeError, AttributeError, TypeError) as e:
    sys.exit(f"not readable as TOML ({e})")
for table, value in (("daemon", port), ("grpc", grpc_port)):
    if type(value) is not int or not 0 < value < 65536:
        sys.exit(f"[{table}] port = {value!r} is not a TCP port")
print(port, grpc_port, "off" if enabled is False else source)
PY
)" || { echo "install: cannot take the ports from $HOME_DIR/config.toml: $CFG_PORTS" >&2; exit 2; }
  read -r CFG_PORT CFG_GRPC_PORT GRPC_SOURCE <<<"$CFG_PORTS"
  if [ "$PORT_SET" = 1 ] && [ "$CFG_PORT" != "$PORT" ]; then
    echo "install: $HOME_DIR/config.toml sets port $CFG_PORT, not $PORT — edit the config or drop --port" >&2
    exit 2
  fi
  PORT="$CFG_PORT"
  if [ "$GRPC_PORT_SET" = 1 ]; then
    if [ "$GRPC_SOURCE" = off ]; then
      echo "install: $HOME_DIR/config.toml sets [grpc] enabled = false — edit the config or drop --grpc-port" >&2
      exit 2
    fi
    if [ "$CFG_GRPC_PORT" != "$GRPC_PORT" ]; then
      echo "install: $HOME_DIR/config.toml listens on gRPC port $CFG_GRPC_PORT, not $GRPC_PORT — edit [grpc] port in the config or drop --grpc-port" >&2
      exit 2
    fi
  fi
  GRPC_PORT="$CFG_GRPC_PORT"
fi
if [ "$CLIENT_ONLY" = 0 ]; then
  [ "$GRPC_SOURCE" != new ] || [ "$GRPC_PORT_SET" = 1 ] || GRPC_PORT="$((10#$PORT + 1))"
  if [ "$GRPC_SOURCE" != off ]; then
    if [ "$GRPC_PORT" -lt 1 ] || [ "$GRPC_PORT" -gt 65535 ]; then
      echo "install: gRPC port $GRPC_PORT is not a TCP port; pass --grpc-port" >&2
      exit 2
    fi
    if [ "$GRPC_PORT" -eq "$PORT" ]; then
      echo "install: HTTP and gRPC would both listen on port $PORT; pass a different --grpc-port, or set [grpc] port in an existing config.toml" >&2
      exit 2
    fi
  fi
fi

BIN="$PREFIX/bin"
UNIT_DIR="$HOME/.config/systemd/user"
UNIT="$UNIT_DIR/$NAME.service"
MARKER="# installed by braind v1 install.sh"
BIN_MARKER="$BIN/.$NAME.braind-v1"
DECIDE_BIN="$BIN/braind-decide"
DECIDE_MARKER="$BIN/.braind-decide.braind-v1"
PROVE_RS_BIN="$BIN/braind-prove-rs"
PROVE_RS_MARKER="$BIN/.braind-prove-rs.braind-v1"
ARTIFACTS_BIN="$BIN/braind-artifacts"
ARTIFACTS_UNIT="$UNIT_DIR/braind-artifacts.service"
ARTIFACTS_MARKER="$BIN/.braind-artifacts.braind-v1"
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

# Only auto-enable daemon start/seed, Lean 4 setup, and client skill installs
# when systemd --user actually owns this HOME (never in scratch-HOME tests).
systemd_user_owns_home() {
  command -v systemctl >/dev/null 2>&1 || return 1
  local env_out env_home
  env_out="$(systemctl --user show-environment 2>/dev/null)" || return 1
  env_home="$(printf '%s\n' "$env_out" | sed -n 's/^HOME=//p' | head -n 1)"
  [ -n "$env_home" ] || return 1
  [ "$(realpath -m -- "$env_home")" = "$(realpath -m -- "$HOME")" ]
}
REAL_USER_SESSION=0
if systemd_user_owns_home; then
  REAL_USER_SESSION=1
fi
START_RUN="$START"
[ "$START_RUN" = auto ] && { [ "$CLIENT_ONLY" = 0 ] && [ "$REAL_USER_SESSION" = 1 ] && START_RUN=1 || START_RUN=0; }
SEED_RUN="$SEED"
[ "$SEED_RUN" = auto ] && { [ "$CLIENT_ONLY" = 0 ] && [ "$REAL_USER_SESSION" = 1 ] && [ "$START_RUN" = 1 ] && SEED_RUN=1 || SEED_RUN=0; }
LEAN4_RUN="$LEAN4"
[ "$LEAN4_RUN" = auto ] && { [ "$CLIENT_ONLY" = 0 ] && [ "$NAME" = braind ] && [ "$REAL_USER_SESSION" = 1 ] && LEAN4_RUN=1 || LEAN4_RUN=0; }
SKILLS_RUN="$CLIENT_SKILLS"
[ "$SKILLS_RUN" = auto ] && { [ "$CLIENT_ONLY" = 0 ] && [ "$NAME" = braind ] && [ "$REAL_USER_SESSION" = 1 ] && SKILLS_RUN=1 || SKILLS_RUN=0; }
LEAN_BEAM_BIN="$HOME/.elan/toolchains/leanprover--lean4---v4.36.0/bin/lean-beam-mcp"
AGY_CONFIG_DIR_EFF="${AGY_CONFIG_DIR:-$HOME/.gemini/config}"
AGY_SKILLS_DIR_EFF="${AGY_SKILLS_DIR:-$AGY_CONFIG_DIR_EFF/skills}"
CODEX_HOME_EFF="${CODEX_HOME:-$HOME/.codex}"
MUSE_CONFIG_DIR_EFF="${XDG_CONFIG_HOME:-$HOME/.config}/muse"
MUSE_SETTINGS_EFF="$MUSE_CONFIG_DIR_EFF/settings.json"
MUSE_SKILLS_DIR_EFF="$MUSE_CONFIG_DIR_EFF/skills"
# Match Pi's getAgentDir for default, redirected and tilde paths.
PI_AGENT_DIR_EFF="${PI_CODING_AGENT_DIR:-$HOME/.pi/agent}"
case "$PI_AGENT_DIR_EFF" in
  '~') PI_AGENT_DIR_EFF="$HOME" ;;
  '~/'*) PI_AGENT_DIR_EFF="$HOME/${PI_AGENT_DIR_EFF:2}" ;;
  /*) ;;
  *) PI_AGENT_DIR_EFF="$PWD/$PI_AGENT_DIR_EFF" ;;
esac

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
muse_state() {  # muse_state <name> <envkey-or-empty> <expected-home-or-empty> <command> [args...] -> absent|same|legacy|different|unknown
  # `legacy` is a local install's `connect` entry for this same command
  # and home where `shim --harness muse` is wanted: it reaches the daemon,
  # so it is kept unless --replace migrates it.
  # `absent` is returned ONLY for a recognized successful list
  # response: a JSON object with no `error`, a `servers` list, and
  # every entry an object with a string `name`. A failed query, an
  # error object ({"error": ...} has no `servers` at all), an
  # unparseable body, or a malformed entry ({"servers": [null]}) is
  # `unknown`, never `absent`: callers deciding whether a conflict
  # exists must not guess.
  local out
  out="$(muse mcp list --user --json 2>/dev/null)" || { printf 'unknown\n'; return 0; }
  printf '%s' "$out" | MUSE_ACCEPT_CONNECT="$((1 - CLIENT_ONLY))" python3 -c '
import json, os, sys
name, envkey, expected_home, command, args = sys.argv[1], sys.argv[2], sys.argv[3], sys.argv[4], sys.argv[5:]
accept_connect = os.environ.get("MUSE_ACCEPT_CONNECT") == "1" and args == ["shim", "--harness", "muse"]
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

def read_muse_settings_env(server_name, key):
    cfg = os.environ.get("MUSE_SETTINGS_EFF") or os.path.join(os.environ.get("HOME", ""), ".config", "muse", "settings.json")
    if not os.path.exists(cfg):
        return ("missing", None)
    try:
        with open(cfg, "r", encoding="utf-8") as f:
            sdoc = json.load(f)
    except Exception:
        return ("invalid", None)
    if not isinstance(sdoc, dict):
        return ("invalid", None)
    if "mcpServers" in sdoc and not isinstance(sdoc["mcpServers"], dict):
        return ("invalid", None)
    ms = sdoc.get("mcpServers")
    if not isinstance(ms, dict) or server_name not in ms:
        return ("missing", None)
    if not isinstance(ms[server_name], dict):
        return ("invalid", None)
    env = ms[server_name].get("env")
    if isinstance(env, dict) and "BRAIND_GRPC_URL" in env:
        return ("bad_grpc", None)
    if not isinstance(env, dict) or key not in env or not isinstance(env[key], str):
        return ("missing", None)
    return ("ok", env[key])

for s in servers:
    if s.get("name") == name:
        if "args" in s:
            got_args = s["args"]
            if not isinstance(got_args, list) or not all(isinstance(x, str) for x in got_args):
                print("different"); raise SystemExit
        else:
            got_args = []
        legacy = accept_connect and got_args == ["connect"]
        args_ok = got_args == args or legacy
        disabled = s.get("disabled") is True or s.get("enabled") is False
        has_url = s.get("url") is not None or s.get("serverUrl") is not None
        env = s.get("env")
        same = (not disabled) and (not has_url) and s.get("command") == command and args_ok
        if same and envkey:
            if not isinstance(env, dict) or envkey not in env or "BRAIND_GRPC_URL" in env:
                same = False
            elif expected_home:
                val = env.get(envkey)
                if val == "[REDACTED]":
                    st, real_val = read_muse_settings_env(name, envkey)
                    if st == "invalid":
                        print("unknown"); raise SystemExit
                    same = st == "ok" and os.path.realpath(real_val) == os.path.realpath(expected_home)
                elif isinstance(val, str):
                    same = os.path.realpath(val) == os.path.realpath(expected_home)
                else:
                    same = False
        elif same and not args:
            same = (env is None or (isinstance(env, dict) and not env))
        print(("legacy" if legacy else "same") if same else "different")
        raise SystemExit
print("absent")
' "$@"
}
register_muse() {  # register_muse <name> <env-or-empty> <command> [args...]
  local name="$1" envkv="$2"; shift 2
  local envkey="${envkv%%=*}" envval=""
  [ -n "$envkv" ] && envval="${envkv#*=}"
  local add=(muse mcp add "$name" --user)
  [ -n "$envkv" ] && add+=(-e "$envkv")
  add+=(-- "$@")
  if [ "$DRY" = 1 ]; then echo "  would run: ${add[*]}"; return; fi
  case "$(muse_state "$name" "$envkey" "$envval" "$@")" in
    same) say "muse: $name already registered" ;;
    legacy)
      if [ "$REPLACE" = 1 ]; then
        run muse mcp remove "$name" --user
        run "${add[@]}"
      else
        say "muse: $name is registered with braind connect, which does not register Muse as a bus agent; rerun with --replace to register shim --harness muse"
      fi ;;
    absent) run "${add[@]}" ;;
    different)
      if [ "$REPLACE" = 1 ]; then
        run muse mcp remove "$name" --user
        run "${add[@]}"
      else
        die "muse: an MCP server named $name already exists with a different command or BRAIND_HOME. Rerun with --replace to replace it."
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

harness_config_path() {
  case "$1" in
    claude) printf '%s\n' "$HOME/.claude.json" ;;
    codex) printf '%s\n' "$CODEX_HOME_EFF/config.toml" ;;
    agy) printf '%s\n' "$AGY_CONFIG_DIR_EFF/mcp_config.json" ;;
    pi) printf '%s\n' "$PI_AGENT_DIR_EFF/mcp.json" ;;
    *) return 1 ;;
  esac
}

harness_mcp_state() { # <harness> <cfg> <name> <cmd> <home-or-empty> <brains|lean4> <client-only:0|1> -> absent|same|different|invalid
  python3 - "$@" <<'PY'
import json, os, sys
harness, cfg, name, expected_cmd, expected_home, kind, client_only = sys.argv[1:8]
if not os.path.exists(cfg):
    print("absent"); raise SystemExit
try:
    if cfg.endswith(".toml"):
        import tomllib
        with open(cfg, "rb") as f:
            doc = tomllib.load(f)
        key = "mcp_servers"
    else:
        with open(cfg, "r", encoding="utf-8") as f:
            doc = json.load(f)
        key = "mcpServers"
except Exception:
    print("invalid"); raise SystemExit
if not isinstance(doc, dict):
    print("invalid"); raise SystemExit
if key not in doc:
    print("absent"); raise SystemExit
servers = doc[key]
if not isinstance(servers, dict):
    print("invalid"); raise SystemExit
if name not in servers:
    print("absent"); raise SystemExit
row = servers[name]
if not isinstance(row, dict):
    print("invalid"); raise SystemExit
if row.get("disabled") is True or row.get("enabled") is False:
    print("different"); raise SystemExit
if row.get("url") is not None or row.get("serverUrl") is not None:
    print("different"); raise SystemExit
if row.get("command") != expected_cmd:
    print("different"); raise SystemExit
if "args" in row:
    args = row["args"]
    if not isinstance(args, list) or not all(isinstance(x, str) for x in args):
        print("different"); raise SystemExit
else:
    args = []
if kind == "brains":
    if client_only == "1":
        ok_args = args == ["shim", "--harness", harness]
    else:
        ok_args = args in (["shim", "--harness", harness], ["connect"])
    env = row.get("env")
    ok_env = (
        isinstance(env, dict)
        and "BRAIND_GRPC_URL" not in env
        and isinstance(env.get("BRAIND_HOME"), str)
        and os.path.realpath(env["BRAIND_HOME"]) == os.path.realpath(expected_home)
        and not any(
            isinstance(row.get(k), list) and "BRAIND_GRPC_URL" in row[k]
            for k in ("env_vars", "envVars")
        )
    )
    print("same" if ok_args and ok_env else "different")
elif kind in ("decide", "prove-rs", "artifacts"):
    ok_args = len(args) == 0
    env = row.get("env")
    ok_env = (
        isinstance(env, dict)
        and isinstance(env.get("BRAIND_HOME"), str)
        and os.path.realpath(env["BRAIND_HOME"]) == os.path.realpath(expected_home)
    )
    print("same" if ok_args and ok_env else "different")
elif kind == "lean4":
    ok_args = len(args) == 0
    ok_env = True
    for ek in ("env", "env_vars", "envVars"):
        v = row.get(ek)
        if v is None:
            continue
        if isinstance(v, dict) and not v:
            continue
        if isinstance(v, list) and not v:
            continue
        ok_env = False
    print("same" if ok_args and ok_env else "different")
else:
    print("invalid")
PY
}

register_harness() { # <harness> <name> <brains|lean4> <cmd> <home-or-empty> [args...]
  local harness="$1" name="$2" kind="$3" cmd="$4" env_home="$5"; shift 5
  local cfg add=() rm_cmd=()
  cfg="$(harness_config_path "$harness")" || die "unsupported harness $harness"
  case "$harness" in
    claude)
      add=(claude mcp add -s user "$name")
      [ -n "$env_home" ] && add+=(-e "BRAIND_HOME=$env_home")
      add+=(-- "$cmd" "$@")
      rm_cmd=(claude mcp remove -s user "$name")
      ;;
    codex)
      add=(codex mcp add "$name")
      [ -n "$env_home" ] && add+=(--env "BRAIND_HOME=$env_home")
      add+=(-- "$cmd" "$@")
      rm_cmd=(codex mcp remove "$name")
      ;;
    agy)
      add=(agy mcp add)
      [ -n "$env_home" ] && add+=(--env "BRAIND_HOME=$env_home")
      add+=("$name" -- "$cmd" "$@")
      rm_cmd=(agy mcp remove "$name")
      ;;
    pi)
      add=(pi mcp add "$name")
      [ -n "$env_home" ] && add+=(--env "BRAIND_HOME=$env_home")
      add+=(-- "$cmd" "$@")
      rm_cmd=(pi mcp remove "$name")
      ;;
  esac
  if [ "$DRY" = 1 ]; then echo "  would run: ${add[*]}"; return; fi
  case "$(harness_mcp_state "$harness" "$cfg" "$name" "$cmd" "$env_home" "$kind" "$CLIENT_ONLY")" in
    same) say "$harness: $name already registered" ;;
    absent) run "${add[@]}" ;;
    different)
      if [ "$REPLACE" = 1 ]; then
        run "${rm_cmd[@]}"
        run "${add[@]}"
      else
        die "$harness: an MCP server named $name already exists in $cfg with a different command/config. Rerun with --replace to replace it."
      fi ;;
    *)
      die "$harness: cannot parse MCP config at $cfg; fix it before registering $name" ;;
  esac
}

CLIENT_DIGESTS="$HOME/.local/share/braind/client-digests.json"
client_file_pairs() {
  # Emits tab-separated "<src>\t<dst>\t<stop_root>" lines for managed client files.
  local src_agent="$REPO_ROOT/clients/claude-code/agents/braind-agent.md"
  [ -f "$src_agent" ] && printf '%s\t%s\t%s\n' "$src_agent" "$HOME/.claude/agents/braind-agent.md" "$HOME"
  if [ -d "$REPO_ROOT/clients/agy/skills" ]; then
    local d s f rel agy_stop="$HOME"
    case "$AGY_SKILLS_DIR_EFF" in "$HOME"/*) ;; *) agy_stop="$AGY_SKILLS_DIR_EFF" ;; esac
    for d in "$REPO_ROOT/clients/agy/skills"/*/; do
      [ -f "$d/SKILL.md" ] || continue
      s="$(basename "$d")"
      while IFS= read -r f; do
        rel="${f#"$d"}"
        printf '%s\t%s\t%s\n' "$f" "$AGY_SKILLS_DIR_EFF/$s/$rel" "$agy_stop"
      done < <(find "$d" -type f | sort)
    done
  fi
  if [ -d "$REPO_ROOT/clients/muse/skills" ] && command -v muse >/dev/null 2>&1; then
    local d s f rel muse_stop="$HOME"
    case "$MUSE_SKILLS_DIR_EFF" in "$HOME"/*) ;; *) muse_stop="$MUSE_SKILLS_DIR_EFF" ;; esac
    for d in "$REPO_ROOT/clients/muse/skills"/*/; do
      [ -f "$d/SKILL.md" ] || continue
      s="$(basename "$d")"
      while IFS= read -r f; do
        rel="${f#"$d"}"
        printf '%s\t%s\t%s\n' "$f" "$MUSE_SKILLS_DIR_EFF/$s/$rel" "$muse_stop"
      done < <(find "$d" -type f | sort)
    done
  fi
  if [ "$LEAN4_WILL_INSTALL" = 1 ] && [ -f "$REPO_ROOT/clients/lean4/SKILL.md" ]; then
    printf '%s\t%s\t%s\n' "$REPO_ROOT/clients/lean4/SKILL.md" "$HOME/.local/share/braind/lean4/skill/SKILL.md" "$HOME"
  fi
}

check_client_file_conflicts() { # <replace:0|1> <backup:0|1> -> nonzero on conflict
  local replace_flag="$1" backup_flag="$2"
  local check_codex=0
  if [ "$backup_flag" = 0 ] && command -v codex >/dev/null 2>&1; then
    check_codex=1
  fi
  client_file_pairs | python3 -c '
import hashlib, json, os, shutil, sys
digests_path, replace_s, backup_s, repo_root, check_codex_s, codex_home = sys.argv[1:7]
replace = replace_s == "1"
do_backup = backup_s == "1"
check_codex = check_codex_s == "1"
def sha(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()
def ancestor_problem(dst, stop_root):
    cur = os.path.dirname(dst)
    stop_abs = os.path.abspath(stop_root) if stop_root else "/"
    while cur and os.path.abspath(cur) != stop_abs:
        if os.path.lexists(cur):
            if os.path.islink(cur):
                return f"{cur} (symlinked ancestor directory)"
            if not os.path.isdir(cur):
                return f"{cur} (non-directory ancestor)"
        nxt = os.path.dirname(cur)
        if nxt == cur:
            break
        cur = nxt
    return None
digests = {}
if os.path.isfile(digests_path) and not os.path.islink(digests_path):
    try:
        loaded = json.load(open(digests_path, "r", encoding="utf-8"))
        if isinstance(loaded, dict):
            digests = {k: v for k, v in loaded.items() if isinstance(k, str) and isinstance(v, str)}
    except Exception:
        pass
conflicts = []
lean_payload = os.path.join(os.environ.get("HOME", ""), ".local", "share", "braind", "lean4", "skill", "SKILL.md")
lean_marker = os.path.join(os.path.dirname(lean_payload), ".SKILL.md.braind-managed")
for raw in sys.stdin:
    raw = raw.rstrip("\n")
    if not raw:
        continue
    src, dst, stop_root = raw.split("\t", 2)
    anc = ancestor_problem(dst, stop_root)
    if anc:
        conflicts.append(anc)
        continue
    is_lean_payload = dst == lean_payload
    if is_lean_payload and os.path.lexists(lean_marker) and (os.path.islink(lean_marker) or not os.path.isfile(lean_marker)):
        conflicts.append(f"{lean_marker} (invalid payload marker)")
        continue
    if not os.path.lexists(dst):
        continue
    if os.path.isdir(dst) and not os.path.islink(dst):
        conflicts.append(f"{dst} (directory at file destination)")
        continue
    if os.path.islink(dst) or not os.path.isfile(dst):
        if not replace:
            conflicts.append(f"{dst} (non-regular file or symlink)")
        elif do_backup and os.path.islink(dst) and not is_lean_payload:
            os.unlink(dst)
        continue
    cur_sha = sha(dst)
    src_sha = sha(src)
    if is_lean_payload:
        marker_ok = (
            os.path.isfile(lean_marker)
            and not os.path.islink(lean_marker)
            and sha(lean_marker) == cur_sha
        )
        if cur_sha == src_sha or marker_ok:
            continue
        if not replace:
            conflicts.append(f"{dst} (unmanaged or locally edited)")
        continue
    if cur_sha == src_sha or digests.get(dst) == cur_sha:
        continue
    if not replace:
        conflicts.append(f"{dst} (unmanaged or locally edited)")
    elif do_backup:
        bak = dst + ".bak-braind"
        if not os.path.lexists(bak):
            shutil.copy2(dst, bak)
if check_codex:
    codex_manifest = {}
    manifest_path = os.path.join(codex_home, ".braind-codex-manifest.json")
    if os.path.isfile(manifest_path):
        try:
            loaded_m = json.load(open(manifest_path, "r", encoding="utf-8"))
            if isinstance(loaded_m, dict) and isinstance(loaded_m.get("files"), dict):
                codex_manifest = {k: v for k, v in loaded_m["files"].items() if isinstance(k, str) and isinstance(v, str)}
        except Exception:
            pass
    codex_src = os.path.join(repo_root, "clients", "codex")
    codex_rels = [
        "skills/attach/SKILL.md",
        "skills/create-brain/SKILL.md",
        "skills/create-skill/SKILL.md",
        "skills/decide/SKILL.md",
        "skills/prove-rs/SKILL.md",
        "skills/detach/SKILL.md",
        "skills/discover/SKILL.md",
        "skills/forget/SKILL.md",
        "skills/learn/SKILL.md",
        "skills/relearn/SKILL.md",
        "skills/scheme/SKILL.md",
        "agents/braind-agent.toml",
    ]
    for rel in codex_rels:
        src = os.path.join(codex_src, rel)
        if not os.path.isfile(src):
            continue
        dst = os.path.join(codex_home, rel)
        anc = ancestor_problem(dst, codex_home)
        if anc:
            conflicts.append(anc)
            continue
        if not os.path.lexists(dst):
            continue
        if os.path.isdir(dst) and not os.path.islink(dst):
            conflicts.append(f"{dst} (directory at file destination)")
            continue
        if os.path.islink(dst) or not os.path.isfile(dst):
            if not replace:
                conflicts.append(f"{dst} (non-regular file or symlink)")
            continue
        cur_sha = sha(dst)
        src_sha = sha(src)
        if cur_sha == src_sha or codex_manifest.get(rel) == cur_sha:
            continue
        if not replace:
            conflicts.append(f"{dst} (unmanaged or locally edited)")
if conflicts:
    print("install: refusing to overwrite unmanaged or edited client files (rerun with --replace to back up and replace):", file=sys.stderr)
    for c in conflicts[:10]:
        print(f"  {c}", file=sys.stderr)
    if len(conflicts) > 10:
        print(f"  ... and {len(conflicts) - 10} more", file=sys.stderr)
    raise SystemExit(1)
' "$CLIENT_DIGESTS" "$replace_flag" "$backup_flag" "$REPO_ROOT" "$check_codex" "$CODEX_HOME_EFF"
}

record_client_digests() {
  client_file_pairs | python3 -c '
import hashlib, json, os, sys, tempfile
digests_path = sys.argv[1]
def sha(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()
digests = {}
if os.path.isfile(digests_path) and not os.path.islink(digests_path):
    try:
        loaded = json.load(open(digests_path, "r", encoding="utf-8"))
        if isinstance(loaded, dict):
            digests = {k: v for k, v in loaded.items() if isinstance(k, str) and isinstance(v, str)}
    except Exception:
        pass
for raw in sys.stdin:
    raw = raw.rstrip("\n")
    if not raw:
        continue
    _src, dst, _stop = raw.split("\t", 2)
    if os.path.isfile(dst) and not os.path.islink(dst):
        digests[dst] = sha(dst)
parent = os.path.dirname(digests_path)
os.makedirs(parent, exist_ok=True)
fd, tmp = tempfile.mkstemp(dir=parent, prefix=".client-digests-", suffix=".tmp")
try:
    with os.fdopen(fd, "w", encoding="utf-8") as f:
        json.dump(digests, f, indent=2, sort_keys=True)
        f.write("\n")
        f.flush()
        os.fsync(f.fileno())
    os.replace(tmp, digests_path)
except BaseException:
    try:
        os.unlink(tmp)
    except OSError:
        pass
    raise
' "$CLIENT_DIGESTS"
}

detect_mcp_harnesses() { # prints comma-separated subset of claude,codex,agy,pi
  local list="" h
  if [ -x "$REPO_ROOT/clients/review/install.sh" ]; then
    list="$("$REPO_ROOT/clients/review/install.sh" --print-harnesses 2>/dev/null || true)"
  else
    [ -d "$HOME/.claude" ] && list="${list:+$list,}claude"
    [ -d "$HOME/.codex" ] && list="${list:+$list,}codex"
    [ -d "$HOME/.gemini" ] && list="${list:+$list,}agy"
    [ -d "$HOME/.pi" ] && list="${list:+$list,}pi"
  fi
  for h in claude codex agy pi; do
    case ",$list," in (*",$h,"*) continue ;; esac
    case "$h" in
      claude)
        if [ -f "$HOME/.claude.json" ] || { [ "$REAL_USER_SESSION" = 1 ] && command -v claude >/dev/null 2>&1; }; then
          list="${list:+$list,}claude"
        fi ;;
      codex)
        if [ -f "$CODEX_HOME_EFF/config.toml" ] || { [ "$REAL_USER_SESSION" = 1 ] && command -v codex >/dev/null 2>&1; }; then
          list="${list:+$list,}codex"
        fi ;;
      agy)
        if [ -f "$AGY_CONFIG_DIR_EFF/mcp_config.json" ] || { [ "$REAL_USER_SESSION" = 1 ] && command -v agy >/dev/null 2>&1; }; then
          list="${list:+$list,}agy"
        fi ;;
      pi)
        # At detect time (before the AGENTS step) the agent dir exists
        # only if pi itself ran; registration still requires the CLI.
        if [ -f "$PI_AGENT_DIR_EFF/mcp.json" ] || [ -d "$PI_AGENT_DIR_EFF" ] || { [ "$REAL_USER_SESSION" = 1 ] && command -v pi >/dev/null 2>&1; }; then
          list="${list:+$list,}pi"
        fi ;;
    esac
  done
  printf '%s\n' "$list"
}

# --- refuse to clobber what this installer did not create ---------------
if [ -e "$BIN/$NAME" ] && [ ! -e "$BIN_MARKER" ] && [ "$REPLACE" = 0 ]; then
  die "$BIN/$NAME exists and was not installed by this script (another braind?). Pick another --name, or pass --replace."
fi
STANDALONE_MCP_INSTALL=0
if [ "$CLIENT_ONLY" = 0 ] && [ "$NAME" = braind ]; then
  STANDALONE_MCP_INSTALL=1
  if [ -e "$DECIDE_BIN" ] && [ ! -e "$DECIDE_MARKER" ] && [ "$REPLACE" = 0 ]; then
    die "$DECIDE_BIN exists and was not installed by this script. Pass --replace to replace it."
  fi
  if [ -e "$PROVE_RS_BIN" ] && [ ! -e "$PROVE_RS_MARKER" ] && [ "$REPLACE" = 0 ]; then
    die "$PROVE_RS_BIN exists and was not installed by this script. Pass --replace to replace it."
  fi
fi
if [ "$ARTIFACTS" = auto ]; then ARTIFACTS="$STANDALONE_MCP_INSTALL"; fi
if [ "$ARTIFACTS" = 1 ]; then
  [ "$STANDALONE_MCP_INSTALL" = 1 ] || die "--artifacts requires a standard host install"
  if [ -e "$ARTIFACTS_BIN" ] && [ ! -e "$ARTIFACTS_MARKER" ] && [ "$REPLACE" = 0 ]; then
    die "$ARTIFACTS_BIN already exists outside this installation. Use --no-artifacts or --replace."
  fi
  if [ -e "$ARTIFACTS_UNIT" ] && ! grep -qF "$MARKER" "$ARTIFACTS_UNIT" && [ "$REPLACE" = 0 ]; then
    die "Unmanaged $ARTIFACTS_UNIT. Use --no-artifacts or --replace."
  fi
  if [ -n "$ARTIFACTS_HOST" ]; then
    [[ "$ARTIFACTS_HOST" =~ ^([a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z]([a-z0-9-]{0,61}[a-z0-9])?$ ]] || die "Specify a lowercase DNS name, without a scheme or port."
    if [ -e "$HOME_DIR/artifacts.json" ]; then
      grep -Fq "\"https://$ARTIFACTS_HOST\"" "$HOME_DIR/artifacts.json" ||
        die "Existing artifacts.json selects another origin. Edit that host's configuration first."
    fi
  fi
  if [ "$FERRON" = 1 ]; then
    [ -n "$ARTIFACTS_HOST" ] || die "--ferron requires --artifacts-host <dns-name>"
    [ ! -e "$HOME_DIR/artifacts.json" ] || grep -Eq '"port"[[:space:]]*:[[:space:]]*18781[[:space:]]*[,}]' "$HOME_DIR/artifacts.json" ||
      die "--ferron generates a site for port 18781. Supply a custom proxy route for a custom port."
  fi
  if [ ! -e "$HOME_DIR/artifacts.json" ]; then
    [ "$PORT" != 18781 ] || die "Port 18781 is reserved for Artifacts. Change --port or use --no-artifacts."
    [ "$GRPC_PORT" != 18781 ] || die "Port 18781 is reserved for Artifacts. Change --grpc-port or use --no-artifacts."
    if [ "$START_RUN" = 1 ] && command -v ss >/dev/null && ss -ltn 'sport = :18781' 2>/dev/null | grep -q LISTEN; then
      die "Artifacts port 18781 is already in use. Set a free port in artifacts.json or use --no-artifacts."
    fi
  fi
elif [ "$FERRON" = 1 ] || [ -n "$ARTIFACTS_HOST" ]; then
  die "Artifact host configuration requires the artifact service"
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
  if [ "$GRPC_SOURCE" != off ] && command -v ss >/dev/null \
     && ss -ltn "sport = :$GRPC_PORT" 2>/dev/null | grep -q LISTEN \
     && [ "$OURS_ACTIVE" = 0 ] && [ "$REPLACE" = 0 ]; then
    grpc_fix="Pick another --grpc-port"
    [ "$GRPC_SOURCE" = new ] || grpc_fix="Set a free [grpc] port in $HOME_DIR/config.toml"
    die "gRPC port $GRPC_PORT is in use by another process. $grpc_fix, or pass --replace."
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
  grpc_plan="grpc port $GRPC_PORT"
  [ "$GRPC_SOURCE" != off ] || grpc_plan="grpc off"
  say "plan: $NAME → $BIN/$NAME, home $HOME_DIR, port $PORT, $grpc_plan, features $FEATURES"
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
MCP_HARNESSES=
MUSE_BRAINS_CMD=("$BIN/$NAME" shim --harness muse)
LEAN4_CLIS_OK=1
MISSING_LEAN_CLIS=""
for _cli in codex agy claude muse; do
  command -v "$_cli" >/dev/null 2>&1 || { LEAN4_CLIS_OK=0; MISSING_LEAN_CLIS="${MISSING_LEAN_CLIS:+$MISSING_LEAN_CLIS }$_cli"; }
done
LEAN4_WILL_INSTALL=0
if [ "$LEAN4_RUN" = 1 ] && [ -f "$REPO_ROOT/clients/lean4/Cargo.toml" ]; then
  if [ "$LEAN4_CLIS_OK" = 1 ]; then
    LEAN4_WILL_INSTALL=1
  elif [ "$LEAN4" = 1 ]; then
    die "lean4 setup requires all four CLIs on PATH (missing: $MISSING_LEAN_CLIS); rerun with --no-lean4 to skip"
  fi
fi
LEAN4_WILL_REGISTER=0
if [ "$MCP_REGISTER" = 1 ] && [ "$NAME" = braind ] && { [ -x "$LEAN_BEAM_BIN" ] || [ "$LEAN4_WILL_INSTALL" = 1 ]; }; then
  LEAN4_WILL_REGISTER=1
fi
if [ "$MCP_REGISTER" = 1 ] && [ "$DRY" = 0 ] && command -v muse >/dev/null && [ "$REPLACE" = 0 ]; then
  # Anything but a proven absent/same stops the run here: `different` is
  # a known conflict, `unknown` (query or parse failure) might hide one.
  case "$(MUSE_SETTINGS_EFF="$MUSE_SETTINGS_EFF" muse_state "$MUSE_BRAINS_NAME" BRAIND_HOME "$HOME_DIR" "${MUSE_BRAINS_CMD[@]}")" in
    absent|same|legacy) ;;
    different) die "muse: an MCP server named $MUSE_BRAINS_NAME already exists with a different command or BRAIND_HOME. Rerun with --replace to replace it." ;;
    *) die "muse: cannot determine whether an MCP server named $MUSE_BRAINS_NAME is already registered (the muse query failed or its output did not parse); nothing has been changed yet. Fix the muse CLI, or rerun with --replace to replace any such entry." ;;
  esac
  if [ "$STANDALONE_MCP_INSTALL" = 1 ]; then
    case "$(MUSE_SETTINGS_EFF="$MUSE_SETTINGS_EFF" muse_state braind-decide BRAIND_HOME "$HOME_DIR" "$DECIDE_BIN")" in
      absent|same) ;;
      different) die "muse: an MCP server named braind-decide already exists with a different command or BRAIND_HOME. Rerun with --replace to replace it." ;;
      *) die "muse: cannot determine whether an MCP server named braind-decide is already registered; nothing has been changed yet. Fix the muse CLI, or rerun with --replace." ;;
    esac
    if [ "$ARTIFACTS" = 1 ]; then
      case "$(MUSE_SETTINGS_EFF="$MUSE_SETTINGS_EFF" muse_state braind-artifacts BRAIND_HOME "$HOME_DIR" "$ARTIFACTS_BIN")" in
        absent|same) ;;
        *) die "muse: cannot safely register braind-artifacts. Check the entry or use --replace." ;;
      esac
    fi
    case "$(MUSE_SETTINGS_EFF="$MUSE_SETTINGS_EFF" muse_state braind-prove-rs BRAIND_HOME "$HOME_DIR" "$PROVE_RS_BIN")" in
      absent|same) ;;
      different) die "muse: an MCP server named braind-prove-rs already exists with a different command or BRAIND_HOME. Rerun with --replace to replace it." ;;
      *) die "muse: cannot determine whether an MCP server named braind-prove-rs is already registered; nothing has been changed yet. Fix the muse CLI, or rerun with --replace." ;;
    esac
  fi
  if [ "$LEAN4_WILL_REGISTER" = 1 ]; then
    case "$(muse_state lean4 "" "" "$LEAN_BEAM_BIN")" in
      absent|same) ;;
      different) die "muse: an MCP server named lean4 already exists with a different command. Rerun with --replace to replace it." ;;
      *) die "muse: cannot determine whether an MCP server named lean4 is already registered (the muse query failed or its output did not parse); nothing has been changed yet. Fix the muse CLI, or rerun with --replace to replace any such entry." ;;
    esac
  fi
  if command -v uvx >/dev/null; then
    case "$(muse_state serena "" "" uvx --from git+https://github.com/oraios/serena serena start-mcp-server)" in
      absent|same) ;;
      different) die "muse: an MCP server named serena already exists with a different command. Rerun with --replace to replace it." ;;
      *) die "muse: cannot determine whether an MCP server named serena is already registered (the muse query failed or its output did not parse); nothing has been changed yet. Fix the muse CLI, or rerun with --replace to replace any such entry." ;;
    esac
  fi
fi
if [ "$SKILLS_RUN" = 1 ] && [ "$DRY" = 0 ]; then
  if [ "$START_RUN" = 0 ] && [ "$CLIENT_SKILLS" = 1 ] && command -v codex >/dev/null; then
    curl -fsS "http://127.0.0.1:$PORT/healthz" >/dev/null 2>&1 \
      || die "codex skill install requires a running daemon at http://127.0.0.1:$PORT (drop --no-start, or pass --no-skills)"
  fi
  check_client_file_conflicts "$REPLACE" 0 || exit 1
  if [ "$LEAN4_WILL_INSTALL" = 1 ]; then
    _lean_target="$HOME/.local/share/braind/lean4/skill"
    _hub_skill="$HOME/.agents/skills/lean4"
    for _pair in \
      "$_hub_skill:$_lean_target" \
      "$CODEX_HOME_EFF/skills/lean4:$_hub_skill" \
      "$AGY_SKILLS_DIR_EFF/lean4:$_hub_skill" \
      "$HOME/.claude/skills/lean4:$_hub_skill" \
      "$MUSE_SKILLS_DIR_EFF/lean4:$_hub_skill"; do
      _lp="${_pair%%:*}"; _lt="${_pair#*:}"
      if [ -d "$_lp" ] && [ ! -L "$_lp" ]; then
        die "refusing to replace directory at lean4 skill path $_lp; move it aside or rerun with --no-skills"
      fi
      if [ "$REPLACE" = 0 ] && { [ -e "$_lp" ] || [ -L "$_lp" ]; }; then
        if [ ! -L "$_lp" ] || [ "$(readlink "$_lp")" != "$_lt" ]; then
          die "unmanaged lean4 skill at $_lp (expected symlink -> $_lt); resolve it, pass --replace, or rerun with --no-skills"
        fi
      fi
    done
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
# Snapshot non-Muse MCP harnesses BEFORE AGENTS.md creates any harness dirs,
# and preflight their MCP configs before anything is written or built.
if [ "$MCP_REGISTER" = 1 ]; then
  MCP_HARNESSES="$(detect_mcp_harnesses)"
  if [ "$DRY" = 0 ] && [ "$REPLACE" = 0 ] && [ -n "$MCP_HARNESSES" ]; then
    IFS=',' read -r -a _mcp_list <<<"$MCP_HARNESSES"
    for _h in "${_mcp_list[@]}"; do
      [ -n "$_h" ] || continue
      command -v "$_h" >/dev/null || continue
      _cfg="$(harness_config_path "$_h")"
      case "$(harness_mcp_state "$_h" "$_cfg" "$MUSE_BRAINS_NAME" "$BIN/$NAME" "$HOME_DIR" brains "$CLIENT_ONLY")" in
        absent|same) ;;
        different) release_agents_lock; die "$_h: an MCP server named $MUSE_BRAINS_NAME already exists in $_cfg with a different command/config. Rerun with --replace to replace it." ;;
        *) release_agents_lock; die "$_h: cannot parse MCP config at $_cfg; nothing has been changed yet." ;;
      esac
      if [ "$STANDALONE_MCP_INSTALL" = 1 ]; then
        case "$(harness_mcp_state "$_h" "$_cfg" braind-decide "$DECIDE_BIN" "$HOME_DIR" decide "$CLIENT_ONLY")" in
          absent|same) ;;
          different) release_agents_lock; die "$_h: an MCP server named braind-decide already exists in $_cfg with a different command/config. Rerun with --replace to replace it." ;;
          *) release_agents_lock; die "$_h: cannot parse MCP config at $_cfg; nothing has been changed yet." ;;
        esac
        if [ "$ARTIFACTS" = 1 ]; then
          case "$(harness_mcp_state "$_h" "$_cfg" braind-artifacts "$ARTIFACTS_BIN" "$HOME_DIR" artifacts "$CLIENT_ONLY")" in
            absent|same) ;;
            *) release_agents_lock; die "$_h: cannot safely register braind-artifacts in $_cfg. Check the entry or use --replace." ;;
          esac
        fi
        case "$(harness_mcp_state "$_h" "$_cfg" braind-prove-rs "$PROVE_RS_BIN" "$HOME_DIR" prove-rs "$CLIENT_ONLY")" in
          absent|same) ;;
          different) release_agents_lock; die "$_h: an MCP server named braind-prove-rs already exists in $_cfg with a different command/config. Rerun with --replace to replace it." ;;
          *) release_agents_lock; die "$_h: cannot parse MCP config at $_cfg; nothing has been changed yet." ;;
        esac
      fi
      if [ "$LEAN4_WILL_REGISTER" = 1 ]; then
        case "$(harness_mcp_state "$_h" "$_cfg" lean4 "$LEAN_BEAM_BIN" "" lean4 "$CLIENT_ONLY")" in
          absent|same) ;;
          different) release_agents_lock; die "$_h: an MCP server named lean4 already exists in $_cfg with a different command/config. Rerun with --replace to replace it." ;;
          *) release_agents_lock; die "$_h: cannot parse MCP config at $_cfg; nothing has been changed yet." ;;
        esac
      fi
    done
  fi
fi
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
if [ "$STANDALONE_MCP_INSTALL" = 1 ]; then
  extra_packages=(-p braind-decide-mcp -p braind-prove-rs-mcp)
  if [ "$ARTIFACTS" = 1 ]; then extra_packages+=(-p braind-artifacts-mcp); fi
  run cargo build --release --manifest-path "$REPO_ROOT/Cargo.toml" -p braind --features "$FEATURES" "${extra_packages[@]}"
else
  run cargo build --release --manifest-path "$REPO_ROOT/Cargo.toml" -p braind --features "$FEATURES"
fi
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
  if [ "$STANDALONE_MCP_INSTALL" = 1 ]; then
    run install -m755 "$TARGET_DIR/release/braind-decide" "$DECIDE_BIN"
    run install -m755 "$TARGET_DIR/release/braind-prove-rs" "$PROVE_RS_BIN"
    if [ "$ARTIFACTS" = 1 ]; then
      run install -m755 "$TARGET_DIR/release/braind-artifacts" "$ARTIFACTS_BIN"
    fi
  fi
  if [ "$DRY" = 0 ]; then
    git -C "$REPO_ROOT" rev-parse HEAD >"$BIN_MARKER" 2>/dev/null || date -u >"$BIN_MARKER"
    cp "$BIN_MARKER" "$HELPER_MARKER"
    if [ "$STANDALONE_MCP_INSTALL" = 1 ]; then
      cp "$BIN_MARKER" "$DECIDE_MARKER"
      cp "$BIN_MARKER" "$PROVE_RS_MARKER"
      if [ "$ARTIFACTS" = 1 ]; then cp "$BIN_MARKER" "$ARTIFACTS_MARKER"; fi
      say "installed $BIN/$NAME, $HELPER, $DECIDE_BIN, and $PROVE_RS_BIN"
    else
      say "installed $BIN/$NAME and $HELPER"
    fi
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
      echo "  would write $HOME_DIR/config.toml (port $PORT, grpc port $GRPC_PORT${DEVICE_LINE:+, $DEVICE_LINE})"
    else
      cat >"$HOME_DIR/config.toml" <<CFG
[daemon]
bind = "127.0.0.1"
port = $PORT

[grpc]
port = $GRPC_PORT

[model]
$DEVICE_LINE
CFG
      say "wrote $HOME_DIR/config.toml"
    fi
  fi
else
  say "keeping existing $HOME_DIR/config.toml"
fi
if [ "$STANDALONE_MCP_INSTALL" = 1 ]; then
  if [ ! -f "$HOME_DIR/prove-rs.toml" ]; then
    if [ "$DRY" = 1 ]; then
      echo "  would write $HOME_DIR/prove-rs.toml (trusted_repo_roots = [])"
    else
      (
        umask 077
        cat >"$HOME_DIR/prove-rs.toml" <<PROVE_CFG
# Fail-closed repository allowlist for braind-prove-rs and braind verify replay/freshness.
# Add absolute repo root paths to allow local Cargo/Charon/Aeneas/Kani/Lean execution.
trusted_repo_roots = []
PROVE_CFG
      )
      say "wrote $HOME_DIR/prove-rs.toml (trusted_repo_roots = [])"
    fi
  else
    say "keeping existing $HOME_DIR/prove-rs.toml"
  fi
fi

if [ "$ARTIFACTS" = 1 ]; then
  # shellcheck source=crates/braind-artifacts-mcp/install-host.sh
  source "$REPO_ROOT/crates/braind-artifacts-mcp/install-host.sh"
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

if [ "$START_RUN" = 1 ]; then
  run systemctl --user daemon-reload
  run systemctl --user enable "$NAME.service"
  run systemctl --user restart "$NAME.service"
  if [ "$ARTIFACTS" = 1 ]; then
    run systemctl --user enable braind-artifacts.service
    run systemctl --user restart braind-artifacts.service
  fi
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

if [ "$SEED_RUN" = 1 ]; then
  # Evidence paths are recorded relative to where the import runs: the repo.
  # Pin to HTTP so an inherited BRAIND_GRPC_URL or [grpc] remote never redirects
  # installer-owned local seeding to another daemon.
  (cd "$REPO_ROOT" && run env -u BRAIND_GRPC_URL BRAIND_HOME="$HOME_DIR" "$BIN/$NAME" corpus import seeds/braind \
    --transport http --brain skills/braind --create \
    --description "how to use braind: the procedures behind the eleven skills")
  (cd "$REPO_ROOT" && run env -u BRAIND_GRPC_URL BRAIND_HOME="$HOME_DIR" "$BIN/$NAME" corpus import seeds/review \
    --transport http --brain skills/review --create \
    --description "how to request and handle independent reviews by other models (codex, claude, gemini, muse)")
  (cd "$REPO_ROOT" && run env -u BRAIND_GRPC_URL BRAIND_HOME="$HOME_DIR" "$BIN/$NAME" corpus import personas \
    --transport http --brain personas --create \
    --description "agent roles: mandate, constraints and focus for each persona")
fi

# --- Lean 4 / Charon / Aeneas / lean-beam-mcp (default-on for real user session) ---
if [ "$LEAN4_RUN" = 1 ] && [ -f "$REPO_ROOT/clients/lean4/Cargo.toml" ]; then
  if [ "$LEAN4_CLIS_OK" = 0 ]; then
    say "lean4: skipping automatic setup (missing CLI(s): $MISSING_LEAN_CLIS); run ./install.sh --lean4 once installed"
  else
    lean_child_args=(--install --no-mcp)
    [ "$SKILLS_RUN" = 0 ] && lean_child_args+=(--no-skills)
    [ "$REPLACE" = 1 ] && lean_child_args+=(--replace)
    if [ "$DRY" = 1 ]; then
      echo "  would run: clients/lean4 ${lean_child_args[*]}"
    else
      say "checking/installing Lean 4.36, Charon, Aeneas, and lean-beam-mcp"
      (
        lean_build="$(mktemp -d "${TMPDIR:-/var/tmp}/braind-lean4.XXXXXXXX")"
        trap 'rm -rf -- "$lean_build"' EXIT
        export PATH="$HOME/.local/bin:$PATH" TMPDIR="$lean_build"
        CARGO_PROFILE_DEV_DEBUG=0 CARGO_TARGET_DIR="$lean_build" \
          cargo run --quiet --locked --manifest-path "$REPO_ROOT/clients/lean4/Cargo.toml" -- "${lean_child_args[@]}"
      )
    fi
  fi
fi

# (The --agents reviewer links were published above, inside the
# serialized AGENTS section, not here.)

# --- MCP registration across Muse, Claude Code, Codex, agy, and pi ---------
# Default-on (opt out with --no-mcp). Every harness registers
# `shim --harness <h>`, so each session is a registered bus agent. Default
# daemon registers as `brains` (side-by-side `--name` registers under its own
# name). `lean4` is registered whenever `lean-beam-mcp` exists (or in dry-run
# when Lean 4 setup is planned).
REGISTERED_HARNESSES=""
if [ "$MCP_REGISTER" = 1 ]; then
  if command -v muse >/dev/null; then
    MUSE_SETTINGS_EFF="$MUSE_SETTINGS_EFF" register_muse "$MUSE_BRAINS_NAME" "BRAIND_HOME=$HOME_DIR" "${MUSE_BRAINS_CMD[@]}"
    if [ "$STANDALONE_MCP_INSTALL" = 1 ]; then
      MUSE_SETTINGS_EFF="$MUSE_SETTINGS_EFF" register_muse braind-decide "BRAIND_HOME=$HOME_DIR" "$DECIDE_BIN"
      MUSE_SETTINGS_EFF="$MUSE_SETTINGS_EFF" register_muse braind-prove-rs "BRAIND_HOME=$HOME_DIR" "$PROVE_RS_BIN"
      if [ "$ARTIFACTS" = 1 ]; then
        MUSE_SETTINGS_EFF="$MUSE_SETTINGS_EFF" register_muse braind-artifacts "BRAIND_HOME=$HOME_DIR" "$ARTIFACTS_BIN"
      fi
    fi
    if [ "$LEAN4_WILL_REGISTER" = 1 ] && { [ -x "$LEAN_BEAM_BIN" ] || [ "$DRY" = 1 ]; }; then
      register_muse lean4 "" "$LEAN_BEAM_BIN"
    fi
    if command -v uvx >/dev/null; then
      register_muse serena "" uvx --from git+https://github.com/oraios/serena serena start-mcp-server
    else
      say "muse: uvx not found — skipping the serena MCP registration"
    fi
    REGISTERED_HARNESSES="${REGISTERED_HARNESSES:+$REGISTERED_HARNESSES,}muse"
  else
    say "muse: CLI not found — skipping Muse registration"
  fi
  if [ -n "$MCP_HARNESSES" ]; then
    IFS=',' read -r -a _mcp_list <<<"$MCP_HARNESSES"
    for _h in "${_mcp_list[@]}"; do
      [ -n "$_h" ] || continue
      if ! command -v "$_h" >/dev/null; then
        say "$_h: CLI not found — skipping $_h MCP registration"
        continue
      fi
      register_harness "$_h" "$MUSE_BRAINS_NAME" brains "$BIN/$NAME" "$HOME_DIR" shim --harness "$_h"
      if [ "$STANDALONE_MCP_INSTALL" = 1 ]; then
        register_harness "$_h" braind-decide decide "$DECIDE_BIN" "$HOME_DIR"
        register_harness "$_h" braind-prove-rs prove-rs "$PROVE_RS_BIN" "$HOME_DIR"
        if [ "$ARTIFACTS" = 1 ]; then
          register_harness "$_h" braind-artifacts artifacts "$ARTIFACTS_BIN" "$HOME_DIR"
        fi
      fi
      if [ "$LEAN4_WILL_REGISTER" = 1 ] && { [ -x "$LEAN_BEAM_BIN" ] || [ "$DRY" = 1 ]; }; then
        register_harness "$_h" lean4 lean4 "$LEAN_BEAM_BIN" ""
      fi
      REGISTERED_HARNESSES="${REGISTERED_HARNESSES:+$REGISTERED_HARNESSES,}$_h"
    done
  fi
fi

# --- Client skills & agent definitions (default-on for real user session) ---
if [ "$SKILLS_RUN" = 1 ]; then
  if [ "$DRY" = 0 ] && [ "$REPLACE" = 1 ]; then
    check_client_file_conflicts 1 1 || exit 1
  fi
  if [ -x "$REPO_ROOT/clients/agy/install.sh" ]; then
    if [ "$DRY" = 1 ]; then
      AGY_CONFIG_DIR="$AGY_CONFIG_DIR_EFF" AGY_SKILLS_DIR="$AGY_SKILLS_DIR_EFF" "$REPO_ROOT/clients/agy/install.sh" --dry-run
    else
      AGY_CONFIG_DIR="$AGY_CONFIG_DIR_EFF" AGY_SKILLS_DIR="$AGY_SKILLS_DIR_EFF" "$REPO_ROOT/clients/agy/install.sh"
    fi
  fi
  if command -v codex >/dev/null; then
    if [ "$DRY" = 1 ] || curl -fsS "http://127.0.0.1:$PORT/healthz" >/dev/null 2>&1; then
      run env BRAIND_HOME="$HOME_DIR" "$BIN/$NAME" install ops-init
      codex_args=(install codex)
      [ "$REPLACE" = 1 ] && codex_args+=(--force)
      run env BRAIND_HOME="$HOME_DIR" "$BIN/$NAME" "${codex_args[@]}"
    elif [ "$CLIENT_SKILLS" = 1 ]; then
      die "codex skill install requires a running daemon at http://127.0.0.1:$PORT (drop --no-start, or pass --no-skills)"
    else
      say "codex: daemon not running at http://127.0.0.1:$PORT — skipping recorded codex install (start daemon and run: BRAIND_HOME=$HOME_DIR $BIN/$NAME install ops-init && BRAIND_HOME=$HOME_DIR $BIN/$NAME install codex)"
    fi
  fi
  if [ -x "$REPO_ROOT/clients/muse/install.sh" ] && command -v muse >/dev/null; then
    if [ "$DRY" = 1 ]; then "$REPO_ROOT/clients/muse/install.sh" --dry-run; else "$REPO_ROOT/clients/muse/install.sh"; fi
  fi
  if [ -x "$REPO_ROOT/clients/pi/install.sh" ] && command -v pi >/dev/null; then
    if [ "$DRY" = 1 ]; then "$REPO_ROOT/clients/pi/install.sh" --dry-run; else "$REPO_ROOT/clients/pi/install.sh"; fi
  fi
  if [ -f "$REPO_ROOT/clients/claude-code/agents/braind-agent.md" ]; then
    run mkdir -p "$HOME/.claude/agents"
    run install -m644 "$REPO_ROOT/clients/claude-code/agents/braind-agent.md" "$HOME/.claude/agents/braind-agent.md"
  fi
  if [ "$DRY" = 0 ]; then
    record_client_digests
  fi
else
  command -v muse >/dev/null && say "muse: install the Muse skills with clients/muse/install.sh (rerun it after pulling skill changes)"
fi

if [ "$CLIENT_ONLY" = 1 ]; then
  if [ ! -f "$HOME_DIR/token" ]; then
    say "NEXT STEP: copy the bearer token from your central braind server (0600):"
    echo "  scp <server>:~/.braind/token $HOME_DIR/token && chmod 600 $HOME_DIR/token"
  fi
  if [ "$MCP_REGISTER" = 0 ] || [ -z "$REGISTERED_HARNESSES" ]; then
    say "register MCP clients against remote gRPC ($REMOTE_URL) via braind shim:"
    H=$(printf %q "BRAIND_HOME=$HOME_DIR") B=$(printf %q "$BIN/$NAME")
    echo "  claude mcp add -s user brains -e $H -- $B shim --harness claude"
    echo "  codex mcp add brains --env $H -- $B shim --harness codex"
    echo "  agy mcp add --env $H brains -- $B shim --harness agy"
    echo "  muse mcp add brains --user -e $H -- $B shim --harness muse"
    echo "  pi mcp add brains --env $H -- $B shim --harness pi"
  fi
else
  if [ -n "$REGISTERED_HARNESSES" ]; then
    say "MCP registration checked for: $REGISTERED_HARNESSES"
  fi
  _missing_hints=0
  for _h in claude codex agy pi; do
    case ",$REGISTERED_HARNESSES," in (*",$_h,"*) continue ;; esac
    _missing_hints=1
  done
  if [ "$_missing_hints" = 1 ]; then
    H=$(printf %q "BRAIND_HOME=$HOME_DIR") B=$(printf %q "$BIN/$NAME")
    say "manual MCP registration hints for harnesses not auto-registered:"
    case ",$REGISTERED_HARNESSES," in (*",claude,"*) ;; (*) echo "  claude mcp add -s user $MUSE_BRAINS_NAME -e $H -- $B shim --harness claude" ;; esac
    case ",$REGISTERED_HARNESSES," in (*",codex,"*) ;; (*) echo "  codex mcp add $MUSE_BRAINS_NAME --env $H -- $B shim --harness codex" ;; esac
    case ",$REGISTERED_HARNESSES," in (*",agy,"*) ;; (*) echo "  agy mcp add --env $H $MUSE_BRAINS_NAME -- $B shim --harness agy" ;; esac
    case ",$REGISTERED_HARNESSES," in (*",pi,"*) ;; (*) echo "  pi mcp add $MUSE_BRAINS_NAME --env $H -- $B shim --harness pi" ;; esac
  fi
fi
