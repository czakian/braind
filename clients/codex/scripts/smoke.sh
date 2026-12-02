#!/usr/bin/env bash
# smoke.sh — sanity check for the braind Codex client.
#
# Dialect is C1 (plan/braind-hooks item 20, fact 01M8E3WFMP36GXK3XGW9PQEBAC),
# proven on codex-cli 0.171.0 in scratch rollouts:
# - codex reads $CODEX_HOME/skills (+ $HOME/.agents/skills, repo .agents/skills);
# - frontmatter: description is REQUIRED (missing excludes the skill), name
#   wins over the dirname; allowed-tools / disable-model-invocation /
#   user-invocable / unknown keys are IGNORED — so stubs here carry only
#   name + description, never the Muse decorations;
# - MCP tools for server `brains` surface verbatim as mcp__brains__<verb>
#   (called tools.mcp__brains__<verb>({...}) in exec code-mode) — stubs name
#   those, never the Muse spelling mcp__brains.<verb>;
# - aliases: NO-SHIP. C1 proves no per-spelling dirs are needed (selection
#   keys are name+description) and the frontmatter user-only marker is
#   ignored; 30 extra model-visible listings would dilute selection (the
#   regression item 21 measures stage 1). The implicit-off knob
#   (agents/openai.yaml policy.allow_implicit_invocation:false) exists but
#   the "needs per-spelling dirs" half of the item-24 gate is unproven, so
#   there is no gen-aliases.sh and skills/ holds exactly the nine.
#
# Exit nonzero on any failure.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
PASS=0 FAIL=0
SKILLS=(create-brain create-skill attach detach learn relearn forget discover scheme)

ok()  { printf '  ok  %s\n' "$*"; PASS=$((PASS + 1)); }
fail(){ printf ' FAIL %s\n' "$*" >&2; FAIL=$((FAIL + 1)); }

echo "=== braind Codex client smoke check (root: $ROOT) ==="

for script in "$ROOT"/scripts/*.sh; do
  if bash -n "$script" 2>/dev/null; then ok "bash -n $script"; else fail "bash -n $script"; fi
done

frontmatter() {
  python3 - "$@" <<'PY'
import sys
try:
    import yaml
except ImportError:
    print("PyYAML is needed to validate frontmatter (pip install pyyaml)"); sys.exit()
path, name = sys.argv[1], sys.argv[2]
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
    out.append("description missing (codex excludes the skill without it)")
extra = sorted(set(keys) - {"name", "description"})
if extra:
    out.append("codex-ignored keys present: " + ",".join(extra))
if "skills/braind" not in text:
    out.append("does not point at the skills/braind procedure")
if 'kind: "skill"' not in text:
    out.append('missing filter {kind: "skill"}')
if 'view: "record"' not in text:
    out.append('missing think {ref, view: "record"} follow')
if "mcp__brains__think" not in text:
    out.append("missing codex tool identifier mcp__brains__think")
if "mcp__brains." in text:
    out.append("contains the Muse spelling mcp__brains.<verb>")
print(", ".join(out))
PY
}
for s in "${SKILLS[@]}"; do
  f="$ROOT/skills/$s/SKILL.md"
  if [[ ! -f "$f" ]]; then fail "missing skills/$s/SKILL.md"; continue; fi
  missing=$(frontmatter "$f" "$s")
  if [[ -z "$missing" ]]; then ok "skills/$s"; else fail "skills/$s: $missing"; fi
done

dirs=("$ROOT"/skills/*/)
if [[ ${#dirs[@]} -eq ${#SKILLS[@]} ]]; then
  ok "skills/: exactly the nine (alias no-ship disposition)"
else
  fail "skills/: ${#dirs[@]} dirs, expected ${#SKILLS[@]} (alias no-ship — see header)"
fi

if [[ ! -e "$ROOT/scripts/gen-aliases.sh" ]]; then
  ok "scripts/gen-aliases.sh absent (alias no-ship)"
else
  fail "scripts/gen-aliases.sh present but aliases are no-ship per C1"
fi

if grep -q 'codex mcp add brains' "$ROOT/skills/learn/SKILL.md" 2>/dev/null; then
  ok "skills/learn cites the codex mcp add registration"
else
  fail "skills/learn does not cite 'codex mcp add brains'"
fi

if grep -Rq 'disable-model-invocation\|allowed-tools' "$ROOT/skills" 2>/dev/null; then
  fail "a stub carries a codex-ignored frontmatter key"
else
  ok "no stub carries allowed-tools/disable-model-invocation"
fi

# Installer + hook tests (item 33; muse smoke precedent). The install
# tests run entirely against scratch CODEX_HOMEs under mktemp.
if bash -n "$ROOT/install.sh" 2>/dev/null; then
  ok "bash -n install.sh"
else
  fail "bash -n install.sh"
fi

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

if bash "$ROOT/hooks/tests/test_install_hooks.sh" >/dev/null 2>&1; then
  ok "hooks/tests/test_install_hooks.sh"
else
  fail "hooks/tests/test_install_hooks.sh"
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
