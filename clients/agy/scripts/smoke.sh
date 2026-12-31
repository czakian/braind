#!/usr/bin/env bash
# smoke.sh — sanity check for the braind agy (antigravity CLI) client.
#
# Dialect is the item-22 probe (plan/braind-hooks fact
# 01M8E46Q1NM54ZD51ASDM6ES76), proven on agy 1.5.18 in scratch runs
# (/tmp/agyprobe22 SUMMARY.md):
# - agy loads skills from ~/.gemini/config/skills (canonical; also
#   ~/.gemini/antigravity-cli/skills and ~/.gemini/skills) and the
#   workspace .agents/skills, which wins on a duplicate name;
# - frontmatter dialect is name + description only: allowed-tools is
#   IGNORED (a view_file-only skill still ran brains think cleanly), so
#   stubs never carry it — no fake enforcement;
# - disable-model-invocation: true is HONORED (model-hidden, /name slash
#   still expands), so the 30 conversational aliases ship as their own
#   dirs via scripts/gen-aliases.sh, exactly as in the muse client;
# - brains MCP calls are native call_mcp_tool with
#   {ServerName: brains, ToolName: <verb>, Arguments: {...}} — stubs name
#   those spellings verbatim, never mcp__brains.<verb> (Muse) or
#   mcp__brains__<verb> (codex);
# - no serena skill: serena is not registered for agy on this host
#   (~/.gemini/config/mcp_config.json has no serena server).
#
# Static section: bash -n on scripts, the eleven skill contracts,
# per-skill ToolName policy (no body instructs beyond its contract
# tools, and names the MCP server those tools live on), alias drift, and the S1 session-start hook contract tests
# (hooks/tests/test_session_start.sh, item 25; Stop lands with item 29).
#
# Exit nonzero on any failure.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
PASS=0 FAIL=0
SKILLS=(create-brain create-skill attach detach learn relearn forget discover scheme decide prove-rs)

ok()  { printf '  ok  %s\n' "$*"; PASS=$((PASS + 1)); }
fail(){ printf ' FAIL %s\n' "$*" >&2; FAIL=$((FAIL + 1)); }

echo "=== braind agy client smoke check (root: $ROOT) ==="

