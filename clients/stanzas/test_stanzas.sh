#!/usr/bin/env bash
# test_stanzas.sh — scratch smoke for the item-7 canonical texts:
# docs/persona-stanzas.draft.md (common + seven role braind-flow
# stanzas) and docs/braind-agent-canonical.draft.md (single canonical
# agent contract + per-client rendering notes).
#
# Static only: reads repo files, writes nothing outside a mktemp
# scratch dir, never talks to a daemon and never touches live state
# (no persona relearn, no installed client). Asserts the contract
# markers — plan-get first act, explicit brains / never attach,
# persona fetch, at-most-six-lines braind-flow plan, pre-exit sweep
# with refs-or-nothing-durable return — in the common stanza, in the
# canonical agent text, and (role-specific form) in each role stanza;
# asserts the persona header records the item-14 live application and
# the agent draft remains NOT LIVE; and asserts the exit marker is
# present in the applied persona seeds but not in unrendered agent
# files. Negative cases mutate
# scratch copies and must fail the same checks.
#
# Exit nonzero on any failure.
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
REPO="$(cd "$HERE/../.." && pwd)"
STANZAS="$REPO/docs/persona-stanzas.draft.md"
AGENT="$REPO/docs/braind-agent-canonical.draft.md"
PASS=0 FAIL=0

ok()  { printf '  ok  %s\n' "$*"; PASS=$((PASS + 1)); }
fail(){ printf ' FAIL %s\n' "$*" >&2; FAIL=$((FAIL + 1)); }

echo "=== braind stanza draft smoke (repo: $REPO) ==="

for f in "$STANZAS" "$AGENT"; do
  if [[ -f "$f" ]]; then ok "present: ${f#"$REPO"/}"; else fail "missing: ${f#"$REPO"/}"; fi
done
[[ -f "$STANZAS" && -f "$AGENT" ]] || { echo "=== $PASS passed, $FAIL failed ==="; exit 1; }

# Whitespace-normalized text so wrapped lines still match phrases.
norm() { tr '\n' ' ' < "$1" | sed 's/  */ /g'; }
# Section text between a "## <title>" heading and the next "## ".
section() {
  awk -v h="## $2" 'index($0, h) == 1 {on=1; next} /^## / {on=0} on {print}' "$1" | tr '\n' ' ' | sed 's/  */ /g'
}

