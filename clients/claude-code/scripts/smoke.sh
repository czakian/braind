#!/usr/bin/env bash
# smoke.sh — sanity check for the braind Claude Code plugin.
#
# Static: bash -n on hook scripts, JSON manifests, the nine skill contracts
# (frontmatter: name, description, allowed-tools), their aliases (exactly
# what scripts/gen-aliases.sh writes), the agent definition.
#
# Live (optional): with BRAIND_SMOKE_HOME pointing at a v1 home (its token
# and config are read from there; default port 27246), a round trip
# against the running daemon: initialize → tools/list → attach a throwaway
# brain → learn → think → delete. It refuses to write unless the server
# exposes the v1 verbs (plan, state, query) — a v0 daemon is never touched.
#
# Exit nonzero on any failure.
set -euo pipefail

PLUGIN_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
PASS=0
FAIL=0
SKILLS=(create-brain create-skill attach detach learn relearn forget discover scheme)

ok()  { printf '  ok  %s\n' "$*"; PASS=$((PASS + 1)); }
fail(){ printf ' FAIL %s\n' "$*" >&2; FAIL=$((FAIL + 1)); }

echo "=== braind plugin smoke check (root: $PLUGIN_ROOT) ==="

echo
echo "-- hook scripts: bash -n"
for script in "$PLUGIN_ROOT"/hooks/scripts/*.sh "$PLUGIN_ROOT"/scripts/*.sh; do
    if bash -n "$script" 2>/dev/null; then ok "bash -n $script"; else fail "bash -n $script"; fi
done

echo
echo "-- JSON manifests"
for manifest in "$PLUGIN_ROOT/.claude-plugin/plugin.json" "$PLUGIN_ROOT/hooks/hooks.json" "$PLUGIN_ROOT/.mcp.json"; do
    [[ -f "$manifest" ]] || continue
    if python3 -c "import json,sys; json.load(open(sys.argv[1]))" "$manifest" 2>/dev/null; then
        ok "valid JSON: $manifest"
    else
        fail "invalid JSON: $manifest"
    fi
done
for field in name version description; do
    val=$(python3 -c "import json,sys; print(json.load(open(sys.argv[1])).get(sys.argv[2],''))" \
        "$PLUGIN_ROOT/.claude-plugin/plugin.json" "$field" 2>/dev/null) || val=""
    if [[ -n "$val" ]]; then ok "plugin.json $field"; else fail "plugin.json missing $field"; fi
done

echo
echo "-- the nine skill contracts"
# Frontmatter is parsed as YAML — what Claude Code does — so an unquoted
# `: ` in a description fails here, not silently at load time.
frontmatter() {
    python3 - "$@" <<'PY'
import sys
try:
    import yaml
except ImportError:
    print("PyYAML is needed to validate frontmatter (pip install pyyaml)"); sys.exit()
path, name, required, procedure = sys.argv[1], sys.argv[2], sys.argv[3].split(","), sys.argv[4] == "1"
text = open(path).read()
if not text.startswith("---\n") or "\n---\n" not in text[4:]:
    print("no frontmatter"); sys.exit()
try:
    keys = yaml.safe_load(text[4:].split("\n---\n", 1)[0])
except yaml.YAMLError as e:
    print("frontmatter is not valid YAML: " + str(e).replace("\n", " ")); sys.exit()
if not isinstance(keys, dict):
    print("frontmatter is not a mapping"); sys.exit()
out = [k for k in required if not isinstance(keys.get(k), str) or not keys[k].strip()]
if keys.get("name") != name:
    out.append("name != " + name)
if procedure and "skills/braind" not in text:
    out.append("does not point at the skills/braind procedure")
print(", ".join(out))
PY
}
for s in "${SKILLS[@]}"; do
    f="$PLUGIN_ROOT/skills/$s/SKILL.md"
    if [[ ! -f "$f" ]]; then fail "missing skills/$s/SKILL.md"; continue; fi
    missing=$(frontmatter "$f" "$s" name,description,allowed-tools 1)
    if [[ -z "$missing" ]]; then ok "skills/$s"; else fail "skills/$s: $missing"; fi
done
if drift=$("$PLUGIN_ROOT/scripts/gen-aliases.sh" --check); then
    ok "skills/: the aliases scripts/gen-aliases.sh writes"
else
    fail "aliases differ from scripts/gen-aliases.sh (rerun it): ${drift//$'\n'/; }"
fi
[[ -d "$PLUGIN_ROOT/commands" ]] && fail "commands/ is back: the v0 stubs were collapsed into skills/" || ok "no v0 command stubs"
agent="$PLUGIN_ROOT/agents/braind-agent.md"
if [[ ! -f "$agent" ]]; then
    fail "missing agents/braind-agent.md"
else
    missing=$(frontmatter "$agent" braind-agent name,description 0)
    if [[ -z "$missing" ]]; then ok "agents/braind-agent.md"; else fail "agents/braind-agent.md: $missing"; fi
fi

echo
echo "-- live round trip"
if [[ -z "${BRAIND_SMOKE_HOME:-}" ]]; then
    echo "  skip (set BRAIND_SMOKE_HOME to a v1 home to run it)"
# The daemon's own reading of the config: TOML, an integer `[daemon] port`
# (absent: the default).
elif ! port=$(python3 - "$BRAIND_SMOKE_HOME/config.toml" <<'PY'
import sys, tomllib
try:
    with open(sys.argv[1], "rb") as f:
        port = tomllib.load(f).get("daemon", {}).get("port", "")
except FileNotFoundError:
    port = ""
if not (port == "" or (type(port) is int and 0 < port < 65536)):
    sys.exit(f"port = {port!r} is not a TCP port")
print(port)
PY
); then
    fail "$BRAIND_SMOKE_HOME/config.toml: unreadable — skipping the live round trip"
else
    url="http://127.0.0.1:${port:-27246}/mcp"
    token_file="$BRAIND_SMOKE_HOME/token"
    hdr=$(mktemp); trap 'rm -f "$hdr"' EXIT
    rpc() {
        curl -fsS -D "$hdr" -H "Authorization: Bearer $(cat "$token_file")" \
            -H "Content-Type: application/json" ${SESSION:+-H "Mcp-Session-Id: $SESSION"} \
            -d "$1" "$url"
    }
    call() { rpc "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{\"name\":\"$1\",\"arguments\":$2}}"; }
    SESSION=""
    if rpc '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}' >/dev/null; then
        SESSION=$(sed -n 's/^[Mm]cp-[Ss]ession-[Ii]d:[[:space:]]*\([^[:space:]]*\).*/\1/p' "$hdr" | tr -d '\r')
        ok "initialize ($url)"
    else
        fail "initialize: no daemon at $url"
    fi
    tools=$(rpc '{"jsonrpc":"2.0","id":3,"method":"tools/list"}' | python3 -c "import json,sys; print(' '.join(t['name'] for t in json.load(sys.stdin)['result']['tools']))" 2>/dev/null || true)
    if [[ " $tools " == *" plan "* && " $tools " == *" state "* && " $tools " == *" query "* ]]; then
        ok "tools/list: v1 verbs ($tools)"
        brain="smoke/run-$(date +%s)"
        body_ok() { python3 -c "import json,sys; r=json.load(sys.stdin)['result']; sys.exit(1 if r.get('isError') else 0)"; }
        call attach "{\"brains\":[\"$brain\"],\"create\":true,\"write\":\"$brain\"}" | body_ok && ok "attach create $brain" || fail "attach create"
        call learn '{"title":"smoke fact","kind":"fact","body":"the smoke check writes this sentence"}' | body_ok && ok "learn" || fail "learn"
        found=$(call think "{\"query\":\"smoke check sentence\",\"brains\":[\"$brain\"]}" | python3 -c "import json,sys; r=json.loads(json.load(sys.stdin)['result']['content'][0]['text']); print(r['results'][0]['title'])" 2>/dev/null || true)
        [[ "$found" == "smoke fact" ]] && ok "think finds it" || fail "think: got ${found:-nothing}"
        call delete "{\"brain\":\"$brain\",\"confirm\":\"$brain\"}" | body_ok && ok "delete $brain" || fail "delete"
    else
        fail "the server at $url does not expose the v1 verbs (a v0 daemon?) — refusing to write"
    fi
