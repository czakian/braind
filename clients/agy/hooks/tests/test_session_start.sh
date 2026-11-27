#!/usr/bin/env bash
# Behavioral tests for the braind agy S1 pointer hook (plan item 25).
# Pure stdin/stdout contract tests against agy 1.5.18 hook shapes proven
# by the item-22 fired probes (/tmp/agyprobe22 SUMMARY.md; fact
# plan/braind-hooks:01M8E46Q1NM54ZD51ASDM6ES76):
#  - camelCase payloads with hookEventName; SessionStart and
#    PreInvocation return {"injectSteps":[{"systemMessage":
#    {"systemMessage": ...}}]}; systemMessage is model-visible and
#    persists, userMessage CLOBBERS Stop's lastUserInput, so S1 must
#    use systemMessage only.
#  - SessionStart does NOT fire on --conversation resume (run
#    N1-resume); PreInvocation fires there with invocationNum reset to
#    0 and initialNumSteps=6, versus initialNumSteps=1 on every fresh
#    invocationNum==0 PreInvocation in the probes. The PreInvocation
#    arm is therefore resume cover only: invocationNum==0 (number) AND
#    initialNumSteps>1 (number). A fresh session gets exactly one
#    pointer, from SessionStart; the per-prompt tier stays omitted.
#  - Fail-open is asserted on STDOUT (muse lesson): no jq / garbage /
#    empty / wrong hookEventName = exit 0 with EMPTY stdout.
#  - Token budget: counts use the pinned proxy ceil(chars/4) (muse
#    test convention), reported in the run. S1+S2 combined must stay
#    <300 proxy tokens; S2 (Stop, item 29) is not shipped yet, so this
#    asserts S1 <150 — at most half the combined budget — and reports
#    the headroom left for S2.
set -uo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
SS="$HERE/../scripts/braind-session-start.sh"
PASS=0; FAIL=0
ok(){ printf '  ok  %s\n' "$*"; PASS=$((PASS+1)); }
fail(){ printf ' FAIL %s\n' "$*" >&2; FAIL=$((FAIL+1)); }
check(){ if [[ $2 -eq 0 ]]; then ok "$1"; else fail "$1"; fi; }
run_hook(){ OUT=$(printf '%s' "$1" | bash "$SS" 2>/dev/null); EC=$?; }
ptokens(){ python3 -c 'import sys,math; s=sys.stdin.read(); print(math.ceil(len(s)/4))'; }
pointer_of(){ printf '%s' "$1" | jq -r '.injectSteps[0].systemMessage.systemMessage // empty' 2>/dev/null; }

[[ -f "$SS" ]]; check "hook script exists" $?
bash -n "$SS" 2>/dev/null; check "bash -n hook script" $?

SS_PAYLOAD='{"artifactDirectoryPath":"/tmp/a","conversationId":"c1","cwd":"/tmp","hookEventName":"SessionStart","lastUserInput":"hi","modelName":"gemini-3.8-flash-low","transcriptPath":"/tmp/t.jsonl","workspacePaths":["/tmp"]}'
PI_RESUME='{"artifactDirectoryPath":"/tmp/a","conversationId":"c1","cwd":"/tmp","hookEventName":"PreInvocation","initialNumSteps":6,"invocationNum":0,"lastUserInput":"again","modelName":"gemini-3.8-flash-low","transcriptPath":"/tmp/t.jsonl","workspacePaths":["/tmp"]}'

# --- SessionStart: exactly one systemMessage injectStep, subordinated
run_hook "$SS_PAYLOAD"
check "session-start exits 0" $EC
[[ $(printf '%s' "$OUT" | jq -se 'length==1' 2>/dev/null) == "true" ]]; check "session-start emits exactly one JSON value" $?
[[ $(printf '%s' "$OUT" | jq -r '.injectSteps | length' 2>/dev/null) == "1" ]]; check "exactly 1 injectStep" $?
[[ $(printf '%s' "$OUT" | jq -r '.injectSteps[0] | keys | join(",")' 2>/dev/null) == "systemMessage" ]]; check "injectStep is systemMessage only (never userMessage)" $?
PTR=$(pointer_of "$OUT")
[[ -n "$PTR" ]]; check "systemMessage pointer text present" $?
[[ "$PTR" == *'`brains`'* && "$PTR" == *'call_mcp_tool'* && "$PTR" == *'ServerName: brains'* ]]; check "pointer names brains via probe-proven call_mcp_tool/ServerName spelling" $?
[[ "$PTR" == *'ToolName'* && "$PTR" == *'think'* && "$PTR" == *'learn'* && "$PTR" == *'relearn'* && "$PTR" == *'forget'* && "$PTR" == *'plan/state'* ]]; check "pointer names probe-proven ToolName verbs (think/learn/...)" $?
[[ "$PTR" != *'mcp__brains'* ]]; check "pointer carries no foreign mcp__brains spelling" $?
[[ "$PTR" == *'subordinate'* && "$PTR" == *'forbids tools'* && "$PTR" == *'read-only'* && "$PTR" == *'structured'* && "$PTR" == *'ignore'* ]]; check "pointer subordinate: no-tools/read-only/exact-or-structured switches it off" $?
[[ "$PTR" == *'before substantial work'* && "$PTR" == *'durable'* ]]; check "pointer: think-before-substantial-work / learn-when-durable" $?
[[ "$PTR" == *'unavailable'* && "$PTR" == *'note it once'* ]]; check "pointer: tools-unavailable = proceed + note once" $?
SSTOK=$(printf '%s' "$PTR" | ptokens)
echo "  token proxy (ceil chars/4): S1=$SSTOK; S1+S2 budget <300 leaves $((300-SSTOK)) for S2 (item 29, unshipped)"
[[ $SSTOK -lt 150 ]]; check "S1 <150 proxy tokens ($SSTOK), at most half the S1+S2 <300 budget" $?

