#!/usr/bin/env bash
# S5/S6/S7 dispatch-seam tests for the Muse client (hooks item 15,
# scratch-installed scope; live install gated on item 14).
#
# Contract (stdin/stdout, Muse hook shapes):
#  - braind-dispatch-guard.sh (PreToolUse subagent_spawn) verifies a
#    dispatch in a brain-enabled repo carries brain+item, a persona and
#    explicit brains scope; missing fields are named in advisory
#    additionalContext (never a permissionDecision). Compliant and
#    out-of-scope dispatches are silent. Muse has no planning-exit
#    event (R2: S5 NONE-proven), so the guard text is the text fallback
#    and must carry the pre-exit sweep / refs-or-nothing-durable line.
#  - braind-dispatch-return.sh (PostToolUse subagent_spawn) checks the
#    executor return for braind refs or an explicit
#    nothing-durable/read-only result; otherwise advisory context.
#  - Scratch-installed proof: the client tree is copied to a temp
#    checkout, installed into a temp settings file (stubbed muse CLI),
#    and the commands ARE READ BACK from that settings file and
#    executed — never the repo scripts directly, never live config.
set -uo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
SCRIPTS="$HERE/../scripts"
GUARD="$SCRIPTS/braind-dispatch-guard.sh"
RET="$SCRIPTS/braind-dispatch-return.sh"
PASS=0; FAIL=0
ok(){ printf '  ok  %s\n' "$*"; PASS=$((PASS+1)); }
fail(){ printf ' FAIL %s\n' "$*" >&2; FAIL=$((FAIL+1)); }
check(){ if [[ $2 -eq 0 ]]; then ok "$1"; else fail "$1"; fi; }
TMP=$(mktemp -d); trap 'rm -rf "$TMP"' EXIT
mkdir -p "$TMP/ws/.braind" "$TMP/neutral" "$TMP/ws/sub"
printf 'name = "braind"\n' > "$TMP/ws/.braind/brain.toml"
run_hook(){ OUT=$(printf '%s' "$2" | bash "$1" 2>/dev/null); EC=$?; }
ctx(){ printf '%s' "$OUT" | jq -r '.hookSpecificOutput.additionalContext // empty' 2>/dev/null; }
spawn(){ # cwd, subagent_type, objective, [role]
  jq -n --arg cwd "$1" --arg st "$2" --arg ob "$3" --arg role "${4:-}" \
    '{hook_event_name:"PreToolUse",cwd:$cwd,tool_name:"subagent_spawn",tool_input:{subagent_type:$st,objective:$ob,role:$role}}'
}
GOOD='Assignment: brain plan/braind-hooks, item 15. First act plan get. Persona: Implementer. Explicit brains: ["plan/braind-hooks","personas"]; never attach. Pre-exit sweep; return refs.'

# --- guard: compliant braind-agent dispatch is silent
run_hook "$GUARD" "$(spawn "$TMP/ws/sub" braind-agent "$GOOD")"
check "guard exits 0" $EC
[[ -z "$OUT" ]]; check "guard silent for compliant braind-agent dispatch" $?

# --- guard: braind-agent type no longer silent-exits without run-specifics
run_hook "$GUARD" "$(spawn "$TMP/ws" braind-agent "Fix the flaky test please.")"
C=$(ctx); [[ -n "$C" ]]; check "guard nudges braind-agent dispatch missing run-specifics" $?
[[ "$C" == *'brain+item'* && "$C" == *'persona'* && "$C" == *'brains'* ]]; check "guard names all missing fields (brain+item/persona/brains)" $?
[[ "$C" == *'pre-exit sweep'* && "$C" == *'nothing-durable'* ]]; check "guard carries pre-exit sweep text fallback (S5 muse: no event)" $?
[[ -z $(printf '%s' "$OUT" | jq -r '.hookSpecificOutput.permissionDecision // empty' 2>/dev/null) ]]; check "guard never sets permissionDecision (advisory)" $?

# --- guard: partial carry names only the missing field
run_hook "$GUARD" "$(spawn "$TMP/ws" general-purpose 'brain plan/braind-hooks item 9 via mcp__brains.plan; explicit brains: ["plan/braind-hooks"], never attach')"
C=$(ctx); [[ "$C" == *'persona'* ]]; check "guard names missing persona only-case" $?
[[ "$C" != *'missing: brain+item'* ]]; check "guard does not re-flag carried brain+item" $?

# --- guard: persona via role field counts
run_hook "$GUARD" "$(spawn "$TMP/ws" general-purpose 'brain plan/braind-hooks item 9 via mcp__brains.plan; brains: ["plan/braind-hooks"]' 'Implementer')"
[[ -z "$OUT" ]]; check "guard silent when role carries the persona title" $?

# --- guard: bare non-braind dispatch in brain repo nudged (pre-existing)
run_hook "$GUARD" "$(spawn "$TMP/ws" general-purpose "Summarize this README.")"
[[ -n $(ctx) ]]; check "guard nudges bare dispatch in brain repo" $?