# check_markers <label> <normalized-text> <marker>...
check_markers() {
  local label="$1" text="$2"; shift 2
  local m missing=()
  for m in "$@"; do
    case "$text" in *"$m"*) ;; *) missing+=("$m");; esac
  done
  if [[ ${#missing[@]} -eq 0 ]]; then ok "$label"; else fail "$label: missing [${missing[*]}]"; return 1; fi
}

# Core contract markers shared by the common stanza and the agent text.
CORE_MARKERS=(
  'First act' 'plan get' 'never attach' 'brains: [...]'
  'brains: ["personas"]' 'kind: "persona"' 'at most six lines'
  'nothing-durable' 'read-only'
)

check_stanzas() { # <stanzas-file>: returns nonzero on any missing marker
  local f="$1" rc=0
  check_markers "common stanza markers" "$(section "$f" 'Common stanza')" "${CORE_MARKERS[@]}" 'pre-exit sweep' || rc=1
  local role
  for role in 'Architect —' 'Implementer —' 'Junior dev —' 'Reviewer —' 'Debugger —' 'Orchestrator —' 'Analyst —'; do
    if section "$f" "$role" | grep -q 'Braind flow'; then :; else fail "role stanza present: $role"; rc=1; fi
  done
  [[ $rc -eq 0 ]] && ok "all seven role stanzas present"
  check_markers "Architect stanza"    "$(section "$f" 'Architect —')"    'discover' 'charter' 'state declare' 'plan add' 'nothing-durable' || rc=1
  check_markers "Implementer stanza"  "$(section "$f" 'Implementer —')"  'path@sha' 'learn' 'relearn' 'nothing-durable' || rc=1
  check_markers "Junior dev stanza"   "$(section "$f" 'Junior dev —')"   'First act' 'plan get' 'context pack' 'focus:' 'escalate' 'add_refs' 'nothing-durable' || rc=1
  check_markers "Reviewer stanza"     "$(section "$f" 'Reviewer —')"     'Findings, not fixes' 'ready with nits' 'relearn' 'read-only' || rc=1
  check_markers "Debugger stanza"     "$(section "$f" 'Debugger —')"     'has this failure mode been seen before' 'ruled out' 'repro' 'nothing-durable' || rc=1
  check_markers "Orchestrator stanza" "$(section "$f" 'Orchestrator —')" 'ready: true' 'plan get' 'never attach' 'target_harness' 'requested_persona' 'distill and delete' || rc=1
  check_markers "Analyst stanza"      "$(section "$f" 'Analyst —')"      'First act' 'plan get' 'investigator' 'thousand tokens' 'read-only' || rc=1
  return $rc
}

if check_stanzas "$STANZAS"; then ok "check_stanzas (real draft)"; else fail "check_stanzas (real draft)"; fi

# Single source: exactly one common-stanza heading in the draft.
n_common=$(grep -c '^## Common stanza' "$STANZAS" || true)
if [[ "$n_common" -eq 1 ]]; then ok "common stanza single-sourced (1 heading)"; else fail "common stanza headings: $n_common, expected 1"; fi

# Canonical agent text: markers inside the verbatim fence only.
fenced() { awk '/^```markdown$/{on=1; next} /^```$/{on=0} on {print}' "$1" | tr '\n' ' ' | sed 's/  */ /g'; }
check_markers "canonical agent fence markers" "$(fenced "$AGENT")" 'name: braind-agent' "${CORE_MARKERS[@]}" 'Pre-exit sweep' 'expect_status' || true
check_markers "agent draft rendering notes" "$(norm "$AGENT")" 'braind-agent.toml' 'developer_instructions' 'braind-agent-json.sh' 'ToolSearch' 'item 26' 'never reword' || true

# Gate headers: the persona stanzas were applied under the item-14
# owner decision; the canonical agent rendering remains a draft.
check_markers "gate header: ${STANZAS#"$REPO"/}" "$(norm "$STANZAS")" \
  'APPLIED TO SEEDS' '01M8WPQ4N0P43PTPNXE5846PP4' || true
check_markers "gate header: ${AGENT#"$REPO"/}" "$(norm "$AGENT")" \
  'DRAFT' 'NOT LIVE' 'item 14' || true

# The exit marker is intentionally present in the seven persona seed
# bodies after live application, but the canonical agent text has not
# been rendered into the installed Muse or Claude agent files yet.
leak=0
for f in "$REPO/clients/muse/agents/braind-agent.md" "$REPO/clients/claude-code/agents/braind-agent.md"; do
  if grep -q 'nothing-durable' "$f"; then fail "stanza marker leaked into unrendered agent file: ${f#"$REPO"/}"; leak=1; fi
done
[[ $leak -eq 0 ]] && ok "no stanza marker in unrendered live agent files"
applied=0
for f in "$REPO/personas/dev/architect.md" "$REPO/personas/dev/debugger.md" \
         "$REPO/personas/dev/implementer.md" "$REPO/personas/dev/junior_dev.md" \
         "$REPO/personas/dev/orchestrator.md" "$REPO/personas/dev/reviewer.md" \
         "$REPO/personas/research/analyst.md"; do
  if grep -q 'nothing-durable' "$f"; then applied=$((applied + 1)); else fail "stanza marker missing from applied persona seed: ${f#"$REPO"/}"; fi
done
[[ $applied -eq 7 ]] && ok "stanza marker applied in all seven persona seeds"

# Negative cases in scratch: the same checks must FAIL on mutated copies.
SCRATCH="$(mktemp -d)"; trap 'rm -rf "$SCRATCH"' EXIT
sed 's/never attach/attach freely/g' "$STANZAS" > "$SCRATCH/no-never-attach.md"
if ( check_stanzas "$SCRATCH/no-never-attach.md" ) >/dev/null 2>&1; then
  fail "negative: never-attach removal went undetected"
else
  ok "negative: never-attach removal detected"
fi
sed 's/^## Debugger —/## Fixer —/' "$STANZAS" > "$SCRATCH/no-debugger.md"
if ( check_stanzas "$SCRATCH/no-debugger.md" ) >/dev/null 2>&1; then
  fail "negative: missing Debugger stanza went undetected"
else
  ok "negative: missing Debugger stanza detected"
fi

echo
echo "=== $PASS passed, $FAIL failed ==="
[[ $FAIL -eq 0 ]]