# --- PreInvocation resume cover: identical pointer, gated
run_hook "$PI_RESUME"
check "preinvocation(resume) exits 0" $EC
[[ $(printf '%s' "$OUT" | jq -r '.injectSteps | length' 2>/dev/null) == "1" ]]; check "preinvocation(resume) exactly 1 injectStep" $?
[[ $(pointer_of "$OUT") == "$PTR" ]]; check "preinvocation(resume) pointer identical to SessionStart pointer" $?

# fresh PreInvocation (SessionStart already fired) and later
# invocations must NOT re-inject: one pointer per session/process.
for P in \
  '{"hookEventName":"PreInvocation","invocationNum":0,"initialNumSteps":1}' \
  '{"hookEventName":"PreInvocation","invocationNum":1,"initialNumSteps":3}' \
  '{"hookEventName":"PreInvocation","invocationNum":2,"initialNumSteps":6}' \
  '{"hookEventName":"PreInvocation","invocationNum":"0","initialNumSteps":6}' \
  '{"hookEventName":"PreInvocation","invocationNum":0,"initialNumSteps":"6"}' \
  '{"hookEventName":"PreInvocation","invocationNum":0}' \
  '{"hookEventName":"PreInvocation","initialNumSteps":6}' \
  '{"hookEventName":"PreInvocation","invocationNum":0,"initialNumSteps":0}' \
  '{"hookEventName":"PreInvocation","invocationNum":false,"initialNumSteps":6}'; do
  run_hook "$P"
  [[ -z "$OUT" && $EC -eq 0 ]]; check "preinvocation gated silent: ${P:0:58}..." $?
done

# --- Fail-open: empty stdout + exit 0 for every malformed/wrong shape
for P in \
  '' \
  'not json at all' \
  '[]' \
  '[{"hookEventName":"SessionStart"}]' \
  'null' \
  '"SessionStart"' \
  '42' \
  '{}' \
  '{"hookEventName":"Stop"}' \
  '{"hookEventName":"PostInvocation","invocationNum":0,"initialNumSteps":6}' \
  '{"hookEventName":"sessionstart"}' \
  '{"hook_event_name":"SessionStart"}' \
  '{"hookEventName":"SessionStart"} {"hookEventName":"SessionStart"}' \
  '{"hookEventName":"SessionStart"} trailing-garbage' \
  '{"hookEventName":"SessionStart"'; do
  run_hook "$P"
  [[ -z "$OUT" && $EC -eq 0 ]]; check "fail-open silent stdout+exit0: ${P:0:44}" $?
done

# no jq / no timeout on PATH = silent fail-open (never a broken start)
EMPTYBIN=$(mktemp -d); trap 'rm -rf "$EMPTYBIN"' EXIT
OUT=$(printf '%s' "$SS_PAYLOAD" | PATH="$EMPTYBIN" /bin/bash "$SS" 2>/dev/null); EC=$?
[[ -z "$OUT" && $EC -eq 0 ]]; check "no jq/timeout on PATH: silent stdout+exit0" $?

# --- hooks.json wires both events under the named braind hook
WIRED=$(python3 - "$HERE/../hooks.json" <<'PY'
import json,sys
try:
    h=json.load(open(sys.argv[1]))
except Exception as e:
    print("BADJSON:"+str(e)); raise SystemExit
grp=h.get("braind-session-start")
if not isinstance(grp,dict):
    print("NONAME"); raise SystemExit
want={"SessionStart","PreInvocation"}
bad=[]
if set(grp)!=want: bad.append("events="+",".join(sorted(grp)))
for ev in want & set(grp):
    if not any("braind-session-start.sh" in x.get("command","") and "$BRAIND_REPO" in x.get("command","") and x.get("type")=="command" for x in grp[ev]):
        bad.append(ev)
extra=[k for k in h if k!="braind-session-start"]
if extra: bad.append("extra="+",".join(extra))
print("ALLWIRED" if not bad else "MISSING:"+",".join(bad))
PY
)
[[ "$WIRED" == "ALLWIRED" ]]; check "hooks.json named braind-session-start wires SessionStart+PreInvocation (\$BRAIND_REPO) ($WIRED)" $?

echo "=== $PASS passed, $FAIL failed ==="
[[ $FAIL -eq 0 ]]