# --- guard: out of brain scope is silent; fail-open shapes silent
run_hook "$GUARD" "$(spawn "$TMP/neutral" general-purpose "Summarize this README.")"
[[ -z "$OUT" ]]; check "guard silent outside brain-enabled repo" $?
run_hook "$GUARD" 'not json'
[[ $EC -eq 0 && -z "$OUT" ]]; check "guard fail-open on malformed input" $?
run_hook "$GUARD" '{"tool_input":{}}'
[[ $EC -eq 0 && -z "$OUT" ]]; check "guard fail-open on missing prompt" $?

# --- return check: refs pass, nothing-durable passes, bare return flagged
ret_payload(){ jq -n --arg cwd "$1" --arg r "$2" '{hook_event_name:"PostToolUse",cwd:$cwd,tool_name:"subagent_spawn",tool_response:$r}'; }
run_hook "$RET" "$(ret_payload "$TMP/ws" 'Done. Record: plan/braind-hooks:01M8D1GQAQE73ABM0445141XT7')"
[[ -z "$OUT" ]]; check "return silent when executor returns a record ref" $?
run_hook "$RET" "$(ret_payload "$TMP/ws" 'Read-only review; nothing-durable produced.')"
[[ -z "$OUT" ]]; check "return silent for explicit nothing-durable/read-only" $?
run_hook "$RET" "$(ret_payload "$TMP/ws" 'All done, everything works now.')"
C=$(ctx); [[ "$C" == *'pre-exit sweep'* && "$C" == *'nothing-durable'* ]]; check "return flags bare return with sweep check" $?
run_hook "$RET" "$(ret_payload "$TMP/neutral" 'All done.')"
[[ -z "$OUT" ]]; check "return silent outside brain-enabled repo" $?
run_hook "$RET" "$(ret_payload "$TMP/ws" '')"
[[ $EC -eq 0 && -z "$OUT" ]]; check "return fail-open on empty response" $?

# --- scratch-installed proof: copied checkout -> scratch settings ->
#     commands read back from settings and executed (item 15).
SCRATCH="$TMP/checkout"; mkdir -p "$SCRATCH/clients" "$TMP/bin"
cp -r "$HERE/../.." "$SCRATCH/clients/muse"
printf '#!/bin/bash\nexit 0\n' > "$TMP/bin/muse"; chmod +x "$TMP/bin/muse"
SETTINGS="$TMP/settings.json"; printf '{}\n' > "$SETTINGS"
PATH="$TMP/bin:$PATH" MUSE_SETTINGS="$SETTINGS" bash "$SCRATCH/clients/muse/install.sh" --hooks >"$TMP/install.log" 2>&1
check "scratch install --hooks exits 0" $?
cmd_for(){ python3 - "$SETTINGS" "$1" "$2" <<'PY'
import json,sys
s=json.load(open(sys.argv[1])); ev,script=sys.argv[2],sys.argv[3]
for g in (s.get("hooks") or {}).get(ev,[]):
    for h in g.get("hooks",[]):
        if script in h.get("command",""): print(h["command"]); sys.exit()
PY
}
GCMD=$(cmd_for PreToolUse braind-dispatch-guard.sh)
RCMD=$(cmd_for PostToolUse braind-dispatch-return.sh)
[[ -n "$GCMD" && "$GCMD" == *"$SCRATCH"* ]]; check "scratch settings carry installed guard command (scratch path)" $?
[[ -n "$RCMD" && "$RCMD" == *"$SCRATCH"* ]]; check "scratch settings carry installed return-check command (no --rustfmt-hook needed)" $?
OUT=$(spawn "$TMP/ws" braind-agent "Do the thing." | bash -c "$GCMD" 2>/dev/null)
[[ $(ctx) == *'brain+item'* ]]; check "installed guard (via settings command) flags missing run-specifics" $?
OUT=$(spawn "$TMP/ws" braind-agent "$GOOD" | bash -c "$GCMD" 2>/dev/null)
[[ -z "$OUT" ]]; check "installed guard silent for compliant dispatch" $?
OUT=$(ret_payload "$TMP/ws" 'Finished.' | bash -c "$RCMD" 2>/dev/null)
[[ $(ctx) == *'pre-exit sweep'* ]]; check "installed return-check flags bare return" $?
[[ $(cmd_for PostToolUse rustfmt-on-write.sh) == "" ]]; check "rustfmt still excluded from plain --hooks" $?

# --- canonical text fallback: render the item-7 draft fence into a
#     scratch agent file (extracted, never forked/committed) and
#     assert the sweep/return contract is in the rendered copy.
DRAFT="$HERE/../../../../docs/braind-agent-canonical.draft.md"
awk '/^```markdown$/{on=1;next} /^```$/{on=0} on{print}' "$DRAFT" > "$TMP/rendered-agent.md"
[[ $(tr '\n' ' ' < "$TMP/rendered-agent.md") == *'Pre-exit sweep'* && $(cat "$TMP/rendered-agent.md") == *'never attach'* ]]
check "scratch-rendered canonical agent carries pre-exit sweep + never attach" $?
! grep -q 'nothing-durable' "$HERE/../../agents/braind-agent.md"
check "live muse agent file unchanged by draft (item-14 gate intact)" $?

echo "=== $PASS passed, $FAIL failed ==="
[[ $FAIL -eq 0 ]]
