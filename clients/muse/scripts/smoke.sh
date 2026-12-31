#!/usr/bin/env bash
# smoke.sh — sanity check for the braind Muse client.
#
# Static: bash -n on scripts, hooks/hooks.json is valid JSON, the eleven
# skill contracts plus the serena skill (frontmatter: name, description,
# allowed-tools; the eleven point at the skills/braind procedure), the
# aliases are exactly what scripts/gen-aliases.sh writes, the agent
# definition parses, and — when the muse CLI is present — every skill
# validates with `muse skills validate`.
#
# Exit nonzero on any failure.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
PASS=0 FAIL=0
SKILLS=(create-brain create-skill attach detach learn relearn forget discover scheme decide prove-rs)
# Tools a skill over a standalone server must be allowed to call.
TOOLS_decide="mcp__braind-decide.decide"
TOOLS_prove_rs="mcp__braind-prove-rs.status,mcp__braind-prove-rs.inspect_ir,mcp__braind-prove-rs.triage,mcp__braind-prove-rs.check_spec,mcp__braind-prove-rs.check,mcp__braind-prove-rs.replay,mcp__braind-prove-rs.freshness"

ok()  { printf '  ok  %s\n' "$*"; PASS=$((PASS + 1)); }
fail(){ printf ' FAIL %s\n' "$*" >&2; FAIL=$((FAIL + 1)); }

echo "=== braind Muse client smoke check (root: $ROOT) ==="

for script in "$ROOT/install.sh" "$ROOT"/scripts/*.sh "$ROOT"/hooks/scripts/*.sh; do
  if bash -n "$script" 2>/dev/null; then ok "bash -n $script"; else fail "bash -n $script"; fi
done

if python3 -c "import json,sys; json.load(open(sys.argv[1]))" "$ROOT/hooks/hooks.json" 2>/dev/null; then
  ok "hooks/hooks.json valid JSON"
else
  fail "hooks/hooks.json invalid JSON"
fi

if bash "$ROOT/hooks/tests/test_lifecycle_hooks.sh" >/dev/null 2>&1; then
  ok "hooks/tests/test_lifecycle_hooks.sh"
else
  fail "hooks/tests/test_lifecycle_hooks.sh"
fi

# SWAPPED disposition (item #77 / #56): shipped Stop command is the Rust form
# and `echo '{}' | braind hook stop --harness muse` emits empty stdout (exit 0).
if python3 - "$ROOT/hooks/hooks.json" <<'PY'
import json, sys
h = json.load(open(sys.argv[1]))["hooks"]
cmds = [x.get("command", "") for g in h.get("Stop", []) for x in g.get("hooks", [])]
assert cmds == ['"$BRAIND_BIN" hook stop --harness muse'], cmds
PY
then
  ok "hooks/hooks.json Stop command is Rust form"
else
  fail "hooks/hooks.json Stop command is not Rust form"
fi
BRAIND_CMD="${BRAIND_BIN:-$(command -v braind || true)}"
if [[ -n "$BRAIND_CMD" && -x "$BRAIND_CMD" ]]; then
  RUST_STOP_OUT="$(printf '{}' | "$BRAIND_CMD" hook stop --harness muse 2>/dev/null)"
  if [[ -z "$RUST_STOP_OUT" ]]; then
    ok "braind hook stop --harness muse empty payload is silent"
  else
    fail "braind hook stop --harness muse unexpected stdout: $RUST_STOP_OUT"
  fi
else
  fail "braind binary not found (set BRAIND_BIN or put braind on PATH)"
fi

if bash "$ROOT/hooks/tests/test_install_hooks.sh" >/dev/null 2>&1; then
  ok "hooks/tests/test_install_hooks.sh"
else
  fail "hooks/tests/test_install_hooks.sh"
fi

if bash "$ROOT/scripts/test_owner_inbox_verify.sh" >/dev/null 2>&1; then
  ok "scripts/test_owner_inbox_verify.sh (P6 verifier: tool results only, page ack)"
else
  fail "scripts/test_owner_inbox_verify.sh (P6 verifier: tool results only, page ack)"
fi

if bash "$ROOT/hooks/tests/test_dispatch_hooks.sh" >/dev/null 2>&1; then
  ok "hooks/tests/test_dispatch_hooks.sh (item-15 scratch-installed)"
else
  fail "hooks/tests/test_dispatch_hooks.sh (item-15 scratch-installed)"
fi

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
needed = sys.argv[5].split(",") if len(sys.argv) > 5 and sys.argv[5] else []
allowed = [t.strip() for t in str(keys.get("allowed-tools", "")).split(",")]
missing_tools = [t for t in needed if t not in allowed]
if missing_tools:
    out.append("allowed-tools lacks " + " ".join(missing_tools))
if keys.get("name") != name:
    out.append("name != " + name)
if procedure and "skills/braind" not in text:
    out.append("does not point at the skills/braind procedure")
print(", ".join(out))
PY
}
for s in "${SKILLS[@]}"; do
  f="$ROOT/skills/$s/SKILL.md"
  if [[ ! -f "$f" ]]; then fail "missing skills/$s/SKILL.md"; continue; fi
  tools="TOOLS_${s//-/_}"
  missing=$(frontmatter "$f" "$s" name,description,allowed-tools 1 "${!tools:-}")
  if [[ -z "$missing" ]]; then ok "skills/$s"; else fail "skills/$s: $missing"; fi
done
f="$ROOT/skills/serena/SKILL.md"
if [[ ! -f "$f" ]]; then fail "missing skills/serena/SKILL.md"; else
  missing=$(frontmatter "$f" serena name,description,allowed-tools 0)
  if [[ -z "$missing" ]]; then ok "skills/serena"; else fail "skills/serena: $missing"; fi
fi
# Every skill is either under contract above or a generated alias.
unlisted=""
for d in "$ROOT"/skills/*/; do
    s="$(basename "$d")"
    [[ " ${SKILLS[*]} serena " == *" $s "* ]] && continue
    grep -qs "# generated by scripts/gen-aliases.sh" "$d/SKILL.md" || unlisted="$unlisted $s"
