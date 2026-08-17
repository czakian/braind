#!/usr/bin/env bash
# smoke.sh — quick sanity check for the braind Claude Code plugin.
# Checks: bash -n on hook scripts, JSON validity of manifests, command stubs.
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

# ── 4. command files present ─────────────────────────────────────────────────
echo
echo "-- command files"
for cmd in learn think relearn forget brains brain-export brain-import seed dev; do
    f="$PLUGIN_ROOT/commands/${cmd}.md"
    if [[ -f "$f" ]]; then
        ok "command file: commands/$cmd.md"
    else
        fail "missing command file: commands/$cmd.md"
    fi
done

# ── Summary ──────────────────────────────────────────────────────────────────
echo
echo "=== results: $PASS passed, $FAIL failed ==="
[[ $FAIL -eq 0 ]]
