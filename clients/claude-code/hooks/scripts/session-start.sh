#!/usr/bin/env bash
# session-start.sh — fire-and-forget attach_brains on SessionStart; emit additionalContext.
#
# SAFETY CONTRACT: a broken daemon must never break the user's session.
# No set -euo pipefail here — hook scripts must always exit 0.
# Every fallible operation uses "|| true"; the EXIT trap guarantees exit 0.
#
# Static-header limitation (DESIGN §7.4): Claude Code's MCP client sends fixed headers,
# so X-Braind-Session cannot be set per-session from stubs.  This hook calls
# attach_brains directly via JSON-RPC to discover which brains are auto-configured,
# then injects that list into additionalContext so stubs can pass brains/brain args
# explicitly.  See README.md for the full explanation.

trap 'exit 0' EXIT

BRAIND_HOME="${BRAIND_HOME:-${HOME}/.braind}"
# Daemon port: honor config.daemon.port from config.toml; default 27246.
# Match what the daemon's TOML parser accepts and nothing looser: an integer
# (underscores only between digit groups, stripped after capture), followed
# only by whitespace and/or a # comment. `port = 27300 # comment` and
# `port = 27_246` resolve; a partial-numeric value like `27300oops` (which
# the daemon itself refuses) falls back rather than half-parsing.
PORT=$(sed -n 's/^[[:space:]]*port[[:space:]]*=[[:space:]]*\([0-9][0-9]*\(_[0-9][0-9]*\)*\)[[:space:]]*\(#.*\)\{0,1\}$/\1/p' "${BRAIND_HOME}/config.toml" 2>/dev/null | head -1 | tr -d '_' || true)
[[ "$PORT" =~ ^[0-9]+$ ]] || PORT=27246
BRAIND_URL="http://127.0.0.1:${PORT}/mcp"

# Read hook stdin (JSON: session_id, cwd, hook_event_name, …)
INPUT=$(cat 2>/dev/null || true)

# Extract cwd for auto-discovery (§8.2)
CWD=$(printf '%s' "$INPUT" | python3 -c "
import sys, json
try:
    d = json.load(sys.stdin)
    print(d.get('cwd', ''))
except Exception:
    print('')
" 2>/dev/null || true)

# Read bearer token
TOKEN=$(cat "${BRAIND_HOME}/token" 2>/dev/null || true)

# Build the attach_brains JSON-RPC payload using python3 so CWD is properly escaped
PAYLOAD=$(python3 -c "
import json, sys
cwd = sys.argv[1]
args = {'auto': True}
if cwd:
    args['cwd'] = cwd
req = {
    'jsonrpc': '2.0',
    'id': 1,
    'method': 'tools/call',
    'params': {'name': 'attach_brains', 'arguments': args},
}
print(json.dumps(req))
" "$CWD" 2>/dev/null) || PAYLOAD='{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"attach_brains","arguments":{"auto":true}}}'

# Fire attach_brains (--max-time 2: keep SessionStart fast).
# Bearer rides a 0600 curl --config file, not argv (/proc/*/cmdline is
# world-readable) — same pattern as install.sh's mcp_call. If mktemp fails we
# skip the call (empty RESPONSE → the daemon-not-reached context below) rather
# than fall back to leaking the token on argv.
RESPONSE=""
if [[ -n "$TOKEN" ]]; then
    HDR_CFG=$(mktemp 2>/dev/null) || HDR_CFG=""
    if [[ -n "$HDR_CFG" ]]; then
        chmod 600 "$HDR_CFG" 2>/dev/null || true
        printf 'header = "Authorization: Bearer %s"\n' "$TOKEN" > "$HDR_CFG" 2>/dev/null || true
        RESPONSE=$(curl -sf --max-time 2 \
            -X POST "$BRAIND_URL" \
            -H "Content-Type: application/json" \
            --config "$HDR_CFG" \
            -d "$PAYLOAD" 2>/dev/null) || true
        rm -f "$HDR_CFG" 2>/dev/null || true
    fi
fi

# Parse response and build additionalContext.
# Three cases: (a) daemon not reachable (empty response), (b) daemon reachable
# but no brains configured (isError=true), (c) brains attached (isError=false).
CONTEXT=$(python3 -c "
import json, sys

resp_raw = sys.argv[1]
if not resp_raw:
    # Case (a): daemon not reached
    msg = ('braind daemon is not reachable. '
           'Run /brains attach auto once the daemon starts.')
    print(json.dumps({'hookSpecificOutput': {'additionalContext': msg}}))
    sys.exit(0)

try:
    resp = json.loads(resp_raw)
    result = resp.get('result', {})
    is_error = result.get('isError', True)
    content = result.get('content', [{}])
    body_str = content[0].get('text', '{}') if content else '{}'

    if is_error:
        # Case (b): daemon up, but no brains configured yet
        msg = ('braind daemon is reachable. '
               'No brains are configured yet — run /brains to create or attach regions. '
               'Stubs will use the toolbox and personas regions when available.')
    else:
        # Case (c): brains attached successfully
        body = json.loads(body_str) if body_str else {}
        brains = body.get('brains', [])
        blist = ', '.join(brains) if brains else '(none)'
        msg = (
            'braind auto-attached: [' + blist + ']. '
            'IMPORTANT: Claude Code MCP sends static headers — X-Braind-Session is not '
            'set per request. Pass brain/brains args explicitly: '
            'mcp__brains__think(brains=[' + blist + '], ...) and '
            'mcp__brains__learn(brain=\"<write-target>\", ...). '
            'Search the personas region for the default role: '
            'mcp__brains__think(query=\"default persona\", filter={\"kind\":\"persona\"}, brains=[\"personas\"]).'
        )
except Exception:
    msg = ('braind daemon response could not be parsed. '
           'Run /brains attach auto to connect manually.')

print(json.dumps({'hookSpecificOutput': {'additionalContext': msg}}))
" "$RESPONSE" 2>/dev/null) || CONTEXT='{"hookSpecificOutput":{"additionalContext":"braind daemon not reachable — run /brains attach auto to connect."}}'

printf '%s\n' "$CONTEXT"
