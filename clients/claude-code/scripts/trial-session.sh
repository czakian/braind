#!/usr/bin/env bash
# trial-session.sh — one Claude Code session against a side-by-side v1
# daemon, with this checkout's plugin loaded and no permission prompts for
# the braind tools. Nothing is written to ~/.claude: every setting is a
# flag of this one session.
#
#   clients/claude-code/scripts/trial-session.sh [--transport auto|shim|http] [--bin <braind>] <v1 home> [claude args...]
#   e.g. trial-session.sh ~/.braind-v1
#
# - The daemon is registered for the session as `brains` (--mcp-config), so
#   its tools are mcp__brains__* — the names the skills pre-approve. By
#   default (`--transport auto`, or `BRAIND_TRIAL_TRANSPORT`), when `[grpc]`
#   is not disabled in `<home>/config.toml`, the session uses the stdio gRPC
#   shim (`braind shim --harness claude`, probing `[grpc]` bind:port, no
#   token or `/mcp` required). Pass `--transport http` (or `[grpc] enabled =
#   false`) to select the legacy HTTP `/mcp` path through soak. The session's
#   entry shadows a user-scope `brains` (e.g. a v0 daemon), so no call
#   reaches it (observed on Claude Code 2.1.296; add --strict-mcp-config to
#   drop every other MCP server).
# - The plugin loads from this checkout (--plugin-dir): the /braind:* skills.
# - `braind-agent` is defined from the plugin's agents/braind-agent.md
#   (--agents outranks a user-scope copy, e.g. the v0 one).
# - The braind tools are allowed (--settings): `brains`, plus any
#   user-scope registration of the same endpoint.
set -euo pipefail

PLUGIN_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
TRANSPORT="${BRAIND_TRIAL_TRANSPORT:-auto}"
BRAIND_BIN_OPT="${BRAIND_BIN:-}"

while [[ $# -gt 0 ]]; do
    case "$1" in
        --transport)
            [[ $# -ge 2 ]] || { echo "trial-session: --transport needs a value (auto|shim|http)" >&2; exit 2; }
            TRANSPORT="$2"; shift 2 ;;
        --bin)
            [[ $# -ge 2 ]] || { echo "trial-session: --bin needs a path" >&2; exit 2; }
            BRAIND_BIN_OPT="$2"; shift 2 ;;
        -h|--help)
            sed -n '2,20p' "$0" >&2; exit 0 ;;
        --)
            shift; break ;;
        -*)
            echo "trial-session: unknown option $1" >&2
            sed -n '2,8p' "$0" >&2
            exit 2 ;;
        *)
            break ;;
    esac
done

case "$TRANSPORT" in
    auto|shim|http) ;;
    *) echo "trial-session: invalid transport '$TRANSPORT' (expected auto, shim, or http)" >&2; exit 2 ;;
esac

