#!/usr/bin/env bash
# smoke.sh — sanity check for the reviewer skills and their runner.
#
# Static: bash -n on the installers, the config resolves for every reviewer,
# the canonical agent-review contract and its four alias contracts parse as
# YAML frontmatter with the right name and point at the skills/review
# procedure, the aliases are exactly what scripts/gen-aliases.sh writes, the
# seeds carry their contract, and the reviewer prompt keeps the JSON result
# format the runner parses.
# Offline: test_agent_review.py, a start → reply round trip per harness
# against fake CLIs. Nothing here calls a model or the daemon.
#
# Exit nonzero on any failure.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")" && pwd)"
REPO="$(cd "$ROOT/../.." && pwd)"
PASS=0 FAIL=0
ok()  { printf '  ok  %s\n' "$*"; PASS=$((PASS + 1)); }
fail(){ printf ' FAIL %s\n' "$*" >&2; FAIL=$((FAIL + 1)); }

echo "=== reviewer skills smoke check (root: $ROOT) ==="

for script in "$ROOT/install.sh" "$ROOT/scripts/gen-aliases.sh" "$REPO/install.sh" "$REPO/clients/muse/install.sh"; do
  if bash -n "$script" 2>/dev/null; then ok "bash -n $script"; else fail "bash -n $script"; fi
done

if out=$(AGENT_REVIEW_CONFIG="$ROOT/reviewers.toml" python3 "$ROOT/agent-review" config 2>&1) \
   && [ "$(grep -c 'harness=' <<<"$out")" = 4 ]; then
  ok "reviewers.toml resolves codex, claude, gemini, muse"
else
  fail "reviewers.toml: $out"
fi

check_frontmatter() {  # <file> <expected name or -> <must contain>
  python3 - "$@" <<'PY'
import sys
try:
    import yaml
except ImportError:
    print("PyYAML is needed to validate frontmatter (pip install pyyaml)"); sys.exit()
path, name, needle = sys.argv[1:]
text = open(path).read()
if not text.startswith("---\n") or "\n---\n" not in text[4:]:
    print("no frontmatter"); sys.exit()
try:
    keys = yaml.safe_load(text[4:].split("\n---\n", 1)[0])
except yaml.YAMLError as e:
    print("frontmatter is not valid YAML: " + str(e).replace("\n", " ")); sys.exit()
out = []
if name != "-" and keys.get("name") != name:
    out.append("name != " + name)
if name == "-" and (keys.get("kind") != "skill" or not keys.get("evidence")):
    out.append("seed needs kind: skill and evidence")
if needle not in text:
    out.append("missing " + needle)
print(", ".join(out))
PY
}
for s in agent-review codex-review claude-review gemini-review muse-review; do
  f="$ROOT/skills/$s/SKILL.md"
  [ -f "$f" ] || { fail "missing skills/$s/SKILL.md"; continue; }
  problems=$(check_frontmatter "$f" "$s" "skills/review")
  if [ -z "$problems" ]; then ok "skills/$s contract"; else fail "skills/$s: $problems"; fi
done
if drift=$("$ROOT/scripts/gen-aliases.sh" --check); then
  ok "skills/: the aliases scripts/gen-aliases.sh writes"
else
  fail "aliases differ from scripts/gen-aliases.sh (rerun it): ${drift//$'\n'/; }"
fi
for f in "$REPO"/seeds/review/*.md; do
  [ "$(basename "$f")" = README.md ] && continue
  problems=$(check_frontmatter "$f" - "title: Procedure")
  if [ -z "$problems" ]; then ok "seed $(basename "$f")"; else fail "seed $(basename "$f"): $problems"; fi
done

for needle in '"status": "questions"' '"findings"' "agent-review/result@1" "dev/reviewer" "Serena" "{{brains_json}}" 'brains: ["personas"]'; do
  if grep -qF "$needle" "$ROOT/reviewer-prompt.md"; then ok "reviewer-prompt has $needle"; else fail "reviewer-prompt lacks $needle"; fi
done

if python3 "$ROOT/test_agent_review.py" >/dev/null 2>&1; then
  ok "test_agent_review.py (offline round trips)"
else
  fail "test_agent_review.py — run it directly for details"
fi

echo
echo "=== $PASS passed, $FAIL failed ==="
[ "$FAIL" = 0 ]
