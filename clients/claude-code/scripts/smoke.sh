#!/usr/bin/env bash
# smoke.sh — sanity check for the braind Claude Code plugin.
#
# Static: bash -n on hook scripts, JSON manifests, the ten skill contracts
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
SKILLS=(create-brain create-skill attach detach learn relearn forget discover scheme decide)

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
echo "-- the ten skill contracts"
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
# The daemon's own reading of the config: TOML `[daemon] port` and `[grpc] enabled`
# (absent: defaults). BRAIND_SMOKE_TRANSPORT=auto|shim|http (default auto: shim
# unless [grpc] enabled = false; http stays selectable through soak).
elif ! cfg_out=$(python3 - "$BRAIND_SMOKE_HOME/config.toml" "${BRAIND_SMOKE_TRANSPORT:-auto}" <<'PY'
import sys, tomllib
try:
    with open(sys.argv[1], "rb") as f:
        cfg = tomllib.load(f)
except FileNotFoundError:
    cfg = {}
port = cfg.get("daemon", {}).get("port", "")
if not (port == "" or (type(port) is int and 0 < port < 65536)):
    sys.exit(f"port = {port!r} is not a TCP port")
grpc_enabled = cfg.get("grpc", {}).get("enabled", None)
req = sys.argv[2]
if req not in ("auto", "shim", "http"):
    sys.exit(f"invalid BRAIND_SMOKE_TRANSPORT={req!r}")
mode = ("http" if grpc_enabled is False else "shim") if req == "auto" else req
print(mode)
print(port)
PY
); then
    fail "$BRAIND_SMOKE_HOME/config.toml: unreadable — skipping the live round trip"
else
    mapfile -t SMOKE_CFG <<<"$cfg_out"
    smoke_mode="${SMOKE_CFG[0]}"
    port="${SMOKE_CFG[1]:-}"
    if [[ "$smoke_mode" == "shim" ]]; then
        braind_bin="${BRAIND_BIN:-$(command -v braind 2>/dev/null || echo "$HOME/.local/bin/braind")}"
        if [[ ! -x "$braind_bin" ]]; then
            fail "shim live round trip: braind binary not executable ($braind_bin)"
        elif shim_report=$(BRAIND_HOME="$BRAIND_SMOKE_HOME" python3 - "$braind_bin" <<'PY'
import json, os, subprocess, sys, time

cmd = [sys.argv[1], "shim", "--harness", "claude"]
proc = subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                        stderr=subprocess.PIPE, text=True, bufsize=1)
_next = [0]
results = []

def emit(is_ok, msg):
    results.append(("ok" if is_ok else "fail", msg))

def rpc(method, params=None, notify=False):
    _next[0] += 1
    msg = {"jsonrpc": "2.0", "method": method}
    if not notify:
        msg["id"] = _next[0]
    if params is not None:
        msg["params"] = params
    proc.stdin.write(json.dumps(msg) + "\n")
    proc.stdin.flush()
    if notify:
        return None
    while True:
        line = proc.stdout.readline()
        if not line:
            err = proc.stderr.read() if proc.poll() is not None else ""
            raise RuntimeError(f"shim closed stream at {method}: {err.strip()}")
        line = line.strip()
        if not line:
            continue
        doc = json.loads(line)
        if doc.get("id") == _next[0]:
            return doc

def call(tool, args):
    return rpc("tools/call", {"name": tool, "arguments": args})

def is_ok_reply(reply):
    return "error" not in reply and not (reply.get("result") or {}).get("isError")

try:
    init = rpc("initialize", {"protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "claude-smoke", "version": "1"}})
    emit("result" in init, f"initialize (shim: {sys.argv[1]})")
    rpc("notifications/initialized", notify=True)
    tl = rpc("tools/list")
    names = [t.get("name", "") for t in (tl.get("result") or {}).get("tools", [])]
    if all(v in names for v in ("plan", "state", "query")):
        emit(True, f"tools/list: v1 verbs ({' '.join(names)})")
        brain = f"smoke/run-{os.getpid()}-{int(time.time())}"
        emit(is_ok_reply(call("attach", {"brains": [brain], "create": True, "write": brain})), f"attach create {brain}")
        emit(is_ok_reply(call("learn", {"title": "smoke fact", "kind": "fact", "body": "the smoke check writes this sentence"})), "learn")
        th = call("think", {"query": "smoke check sentence", "brains": [brain]})
        found = ""
        if is_ok_reply(th):
            body = json.loads(th["result"]["content"][0]["text"])
            if body.get("results"):
                found = body["results"][0].get("title", "")
        emit(found == "smoke fact", "think finds it" if found == "smoke fact" else f"think: got {found or 'nothing'}")
        emit(is_ok_reply(call("delete", {"brain": brain, "confirm": brain})), f"delete {brain}")
    else:
        emit(False, "shim does not expose the v1 verbs — refusing to write")
except Exception as e:
    emit(False, f"shim live round trip error: {e}")
finally:
    try:
        proc.stdin.close()
        proc.wait(timeout=10)
    except Exception:
        proc.kill()

for kind, msg in results:
    print(f"{kind}\t{msg}")
PY
        ); then
            while IFS=$'\t' read -r kind msg; do
                [[ -n "$kind" ]] || continue
                if [[ "$kind" == "ok" ]]; then ok "$msg"; else fail "$msg"; fi
            done <<<"$shim_report"
        else
            fail "shim live round trip failed"
        fi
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

# Rust plugin hooks (item #73): hooks/hooks.json wires Rust SessionStart + Stop
# and the installed binary responds cleanly to startup and empty Stop payloads.
if python3 - "$PLUGIN_ROOT/hooks/hooks.json" <<'PY'
import json, sys
h = json.load(open(sys.argv[1]))["hooks"]
ss = [x.get("command") for g in h.get("SessionStart", []) for x in g.get("hooks", [])]
st = [x.get("command") for g in h.get("Stop", []) for x in g.get("hooks", [])]
assert ss == ["braind hook session-start --harness claude"], ss
assert st == ["braind hook stop --harness claude"], st
PY
then
    ok "hooks/hooks.json wires Rust SessionStart + Stop"
else
    fail "hooks/hooks.json does not wire Rust SessionStart + Stop"
fi
BRAIND_CMD="${BRAIND_BIN:-$(command -v braind 2>/dev/null || echo "$HOME/.local/bin/braind")}"
if [[ -x "$BRAIND_CMD" ]]; then
    if printf '{"hook_event_name":"SessionStart","source":"startup"}' \
        | "$BRAIND_CMD" hook session-start --harness claude 2>/dev/null \
        | python3 -c "import json,sys; d=json.load(sys.stdin); assert d['hookSpecificOutput']['additionalContext'].strip()" 2>/dev/null; then
        ok "braind hook session-start --harness claude emits pointer"
    else
        fail "braind hook session-start --harness claude failed"
    fi
    RUST_STOP_OUT="$(printf '{}' | "$BRAIND_CMD" hook stop --harness claude 2>/dev/null)"
    if [[ -z "$RUST_STOP_OUT" ]]; then
        ok "braind hook stop --harness claude empty payload is silent"
    else
        fail "braind hook stop --harness claude unexpected stdout: $RUST_STOP_OUT"
    fi
else
    fail "braind binary not found (set BRAIND_BIN or put braind on PATH)"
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