if [[ $# -lt 1 ]]; then
    sed -n '2,8p' "$0" >&2
    exit 2
fi
HOME_DIR="$(realpath -- "$1")" || { echo "trial-session: no home $1" >&2; exit 2; }
shift
for d in "$HOME_DIR"/brains/*/; do
    if [[ -f "${d}store/records.jsonl" ]]; then
        echo "trial-session: $HOME_DIR holds v0 brains — point it at a v1 home" >&2
        exit 2
    fi
done

out=$(python3 - "$HOME_DIR" "$PLUGIN_ROOT" "$TRANSPORT" "$BRAIND_BIN_OPT" <<'PY'
import json, os, shlex, shutil, socket, sys, tomllib

home, root, requested, bin_opt = sys.argv[1:]
cfg = {}
try:
    with open(os.path.join(home, "config.toml"), "rb") as f:
        cfg = tomllib.load(f)
except FileNotFoundError:
    pass

daemon_cfg = cfg.get("daemon", {})
grpc_cfg = cfg.get("grpc", {})
grpc_enabled = grpc_cfg.get("enabled", None)
if requested == "auto":
    mode = "http" if grpc_enabled is False else "shim"
else:
    mode = requested

url = ""
if mode == "shim":
    grpc_bind = grpc_cfg.get("bind", "127.0.0.1")
    grpc_port = grpc_cfg.get("port", 27247)
    if type(grpc_port) is not int or not 0 < grpc_port < 65536:
        sys.exit(f"trial-session: [grpc] port = {grpc_port!r} is not a TCP port")
    braind_bin = bin_opt or shutil.which("braind") or os.path.expanduser("~/.local/bin/braind")
    if not braind_bin or not os.access(braind_bin, os.X_OK):
        sys.exit(
            f"trial-session: braind binary not executable ({braind_bin!r}); "
            "pass --bin <path> or set BRAIND_BIN (or --transport http for legacy /mcp)"
        )
    try:
        with socket.create_connection((grpc_bind, grpc_port), timeout=2.0):
            pass
    except OSError as e:
        sys.exit(
            f"trial-session: no gRPC daemon answering at {grpc_bind}:{grpc_port} ({e}) — "
            "is its unit running? (pass --transport http for legacy /mcp)"
        )
    mcp = {"mcpServers": {"brains": {
        "type": "stdio",
        "command": braind_bin,
        "args": ["shim", "--harness", "claude"],
        "env": {"BRAIND_HOME": home},
    }}}
else:
    token_path = os.path.join(home, "token")
    if not os.access(token_path, os.R_OK):
        sys.exit(f"trial-session: no token in {home} (is the daemon installed?)")
    port = daemon_cfg.get("port", 27246)
    if type(port) is not int or not 0 < port < 65536:
        sys.exit(f"trial-session: [daemon] port = {port!r} is not a TCP port")
    url = f"http://127.0.0.1:{port}/mcp"
    helper = os.path.join(root, "bin", "braind-auth-headers.sh")
    mcp = {"mcpServers": {"brains": {
        "type": "http", "url": url,
        "headersHelper": f"BRAIND_HOME={shlex.quote(home)} {shlex.quote(helper)}",
    }}}

# The agent file's frontmatter is validated as YAML by smoke.sh; its
# description is a double-quoted scalar, which reads as a JSON string.
text = open(os.path.join(root, "agents", "braind-agent.md")).read()
head, body = text[4:].split("\n---\n", 1)
meta = dict(line.split(": ", 1) for line in head.splitlines() if ": " in line)
desc = meta["description"]
agents = {"braind-agent": {
    "description": json.loads(desc) if desc.startswith('"') else desc,
    "prompt": body.strip(),
}}

names = {"brains"}
if url:
    try:
        with open(os.path.expanduser("~/.claude.json")) as f:
            user = json.load(f).get("mcpServers", {})
        names |= {n for n, s in user.items() if isinstance(s, dict) and s.get("url") == url}
    except (OSError, ValueError):
        pass
settings = {"permissions": {"allow": sorted(f"mcp__{n}" for n in names)}}

for v in (mode, url, json.dumps(mcp), json.dumps(agents), json.dumps(settings)):
    print(v)
PY
)
mapfile -t A <<<"$out"
mode="${A[0]}"
url="${A[1]}"
if [[ "$mode" == "http" ]]; then
    curl -fsS -o /dev/null "${url%/mcp}/healthz" \
        || { echo "trial-session: no daemon answering at ${url%/mcp} — is its unit running?" >&2; exit 1; }
    BRAIND_URL="$url" BRAIND_HOME="$HOME_DIR" exec claude \
        --mcp-config "${A[2]}" \
        --plugin-dir "$PLUGIN_ROOT" \
        --agents "${A[3]}" \
        --settings "${A[4]}" \
        "$@"
else
    BRAIND_HOME="$HOME_DIR" exec claude \
        --mcp-config "${A[2]}" \
        --plugin-dir "$PLUGIN_ROOT" \
        --agents "${A[3]}" \
        --settings "${A[4]}" \
        "$@"
fi