fi

if bash "$PLUGIN_ROOT/hooks/tests/test_dispatch_hooks.sh" >/dev/null 2>&1; then
    ok "hooks/tests/test_dispatch_hooks.sh (item-15 scratch-installed)"
else
    fail "hooks/tests/test_dispatch_hooks.sh (item-15 scratch-installed)"
fi

if bash "$PLUGIN_ROOT/hooks/tests/test_lifecycle_hooks.sh" >/dev/null 2>&1; then
    ok "hooks/tests/test_lifecycle_hooks.sh (item-8 rare seams, scratch-installed)"
else
    fail "hooks/tests/test_lifecycle_hooks.sh (item-8 rare seams, scratch-installed)"
fi

if bash "$PLUGIN_ROOT/hooks/tests/test_bus_session_start.sh" >/dev/null 2>&1; then
    ok "hooks/tests/test_bus_session_start.sh (next item-46 bus seam pointer, scratch-installed)"
else
    fail "hooks/tests/test_bus_session_start.sh (next item-46 bus seam pointer, scratch-installed)"
fi

# Item-7 draft stanzas (docs/*.draft.md): canonical markers, scratch only.
if bash "$PLUGIN_ROOT/../stanzas/test_stanzas.sh" >/dev/null 2>&1; then
    ok "stanzas/test_stanzas.sh (item-7 draft markers)"
else
    fail "stanzas/test_stanzas.sh (item-7 draft markers)"
fi

echo
echo "=== results: $PASS passed, $FAIL failed ==="
[[ $FAIL -eq 0 ]]
