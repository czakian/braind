#!/usr/bin/env bash
# smoke.sh — quick sanity check for the braind Claude Code plugin.
# Checks: bash -n on hook scripts, JSON validity of manifests,
# and (if the daemon is reachable) a live attach_brains round-trip.
#
# Exit nonzero on any failure.
set -euo pipefail

PLUGIN_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
PASS=0
FAIL=0

ok()  { printf '  ok  %s\n' "$*"; PASS=$((PASS + 1)); }
fail(){ printf ' FAIL %s\n' "$*" >&2; FAIL=$((FAIL + 1)); }

echo "=== braind plugin smoke check (root: $PLUGIN_ROOT) ==="

# ── 1. bash -n on hook scripts ───────────────────────────────────────────────
echo
echo "-- hook scripts: bash -n"
# Glob, not a hand-maintained list: a new hook script must not silently escape
# the syntax check. (No matches → the literal pattern fails bash -n → FAIL.)
for script in "$PLUGIN_ROOT"/hooks/scripts/*.sh
do
    if bash -n "$script" 2>/dev/null; then
        ok "bash -n $script"
    else
        fail "bash -n $script"
        bash -n "$script" 2>&1 | sed 's/^/    /' >&2
    fi
done

# ── 2. JSON validity ─────────────────────────────────────────────────────────
echo
echo "-- JSON manifest validity"
for manifest in \
    "$PLUGIN_ROOT/.claude-plugin/plugin.json" \
    "$PLUGIN_ROOT/hooks/hooks.json"
do
    if python3 -c "import json; json.load(open('$manifest'))" 2>/dev/null; then
        ok "valid JSON: $manifest"
    else
        fail "invalid JSON: $manifest"
        python3 -c "import json; json.load(open('$manifest'))" 2>&1 | sed 's/^/    /' >&2
    fi
done

# ── 3. plugin.json fields ────────────────────────────────────────────────────
echo
echo "-- plugin.json required fields"
PLUGIN_JSON="$PLUGIN_ROOT/.claude-plugin/plugin.json"
for field in name version description; do
    val=$(python3 -c "import json; d=json.load(open('$PLUGIN_JSON')); print(d.get('$field',''))" 2>/dev/null) || val=""
    if [[ -n "$val" ]]; then
        ok "plugin.json has $field = $val"
    else
        fail "plugin.json missing field: $field"
    fi
done

# ── 4. hooks.json has required event types ───────────────────────────────────
echo
echo "-- hooks.json event keys"
HOOKS_JSON="$PLUGIN_ROOT/hooks/hooks.json"
for event in SessionStart Stop PreCompact; do
    present=$(python3 -c "import json; d=json.load(open('$HOOKS_JSON')); print('yes' if '$event' in d.get('hooks',{}) else 'no')" 2>/dev/null) || present="no"
    if [[ "$present" == "yes" ]]; then
        ok "hooks.json has event: $event"
    else
        fail "hooks.json missing event: $event"
    fi
done

# ── 5. command files present ─────────────────────────────────────────────────
echo
echo "-- command files"
for cmd in learn think relearn forget brains brain-export brain-import seed dev agentic agentic-fork; do
    f="$PLUGIN_ROOT/commands/${cmd}.md"
    if [[ -f "$f" ]]; then
        ok "command file: commands/$cmd.md"
    else
        fail "missing command file: commands/$cmd.md"
    fi
done

# ── 6. live daemon round-trip (best-effort; skipped if unreachable) ──────────
echo
echo "-- live daemon round-trip (skipped if daemon is down)"
BRAIND_HOME="${BRAIND_HOME:-${HOME}/.braind}"
TOKEN=$(cat "${BRAIND_HOME}/token" 2>/dev/null || true)
# Daemon port: honor config.daemon.port from config.toml; default 27246.
# Match what the daemon's TOML parser accepts and nothing looser: an integer
# (underscores only between digit groups, stripped after capture), followed
# only by whitespace and/or a # comment. `port = 27300 # comment` and
# `port = 27_246` resolve; a partial-numeric value like `27300oops` (which
# the daemon itself refuses) falls back rather than half-parsing.
PORT=$(sed -n 's/^[[:space:]]*port[[:space:]]*=[[:space:]]*\([0-9][0-9]*\(_[0-9][0-9]*\)*\)[[:space:]]*\(#.*\)\{0,1\}$/\1/p' "${BRAIND_HOME}/config.toml" 2>/dev/null | head -1 | tr -d '_' || true)
[[ "$PORT" =~ ^[0-9]+$ ]] || PORT=27246
BRAIND_URL="http://127.0.0.1:${PORT}/mcp"

if [[ -z "$TOKEN" ]]; then
    echo "  skip  no token at ${BRAIND_HOME}/token"
elif ! curl -sf --max-time 2 "${BRAIND_URL%/mcp}/healthz" >/dev/null 2>&1; then
    echo "  skip  daemon not reachable at $BRAIND_URL"
else
    # Use list_brains for the round-trip: it always succeeds even with an empty
    # registry (attach_brains errors when no brains exist yet, so it's a bad probe).
    # Bearer rides a 0600 curl --config file, not argv (/proc/*/cmdline is
    # world-readable) — same pattern as install.sh's mcp_call.
    HDR_CFG=$(mktemp)
    chmod 600 "$HDR_CFG"
    printf 'header = "Authorization: Bearer %s"\n' "$TOKEN" > "$HDR_CFG"
    RESPONSE=$(curl -sf --max-time 5 \
        -X POST "$BRAIND_URL" \
        -H "Content-Type: application/json" \
        --config "$HDR_CFG" \
        -d '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"list_brains","arguments":{}}}' \
        2>/dev/null) || RESPONSE=""
    rm -f "$HDR_CFG"

    if [[ -z "$RESPONSE" ]]; then
        fail "list_brains: no response"
    else
        IS_ERR=$(python3 -c "import json,sys; d=json.loads(sys.argv[1]); print(str(d.get('result',{}).get('isError',True)).lower())" "$RESPONSE" 2>/dev/null) || IS_ERR="true"
        if [[ "$IS_ERR" == "false" ]]; then
            COUNT=$(python3 -c "
import json, sys
d = json.loads(sys.argv[1])
body = json.loads(d['result']['content'][0]['text'])
print(len(body.get('brains', [])))
" "$RESPONSE" 2>/dev/null) || COUNT="?"
            ok "list_brains round-trip — ${COUNT} brain(s) registered"
        else
            fail "list_brains returned isError=true: $RESPONSE"
        fi
    fi
fi

# ── Summary ──────────────────────────────────────────────────────────────────
echo
echo "=== results: $PASS passed, $FAIL failed ==="
[[ $FAIL -eq 0 ]]