for script in "$ROOT"/scripts/*.sh "$ROOT"/hooks/scripts/*.sh "$ROOT"/hooks/tests/*.sh; do
  if bash -n "$script" 2>/dev/null; then ok "bash -n $script"; else fail "bash -n $script"; fi
done

if python3 -c "import json,sys; json.load(open(sys.argv[1]))" "$ROOT/hooks/hooks.json" 2>/dev/null; then
  ok "hooks/hooks.json valid JSON"
else
  fail "hooks/hooks.json invalid JSON"
fi

if bash "$ROOT/hooks/tests/test_session_start.sh" >/dev/null 2>&1; then
  ok "hooks/tests/test_session_start.sh"
else
  fail "hooks/tests/test_session_start.sh"
fi

# Per-skill contract tools: the muse allowed-tools set (same invariant
# contract), with think added where a stub needs it only to fetch its
# procedure (attach/detach/discover). Every `ToolName: <verb>` token in a
# body is an instruction to call that tool, so tokens must stay in-set.
# A skill over a standalone server (SERVER_*) names that server, and
# LISTED_* holds the tools of it the body lists in backticks.
contract_check() {
  python3 - "$@" <<'PY'
import re, sys
try:
    import yaml
except ImportError:
    print("PyYAML is needed to validate frontmatter (pip install pyyaml)"); sys.exit()
path, name, allowed = sys.argv[1], sys.argv[2], sys.argv[3].split(",")
server, listed = sys.argv[4], sys.argv[5].split()
text = open(path).read()
if not text.startswith("---\n") or "\n---\n" not in text[4:]:
    print("no frontmatter"); sys.exit()
try:
    keys = yaml.safe_load(text[4:].split("\n---\n", 1)[0])
except yaml.YAMLError as e:
    print("frontmatter is not valid YAML: " + str(e).replace("\n", " ")); sys.exit()
if not isinstance(keys, dict):
    print("frontmatter is not a mapping"); sys.exit()
out = []
if keys.get("name") != name:
    out.append("name != " + name)
if not isinstance(keys.get("description"), str) or not keys["description"].strip():
    out.append("description missing")
extra = sorted(set(keys) - {"name", "description"})
if extra:
    out.append("keys beyond the agy dialect (name+description): " + ",".join(extra))
if "skills/braind" not in text:
    out.append("does not point at the skills/braind procedure")
if "ServerName: brains" not in text:
    out.append("missing ServerName: brains")
if server and "ServerName: " + server not in text:
    out.append("missing ServerName: " + server)
unlisted = [t for t in listed if "`%s`" % t not in text]
if unlisted:
    out.append(server + " tools not listed: " + ",".join(unlisted))
if "ToolName: think" not in text:
    out.append("missing ToolName: think (the procedure fetch)")
if 'kind: "skill"' not in text:
    out.append('missing filter {kind: "skill"}')
if 'view: "record"' not in text:
    out.append('missing think {ref, view: "record"} follow')
if "mcp__" in text:
    out.append("contains a foreign mcp__ tool spelling")
named = set(re.findall(r"ToolName:\s*([a-z]+)", text))
over = sorted(named - set(allowed))
if over:
    out.append("instructs beyond its contract tools: " + ",".join(over))
under = sorted(set(allowed) - named)
if under:
    out.append("contract tools never named as ToolName: " + ",".join(under))
print(", ".join(out))
PY
}
TOOLS_create_brain="discover,attach,learn,think"
TOOLS_create_skill="think,learn,relearn,forget"
TOOLS_attach="attach,discover,think"
TOOLS_detach="detach,think"
TOOLS_learn="think,learn,relearn"
TOOLS_relearn="think,relearn"
TOOLS_forget="think,forget"
TOOLS_discover="discover,attach,think"
TOOLS_scheme="attach,state,plan,think,query,learn,delete"
TOOLS_decide="decide,think"
TOOLS_prove_rs="think"
SERVER_decide="braind-decide"
SERVER_prove_rs="braind-prove-rs"
LISTED_prove_rs="status inspect_ir triage check_spec check replay freshness"
for s in "${SKILLS[@]}"; do
  f="$ROOT/skills/$s/SKILL.md"
  if [[ ! -f "$f" ]]; then fail "missing skills/$s/SKILL.md"; continue; fi
  var="TOOLS_${s//-/_}" server="SERVER_${s//-/_}" listed="LISTED_${s//-/_}"
  missing=$(contract_check "$f" "$s" "${!var}" "${!server:-}" "${!listed:-}")
  if [[ -z "$missing" ]]; then ok "skills/$s"; else fail "skills/$s: $missing"; fi
done

if grep -Rq 'allowed-tools' "$ROOT/skills" 2>/dev/null; then
  fail "a stub carries allowed-tools (agy ignores it — never fake enforcement)"
else
  ok "no stub carries allowed-tools"
fi

if grep -q 'mcp_config.json' "$ROOT/skills/learn/SKILL.md" 2>/dev/null; then
  ok "skills/learn cites the agy mcp_config.json registration"
else
  fail "skills/learn does not cite ~/.gemini/config/mcp_config.json"
fi

# Aliases: generated dirs, model-hidden via disable-model-invocation
# (probe-proven), drift fails the smoke.
if drift=$("$ROOT/scripts/gen-aliases.sh" --check); then
  ok "skills/: the aliases scripts/gen-aliases.sh writes"
else
  fail "aliases differ from scripts/gen-aliases.sh (rerun it): ${drift//$'\n'/; }"
fi

alias_check() {
  python3 - "$@" <<'PY'
import glob, os, sys
try:
    import yaml
except ImportError:
    print("PyYAML is needed to validate frontmatter (pip install pyyaml)"); sys.exit()
root, contracted = sys.argv[1], sys.argv[2].split(",")
out, aliases = [], 0
for d in sorted(glob.glob(os.path.join(root, "skills", "*", ""))):
    name = os.path.basename(os.path.dirname(d))
    f = os.path.join(d, "SKILL.md")
    if not os.path.isfile(f):
        out.append(f"{name}: no SKILL.md"); continue
    text = open(f).read()
    if name in contracted:
        continue
    aliases += 1
    if "# generated by scripts/gen-aliases.sh" not in text:
        out.append(f"{name}: not generated by gen-aliases.sh"); continue
    keys = yaml.safe_load(text[4:].split("\n---\n", 1)[0])
    if keys.get("name") != name:
        out.append(f"{name}: frontmatter name != dir")
    if keys.get("disable-model-invocation") is not True:
        out.append(f"{name}: not model-hidden (disable-model-invocation: true)")
    extra = sorted(set(keys) - {"name", "description", "disable-model-invocation"})
    if extra:
        out.append(f"{name}: keys beyond the alias dialect: " + ",".join(extra))
if aliases != 30:
    out.append(f"{aliases} alias dirs, expected 30")
print(", ".join(out))
PY
}
missing=$(alias_check "$ROOT" "$(IFS=,; echo "${SKILLS[*]}")")
if [[ -z "$missing" ]]; then ok "skills/: 30 model-hidden alias dirs"; else fail "aliases: $missing"; fi

if [[ -f "$ROOT/README.md" ]]; then ok "README.md present"; else fail "missing README.md"; fi

# --- item56 (SWAPPED disposition from item 61): Rust Stop hook smoke ---
for script in "$ROOT"/hooks/scripts/*.sh "$ROOT"/hooks/tests/*.sh; do
  [[ -e "$script" ]] || continue
  if bash -n "$script" 2>/dev/null; then ok "bash -n $script"; else fail "bash -n $script"; fi
done
if python3 - "$ROOT/hooks/hooks.json" <<'PY'
import json, sys
doc = json.load(open(sys.argv[1]))
stop = doc["braind-stop-sweep"]["Stop"]
assert len(stop) == 1, stop
assert stop[0]["type"] == "command", stop
assert stop[0]["command"] == '"$BRAIND_BIN" hook stop --harness agy', stop
PY
then
  ok "hooks/hooks.json braind-stop-sweep uses Rust form"
else
  fail "hooks/hooks.json braind-stop-sweep does not use Rust form"
fi
BRAIND_BIN_CMD="${BRAIND_BIN:-$(command -v braind || true)}"
if [[ -n "$BRAIND_BIN_CMD" && -x "$BRAIND_BIN_CMD" ]]; then
  if stop_out=$(echo '{}' | "$BRAIND_BIN_CMD" hook stop --harness agy 2>&1) && [[ "$stop_out" == '{"decision":"allow"}' ]]; then
    ok "braind hook stop --harness agy emits exact {\"decision\":\"allow\"}"
  else
    fail "braind hook stop --harness agy unexpected output: ${stop_out:-<empty>}"
  fi
else
  fail "braind binary not found (set BRAIND_BIN or put braind on PATH)"
fi
# --- /item56 ---

# --- next item 48 (P5): S1 bus seam-pointer hook contract tests ---
if [[ -f "$ROOT/hooks/tests/test_bus_pointer.sh" ]]; then
  if bus_test_out=$(bash "$ROOT/hooks/tests/test_bus_pointer.sh" 2>&1); then
    ok "hooks/tests/test_bus_pointer.sh"
  else
    fail "hooks/tests/test_bus_pointer.sh"
    printf '%s\n' "$bus_test_out" >&2
  fi
else
  fail "missing hooks/tests/test_bus_pointer.sh"
fi
# --- /next item 48 ---

# Item-7 draft stanzas (docs/*.draft.md): canonical markers, scratch only.
if bash "$ROOT/../stanzas/test_stanzas.sh" >/dev/null 2>&1; then
  ok "stanzas/test_stanzas.sh (item-7 draft markers)"
else
  fail "stanzas/test_stanzas.sh (item-7 draft markers)"
fi

echo
echo "=== $PASS passed, $FAIL failed ==="
[[ $FAIL -eq 0 ]]
