#!/usr/bin/env bash
# trial-session.sh — one Claude Code session against a side-by-side v1
# daemon, with this checkout's plugin loaded and no permission prompts for
# the braind tools. Nothing is written to ~/.claude: every setting is a
# flag of this one session.
#
#   clients/claude-code/scripts/trial-session.sh <v1 home> [claude args...]
#   e.g. trial-session.sh ~/.braind-v1
#
# - The daemon (port from <home>/config.toml) is registered for the session
#   as `brains` (--mcp-config), so its tools are mcp__brains__* — the names
#   the skills pre-approve. The session's entry shadows a user-scope
#   `brains` (e.g. a v0 daemon), so no call reaches it (observed on Claude
#   Code 2.1.296; add --strict-mcp-config to drop every other MCP server).
# - The plugin loads from this checkout (--plugin-dir): the /braind:* skills.
# - `braind-agent` is defined from the plugin's agents/braind-agent.md
#   (--agents outranks a user-scope copy, e.g. the v0 one).
# - The braind tools are allowed (--settings): `brains`, plus any
#   user-scope registration of the same endpoint.
set -euo pipefail

PLUGIN_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
if [[ $# -lt 1 || "$1" == -* ]]; then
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
[[ -r "$HOME_DIR/token" ]] || { echo "trial-session: no token in $HOME_DIR (is the daemon installed?)" >&2; exit 2; }

out=$(python3 - "$HOME_DIR" "$PLUGIN_ROOT" <<'PY'
import json, os, shlex, sys, tomllib

home, root = sys.argv[1:]
port = 27246
try:
    with open(os.path.join(home, "config.toml"), "rb") as f:
        port = tomllib.load(f).get("daemon", {}).get("port", port)
except FileNotFoundError:
    pass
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
try:
    with open(os.path.expanduser("~/.claude.json")) as f:
        user = json.load(f).get("mcpServers", {})
    names |= {n for n, s in user.items() if isinstance(s, dict) and s.get("url") == url}
except (OSError, ValueError):
    pass
settings = {"permissions": {"allow": sorted(f"mcp__{n}" for n in names)}}

for v in (url, json.dumps(mcp), json.dumps(agents), json.dumps(settings)):
    print(v)
PY
)
mapfile -t A <<<"$out"
url="${A[0]}"
curl -fsS -o /dev/null "${url%/mcp}/healthz" \
    || { echo "trial-session: no daemon answering at ${url%/mcp} — is its unit running?" >&2; exit 1; }

BRAIND_URL="$url" BRAIND_HOME="$HOME_DIR" exec claude \
    --mcp-config "${A[1]}" \
    --plugin-dir "$PLUGIN_ROOT" \
    --agents "${A[2]}" \
    --settings "${A[3]}" \
    "$@"
