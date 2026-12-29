#!/usr/bin/env bash
# smoke.sh — sanity check for the braind pi client.
#
# Reads repo files, previews the agents installer and uses only a mktemp
# scratch dir, never talks to a daemon and never touches live state
# (no `pi install`, no mcp.json writes). Asserts:
# - package.json is valid JSON whose pi manifest paths exist;
# - the eleven skill stubs carry exactly name + description, point at
#   the skills/braind procedure, name the pi tool identifiers
#   mcp__brains__<verb>, and use pi skill-command headers
#   (# /skill:<name>) — no codex $spellings, no Muse spellings;
# - the extension imports the current SDK scope, arms on
#   session_start, injects on before_agent_start, and stays
#   daemon-free (no MCP/registration calls, no subprocess, no
#   network); the bus seam sentence matches SEAM_POINTER_TEXT in
#   crates/braind/src/bus.rs byte-for-byte;
# - the agent frontmatter name/description match the item-7
#   canonical text and the agent body contains the canonical fence
#   body verbatim;
# - the repo installers wire pi (agents AGENTS.md link, root
#   register_harness/config/detect/skills/hint branches).
#
# Exit nonzero on any failure.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
REPO="$(cd "$ROOT/../.." && pwd)"
PASS=0 FAIL=0
SKILLS=(attach create-brain create-skill decide detach discover forget learn prove-rs relearn scheme)

ok()  { printf '  ok  %s\n' "$*"; PASS=$((PASS + 1)); }
fail(){ printf ' FAIL %s\n' "$*" >&2; FAIL=$((FAIL + 1)); }

echo "=== braind pi client smoke check (root: $ROOT) ==="

for script in "$ROOT/install.sh" "$ROOT/scripts/smoke.sh"; do
  if bash -n "$script" 2>/dev/null; then ok "bash -n ${script#"$REPO"/}"; else fail "bash -n ${script#"$REPO"/}"; fi
done
[ -x "$ROOT/install.sh" ] && ok "install.sh executable" || fail "install.sh not executable"

py() { python3 - "$@"; }

# --- package.json manifest ---
manifest_problems="$(py "$ROOT/package.json" <<'PY'
import json, os, sys
probs = []
try:
    with open(sys.argv[1], encoding="utf-8") as f:
        doc = json.load(f)
except Exception as e:
    print("invalid JSON: %s" % e); raise SystemExit
root = os.path.dirname(sys.argv[1])
pi = doc.get("pi")
if not isinstance(pi, dict):
    print("missing pi manifest"); raise SystemExit
for key in ("extensions", "skills"):
    vals = pi.get(key)
    if not isinstance(vals, list) or not vals:
        probs.append("pi.%s missing/empty" % key); continue
    for v in vals:
        if not os.path.exists(os.path.join(root, v)):
            probs.append("pi.%s path missing: %s" % (key, v))
sub = pi.get("subagents", {})
agents = sub.get("agents") if isinstance(sub, dict) else None
if not isinstance(agents, list) or not agents:
    probs.append("pi.subagents.agents missing/empty")
else:
    for v in agents:
        if not os.path.isdir(os.path.join(root, v)):
            probs.append("pi.subagents.agents dir missing: %s" % v)
if "pi-package" not in doc.get("keywords", []):
    probs.append("keywords lacks pi-package")
print("; ".join(probs))
PY
)"
if [ -z "$manifest_problems" ]; then ok "package.json manifest"; else fail "package.json manifest: $manifest_problems"; fi

# --- skill stubs ---
frontmatter() {
  py "$@" <<'PY'
import sys
try:
    import yaml
except ImportError:
    print("PyYAML is needed to validate frontmatter (pip install pyyaml)"); sys.exit()
path, name = sys.argv[1], sys.argv[2]
text = open(path, encoding="utf-8").read()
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
    out.append("name != " + name + " (pi prefers names matching the directory)")
desc = keys.get("description")
if not isinstance(desc, str) or not desc.strip():
    out.append("description missing")
elif len(desc) > 1024:
    out.append("description exceeds the 1024-char Agent Skills cap")
extra = sorted(set(keys) - {"name", "description"})
if extra:
    out.append("non-minimal keys present: " + ",".join(extra))
if "skills/braind" not in text:
    out.append("does not point at the skills/braind procedure")
if 'kind: "skill"' not in text:
    out.append('missing filter {kind: "skill"}')
if 'view: "record"' not in text:
    out.append('missing think {ref, view: "record"} follow')
if "mcp__brains__think" not in text:
    out.append("missing pi tool identifier mcp__brains__think")
if "mcp__brains." in text:
    out.append("contains the Muse spelling mcp__brains.<verb>")
if "# /skill:" + name not in text:
    out.append("missing pi skill header # /skill:" + name)
if "# $" in text:
    out.append("contains a codex $skill header")
if "codex mcp add" in text:
    out.append("contains a codex MCP registration line")
print("; ".join(out))
PY
}
for s in "${SKILLS[@]}"; do
  f="$ROOT/skills/$s/SKILL.md"
  if [[ ! -f "$f" ]]; then fail "missing skills/$s/SKILL.md"; continue; fi
  missing=$(frontmatter "$f" "$s")
  if [[ -z "$missing" ]]; then ok "skills/$s"; else fail "skills/$s: $missing"; fi
