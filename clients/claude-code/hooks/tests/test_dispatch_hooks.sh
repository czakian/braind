#!/usr/bin/env bash
# S5/S6/S7 dispatch-seam tests for the Claude Code client (hooks item
# 15, scratch-installed scope; live install gated on item 14).
#
# Contract (stdin/stdout, Claude Code hook shapes):
#  - braind-dispatch-guard.sh (PreToolUse Agent|Task) verifies a
#    dispatch in a brain-enabled repo carries brain+item, a persona
#    and explicit brains scope; advisory additionalContext only.
#  - braind-planning-exit.sh (PreToolUse ExitPlanMode — the seam R2
#    proves exists on claude) injects the braind-flow checklist when
#    the plan lacks it; NEVER a permissionDecision (that would
#    auto-approve or block the native plan prompt).
#  - braind-dispatch-return.sh (PostToolUse Agent|Task) checks the
#    executor return for refs or nothing-durable/read-only.
#  - Scratch-installed proof: plugin copied to temp dir, scratch
#    HOME/.claude/settings.json wires the COPIED scripts, the bare
#    agent is installed into scratch ~/.claude/agents, and commands
#    are read back from scratch settings and executed. Zero writes
#    to any live config (HOME is the temp dir throughout).
set -uo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
SCRIPTS="$HERE/../scripts"
GUARD="$SCRIPTS/braind-dispatch-guard.sh"
PLANX="$SCRIPTS/braind-planning-exit.sh"
RET="$SCRIPTS/braind-dispatch-return.sh"
PASS=0; FAIL=0
ok(){ printf '  ok  %s\n' "$*"; PASS=$((PASS+1)); }
fail(){ printf ' FAIL %s\n' "$*" >&2; FAIL=$((FAIL+1)); }
check(){ if [[ $2 -eq 0 ]]; then ok "$1"; else fail "$1"; fi; }
TMP=$(mktemp -d); trap 'rm -rf "$TMP"' EXIT
export HOME="$TMP/home"; mkdir -p "$HOME" "$TMP/ws/.braind" "$TMP/neutral" "$TMP/ws/sub"
printf 'name = "braind"\n' > "$TMP/ws/.braind/brain.toml"
run_hook(){ OUT=$(printf '%s' "$2" | bash "$1" 2>/dev/null); EC=$?; }
ctx(){ printf '%s' "$OUT" | jq -r '.hookSpecificOutput.additionalContext // empty' 2>/dev/null; }
agent_call(){ jq -n --arg cwd "$1" --arg st "$2" --arg p "$3" \
  '{hook_event_name:"PreToolUse",cwd:$cwd,tool_name:"Agent",tool_input:{subagent_type:$st,prompt:$p}}'; }
GOOD='Assignment: brain plan/braind-hooks, item 15. First act plan get via mcp__brains__plan. Persona: Implementer. Explicit brains: ["plan/braind-hooks"]; never attach.'

# --- guard
run_hook "$GUARD" "$(agent_call "$TMP/ws/sub" braind-agent "$GOOD")"
check "guard exits 0" $EC
[[ -z "$OUT" ]]; check "guard silent for compliant braind-agent dispatch" $?
run_hook "$GUARD" "$(agent_call "$TMP/ws" braind-agent "Fix the flaky test.")"
C=$(ctx); [[ "$C" == *'brain+item'* && "$C" == *'persona'* && "$C" == *'brains'* ]]; check "guard names missing fields for bare braind-agent dispatch" $?
[[ "$C" == *'pre-exit sweep'* ]]; check "guard carries pre-exit sweep line" $?
[[ -z $(printf '%s' "$OUT" | jq -r '.hookSpecificOutput.permissionDecision // empty' 2>/dev/null) ]]; check "guard never sets permissionDecision" $?
run_hook "$GUARD" "$(agent_call "$TMP/ws" braind:braind-agent "$GOOD")"
[[ -z "$OUT" ]]; check "guard silent for namespaced braind:braind-agent compliant dispatch" $?
run_hook "$GUARD" "$(agent_call "$TMP/ws" general-purpose 'Use mcp__plugin_braind_brains__plan: brain plan/x item 3, persona Reviewer, brains: ["plan/x"], never attach')"
[[ -z "$OUT" ]]; check "guard silent for compliant non-braind dispatch (plugin tool spelling)" $?
run_hook "$GUARD" "$(agent_call "$TMP/neutral" general-purpose "Summarize.")"
[[ -z "$OUT" ]]; check "guard silent outside brain repo" $?
run_hook "$GUARD" 'garbage'
[[ $EC -eq 0 && -z "$OUT" ]]; check "guard fail-open on malformed input" $?

# --- planning exit
plan_call(){ jq -n --arg cwd "$1" --arg p "$2" '{hook_event_name:"PreToolUse",cwd:$cwd,tool_name:"ExitPlanMode",tool_input:{plan:$p}}'; }
run_hook "$PLANX" "$(plan_call "$TMP/ws" 'Plan: 1. refactor parser 2. ship it')"
C=$(ctx); [[ "$C" == *'Braind-flow checklist'* && "$C" == *'brain+item'* && "$C" == *'persona'* && "$C" == *'pre-exit sweep'* && "$C" == *'nothing-durable'* ]]
check "planning-exit injects braind-flow checklist in brain repo" $?
[[ -z $(printf '%s' "$OUT" | jq -r '.hookSpecificOutput.permissionDecision // empty' 2>/dev/null) ]]; check "planning-exit never sets permissionDecision (native approval preserved)" $?
[[ $(printf '%s' "$OUT" | jq -r '.hookSpecificOutput.hookEventName // empty') == PreToolUse ]]; check "planning-exit hookEventName" $?
run_hook "$PLANX" "$(plan_call "$TMP/ws" 'Plan: dispatch plan/braind-hooks item 15, persona Implementer, brains explicit, pre-exit sweep, refs or nothing-durable returns')"
[[ -z "$OUT" ]]; check "planning-exit silent when plan already carries braind flow" $?
run_hook "$PLANX" "$(plan_call "$TMP/neutral" 'Plan: refactor')"
[[ -z "$OUT" ]]; check "planning-exit silent outside brain repo" $?
run_hook "$PLANX" "$(plan_call "$TMP/ws" '')"
[[ $EC -eq 0 && -z "$OUT" ]]; check "planning-exit fail-open on empty plan" $?
# token proxy: checklist stays thin (<200 proxy tokens, ceil chars/4)
run_hook "$PLANX" "$(plan_call "$TMP/ws" 'Plan: refactor')"
TOK=$(ctx | python3 -c 'import sys,math; print(math.ceil(len(sys.stdin.read())/4))')
[[ $TOK -lt 200 ]]; check "planning-exit checklist <200 proxy tokens ($TOK)" $?

