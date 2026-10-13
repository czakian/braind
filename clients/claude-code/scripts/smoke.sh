#!/usr/bin/env bash
# smoke.sh — sanity check for the braind Claude Code plugin.
#
# Static: bash -n on hook scripts, JSON manifests, the nine skill contracts
# (frontmatter: name, description, allowed-tools), the agent definition.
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
for s in "${SKILLS[@]}"; do
    f="$PLUGIN_ROOT/skills/$s/SKILL.md"
    if [[ ! -f "$f" ]]; then fail "missing skills/$s/SKILL.md"; continue; fi
    missing=$(python3 - "$f" "$s" <<'PY'
import sys
text = open(sys.argv[1]).read()
if not text.startswith("---\n"):
    print("no frontmatter"); sys.exit()
head = text.split("\n---\n", 1)[0]
keys = {l.split(":", 1)[0].strip(): l.split(":", 1)[1].strip() for l in head.splitlines()[1:] if ":" in l}
out = [k for k in ("name", "description", "allowed-tools") if not keys.get(k)]
if keys.get("name") not in (None, sys.argv[2]):
    out.append("name != directory")
if "skills/braind" not in text:
    out.append("does not point at the skills/braind procedure")
print(", ".join(out))
PY
)
    if [[ -z "$missing" ]]; then ok "skills/$s"; else fail "skills/$s: $missing"; fi
done
[[ -d "$PLUGIN_ROOT/commands" ]] && fail "commands/ is back: the v0 stubs were collapsed into skills/" || ok "no v0 command stubs"
[[ -f "$PLUGIN_ROOT/agents/braind-agent.md" ]] && ok "agents/braind-agent.md" || fail "missing agents/braind-agent.md"

echo
echo "-- live round trip"
if [[ -z "${BRAIND_SMOKE_HOME:-}" ]]; then
    echo "  skip (set BRAIND_SMOKE_HOME to a v1 home to run it)"
else
    port=$(sed -n 's/^[[:space:]]*port[[:space:]]*=[[:space:]]*\([0-9][0-9]*\).*/\1/p' "$BRAIND_SMOKE_HOME/config.toml" 2>/dev/null | head -1)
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

echo
echo "=== results: $PASS passed, $FAIL failed ==="
[[ $FAIL -eq 0 ]]