done
if grep -q "pi mcp add brains --env BRAIND_HOME=<braind home> -- braind shim --harness pi" "$ROOT/skills/learn/SKILL.md"; then
  ok "learn carries the pi registration line"
else
  fail "learn lacks the pi registration line"
fi

# --- extension ---
EXT="$ROOT/extensions/braind.ts"
ext_missing=()
for marker in '@earendil-works/pi-coding-agent' '"session_start"' '"before_agent_start"' 'customType: "braind-pointer"' 'mcp__brains__<verb>' 'bus digest/inbox'; do
  grep -qF -- "$marker" "$EXT" || ext_missing+=("$marker")
done
for banned in 'registerMcpServer' 'registerTool' 'registerCommand' 'spawn' 'exec(' 'fetch(' '127.0.0.1' 'localhost' 'braind connect' 'require('; do
  if grep -qF -- "$banned" "$EXT"; then ext_missing+=("banned (seam law): $banned"); fi
done
if [ ${#ext_missing[@]} -eq 0 ]; then ok "extension markers + seam law"; else fail "extension: missing [${ext_missing[*]}]"; fi

seam_check="$(py "$EXT" "$REPO/crates/braind/src/bus.rs" <<'PY'
import re, sys
ext = open(sys.argv[1], encoding="utf-8").read()
bus = open(sys.argv[2], encoding="utf-8").read()
m = re.search(r'pub const SEAM_POINTER_TEXT: &str = "(.*?)";', bus)
if not m:
    print("SEAM_POINTER_TEXT not found in bus.rs"); raise SystemExit
# Rust string: unescape \" only (the constant has no other escapes).
seam = m.group(1).replace('\\"', '"')
# Extension string: strip the TS concatenation to recover the literal.
lits = re.findall(r'"((?:[^"\\]|\\.)*)"', ext)
joined = "".join(s.replace('\\"', '"') for s in lits)
print("" if seam in joined else "bus seam sentence differs from SEAM_POINTER_TEXT")
PY
)"
if [ -z "$seam_check" ]; then ok "extension seam sentence matches bus.rs"; else fail "extension: $seam_check"; fi

# --- agent: canonical rendering ---
agent_check="$(py "$ROOT/agents/braind-agent.md" "$REPO/docs/braind-agent-canonical.draft.md" <<'PY'
import re, sys
agent = open(sys.argv[1], encoding="utf-8").read()
canon = open(sys.argv[2], encoding="utf-8").read()
out = []
m = re.search(r"```markdown\n(.*?)```", canon, re.DOTALL)
if not m:
    print("canonical fence not found"); raise SystemExit
fence = m.group(1)
fm = re.match(r"---\n(.*?)\n---\n", fence, re.DOTALL)
if not fm:
    print("canonical fence frontmatter not found"); raise SystemExit
canon_fm, canon_body = fm.group(1), fence[fm.end():]
desc = re.search(r'^description: (.*)$', canon_fm, re.MULTILINE).group(1)
if "name: braind-agent" not in agent.split("---", 2)[1]:
    out.append("frontmatter name != braind-agent")
if desc not in agent:
    out.append("frontmatter description differs from canonical")
if canon_body not in agent:
    out.append("canonical fence body not verbatim in agent file")
for marker in ("pi-subagents", "mcp__brains__", "pi mcp add brains", "never attach"):
    if marker not in agent:
        out.append("pi wrapping lacks: " + marker)
for tool in ("mcp:brains/think", "mcp:brains/learn", "mcp:brains/plan", "mcp:brains/bus"):
    if tool not in agent:
        out.append("tools allowlist lacks: " + tool)
print("; ".join(out))
PY
)"
if [ -z "$agent_check" ]; then ok "agent canonical rendering"; else fail "agent: $agent_check"; fi

# --- repo installer wiring ---
wiring_missing=()
# Verify the planned link, independently of how the installer stores paths.
check_pi_link() (
  local scratch plan
  scratch="$(mktemp -d)" || exit 1
  trap 'rm -rf -- "$scratch"' EXIT
  scratch="$(cd "$scratch" && pwd -P)" || exit 1
  plan="$(HOME="$scratch" PI_CODING_AGENT_DIR="$scratch/custom pi" \
    "$REPO/clients/agents/install.sh" --dry-run)" || exit 1
  grep -Fxq "  would link $scratch/custom pi/AGENTS.md -> $scratch/.agents/AGENTS.md" <<<"$plan"
)
check_pi_link || wiring_missing+=("agents installer did not plan the redirected Pi symlink")
grep -qF 'pi)' "$REPO/install.sh" || wiring_missing+=("root install.sh lacks a pi branch")
grep -qF 'PI_AGENT_DIR_EFF' "$REPO/install.sh" || wiring_missing+=("root install.sh lacks PI_AGENT_DIR_EFF")
grep -qF 'clients/pi/install.sh' "$REPO/install.sh" || wiring_missing+=("root install.sh never invokes clients/pi/install.sh")
grep -qF 'pi mcp add brains' "$REPO/install.sh" || wiring_missing+=("root install.sh lacks a pi mcp hint/registration")
if [ ${#wiring_missing[@]} -eq 0 ]; then ok "repo installer wiring"; else fail "wiring: missing [${wiring_missing[*]}]"; fi

echo
echo "=== $PASS passed, $FAIL failed ==="
[[ $FAIL -eq 0 ]]