# --- return check
ret_payload(){ jq -n --arg cwd "$1" --arg r "$2" '{hook_event_name:"PostToolUse",cwd:$cwd,tool_name:"Agent",tool_response:$r}'; }
run_hook "$RET" "$(ret_payload "$TMP/ws" 'Done. Refs: plan/braind-hooks:items:15')"
[[ -z "$OUT" ]]; check "return silent when return carries item ref" $?
run_hook "$RET" "$(ret_payload "$TMP/ws" 'nothing durable — read-only investigation.')"
[[ -z "$OUT" ]]; check "return silent for explicit nothing-durable" $?
run_hook "$RET" "$(ret_payload "$TMP/ws" 'All finished!')"
[[ $(ctx) == *'pre-exit sweep'* ]]; check "return flags bare return" $?
run_hook "$RET" "$(ret_payload "$TMP/neutral" 'All finished!')"
[[ -z "$OUT" ]]; check "return silent outside brain repo" $?

# --- scratch-installed proof
PLUGIN="$TMP/plugin"; cp -r "$HERE/../.." "$PLUGIN"
mkdir -p "$HOME/.claude/agents"
# Bare-agent refresh, scratch only (the README step, into temp HOME).
install -D -m644 "$PLUGIN/agents/braind-agent.md" "$HOME/.claude/agents/braind-agent.md"
cmp -s "$PLUGIN/agents/braind-agent.md" "$HOME/.claude/agents/braind-agent.md"
check "scratch bare agent copy byte-identical to plugin source (refresh proof)" $?
# Canonical draft render into scratch (extracted fence; proves the
# future refresh source, installed nowhere live, item-14 gated).
DRAFT="$HERE/../../../../docs/braind-agent-canonical.draft.md"
awk '/^```markdown$/{on=1;next} /^```$/{on=0} on{print}' "$DRAFT" > "$TMP/canonical-render.md"
grep -q 'nothing-durable' "$TMP/canonical-render.md"; check "scratch canonical render carries nothing-durable return" $?
! grep -q 'nothing-durable' "$HOME/.claude/agents/braind-agent.md"
check "installed scratch agent is still pre-canonical text (gate intact)" $?
# Scratch settings wiring the copied scripts.
python3 - "$PLUGIN" "$HOME/.claude/settings.json" <<'PY'
import json,sys
p,out=sys.argv[1],sys.argv[2]
def grp(matcher,script): return {"matcher":matcher,"hooks":[{"type":"command","command":f'"{p}/hooks/scripts/{script}"'}]}
json.dump({"hooks":{
 "PreToolUse":[grp("Agent|Task","braind-dispatch-guard.sh"),grp("ExitPlanMode","braind-planning-exit.sh")],
 "PostToolUse":[grp("Agent|Task","braind-dispatch-return.sh")]}},open(out,"w"),indent=2)
PY
cmd_for(){ python3 - "$HOME/.claude/settings.json" "$1" "$2" <<'PY'
import json,sys
s=json.load(open(sys.argv[1]))
for g in s["hooks"].get(sys.argv[2],[]):
    for h in g["hooks"]:
        if sys.argv[3] in h["command"]: print(h["command"])
PY
}
GCMD=$(cmd_for PreToolUse braind-dispatch-guard.sh); PCMDX=$(cmd_for ExitPlanMode braind-planning-exit.sh); PCMDX=$(cmd_for PreToolUse braind-planning-exit.sh); RCMD=$(cmd_for PostToolUse braind-dispatch-return.sh)
[[ "$GCMD" == *"$PLUGIN"* && "$PCMDX" == *"$PLUGIN"* && "$RCMD" == *"$PLUGIN"* ]]; check "scratch settings reference copied plugin scripts only" $?
OUT=$(agent_call "$TMP/ws" braind-agent "Go." | bash -c "$GCMD" 2>/dev/null)
[[ $(ctx) == *'brain+item'* ]]; check "installed guard flags missing run-specifics" $?
OUT=$(plan_call "$TMP/ws" 'Plan: do stuff' | bash -c "$PCMDX" 2>/dev/null)
[[ $(ctx) == *'Braind-flow checklist'* ]]; check "installed planning-exit injects checklist" $?
OUT=$(agent_call "$TMP/ws" braind-agent "$GOOD" | bash -c "$GCMD" 2>/dev/null)
[[ -z "$OUT" ]]; check "installed guard silent for compliant dispatch" $?
OUT=$(ret_payload "$TMP/ws" 'Done.' | bash -c "$RCMD" 2>/dev/null)
[[ $(ctx) == *'pre-exit sweep'* ]]; check "installed return-check flags bare return" $?

echo "=== $PASS passed, $FAIL failed ==="
[[ $FAIL -eq 0 ]]