done
if [[ -z "$unlisted" ]]; then ok "skills/: every skill has a contract"; else fail "skills without a contract:$unlisted"; fi
if drift=$("$ROOT/scripts/gen-aliases.sh" --check); then
  ok "skills/: the aliases scripts/gen-aliases.sh writes"
else
  fail "aliases differ from scripts/gen-aliases.sh (rerun it): ${drift//$'\n'/; }"
fi
agent="$ROOT/agents/braind-agent.md"
if [[ ! -f "$agent" ]]; then
  fail "missing agents/braind-agent.md"
else
  missing=$(frontmatter "$agent" braind-agent name,description 0)
  if [[ -z "$missing" ]]; then ok "agents/braind-agent.md"; else fail "agents/braind-agent.md: $missing"; fi
  if "$ROOT/scripts/braind-agent-json.sh" | python3 -c "import json,sys; a=json.load(sys.stdin); assert a['braind-agent']['prompt']"; then
    ok "scripts/braind-agent-json.sh emits the overlay"
  else
    fail "scripts/braind-agent-json.sh"
  fi
fi

if command -v muse >/dev/null; then
  for d in "$ROOT"/skills/*/; do
    s="$(basename "$d")"
    if muse skills validate "$d" --json 2>/dev/null | python3 -c "import json,sys; sys.exit(0 if json.load(sys.stdin).get('valid') else 1)"; then
      ok "muse skills validate $s"
    else
      fail "muse skills validate $s"
    fi
  done
else
  echo "  skip muse skills validate (muse not on PATH)"
fi

# Item-7 draft stanzas (docs/*.draft.md): canonical markers, scratch only.
if bash "$ROOT/../stanzas/test_stanzas.sh" >/dev/null 2>&1; then
  ok "stanzas/test_stanzas.sh (item-7 draft markers)"
else
  fail "stanzas/test_stanzas.sh (item-7 draft markers)"
fi

echo
echo "=== $PASS passed, $FAIL failed ==="
[[ $FAIL -eq 0 ]]
