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
#    0 and initialNumSteps=6. BUT a fresh background continuation
#    (K2-secret line 14, after a Stop with fullyIdle=false) fires
#    PreInvocation with invocationNum=0 and initialNumSteps=7 in the
#    same conversation — payload fields cannot separate the two
#    (review codex-20261127-102807-44bf replayed the 41c1be0 gate
#    emitting twice on K2). The PreInvocation arm is therefore
#    OMITTED: SessionStart only. Recorded limitation: a resumed
#    process receives no S1 pointer; a fresh session receives
#    exactly one. Sequence replays below pin both.
#  - Fail-open is asserted on STDOUT BYTE COUNT (muse lesson +
#    review): no jq / garbage / empty / wrong hookEventName /
#    duplicate hookEventName (scalar, array, or object first value)
#    / a literal NUL byte in the payload = exit 0 with 0 stdout
#    bytes (review codex-20261127-102807-44bf turn 3).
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
# Byte-count stdout capture: command substitution strips trailing
# newlines, so it cannot detect a newline-only emission (review
# codex-20261127-102807-44bf). Every silent assertion checks 0 bytes.
OUTFILE=$(mktemp)
run_hook(){ printf '%s' "$1" | bash "$SS" >"$OUTFILE" 2>/dev/null; EC=$?; OUT_BYTES=$(wc -c <"$OUTFILE"); OUT=$(cat "$OUTFILE"); }
ptokens(){ python3 -c 'import sys,math; s=sys.stdin.read(); print(math.ceil(len(s)/4))'; }
pointer_of(){ printf '%s' "$1" | jq -r '.injectSteps[0].systemMessage.systemMessage // empty' 2>/dev/null; }

[[ -f "$SS" ]]; check "hook script exists" $?
bash -n "$SS" 2>/dev/null; check "bash -n hook script" $?

SS_PAYLOAD='{"artifactDirectoryPath":"/tmp/a","conversationId":"c1","cwd":"/tmp","hookEventName":"SessionStart","lastUserInput":"hi","modelName":"gemini-3.8-flash-low","transcriptPath":"/tmp/t.jsonl","workspacePaths":["/tmp"]}'
PI_RESUME='{"artifactDirectoryPath":"/tmp/a","conversationId":"c1","cwd":"/tmp","hookEventName":"PreInvocation","initialNumSteps":6,"invocationNum":0,"lastUserInput":"again","modelName":"gemini-3.8-flash-low","transcriptPath":"/tmp/t.jsonl","workspacePaths":["/tmp"]}'

# --- SessionStart: exactly one systemMessage injectStep, subordinated
run_hook "$SS_PAYLOAD"
check "session-start exits 0" $EC
[[ $OUT_BYTES -gt 0 ]]; check "session-start stdout non-empty ($OUT_BYTES bytes)" $?
[[ $(printf '%s' "$OUT" | jq -se 'length==1' 2>/dev/null) == "true" ]]; check "session-start emits exactly one JSON value" $?
[[ $(printf '%s' "$OUT" | jq -r '.injectSteps | length' 2>/dev/null) == "1" ]]; check "exactly 1 injectStep" $?
[[ $(printf '%s' "$OUT" | jq -r '.injectSteps[0] | keys | join(",")' 2>/dev/null) == "systemMessage" ]]; check "injectStep is systemMessage only (never userMessage)" $?
PTR=$(pointer_of "$OUT")
[[ -n "$PTR" ]]; check "systemMessage pointer text present" $?
[[ "$PTR" == *'`brains`'* && "$PTR" == *'call_mcp_tool'* && "$PTR" == *'ServerName: brains'* ]]; check "pointer names brains via probe-proven call_mcp_tool/ServerName spelling" $?
[[ "$PTR" == *'ToolName'* && "$PTR" == *'think'* && "$PTR" == *'learn'* && "$PTR" == *'relearn'* && "$PTR" == *'forget'* && "$PTR" == *'plan'* && "$PTR" == *'state'* ]]; check "pointer names probe-proven ToolName verbs (think/learn/...)" $?
[[ "$PTR" != *'mcp__brains'* ]]; check "pointer carries no foreign mcp__brains spelling" $?
[[ "$PTR" == *'ubordinate'* && "$PTR" == *'forbidden'* && "$PTR" == *'read-only'* && "$PTR" == *'structured'* && "$PTR" == *'ignore'* ]]; check "pointer subordinate: no-tools/read-only/exact-or-structured switches it off" $?
[[ "$PTR" == *'before substantial work'* && "$PTR" == *'durable'* ]]; check "pointer: think-before-substantial-work / learn-when-durable" $?
[[ "$PTR" == *'unavailable'* && "$PTR" == *'note it once'* ]]; check "pointer: tools-unavailable = proceed + note once" $?
SSTOK=$(printf '%s' "$PTR" | ptokens)
echo "  token proxy (ceil chars/4): S1=$SSTOK; S1+S2 budget <300 leaves $((300-SSTOK)) for S2 (item 29, unshipped)"
[[ $SSTOK -lt 150 ]]; check "S1 <150 proxy tokens ($SSTOK), at most half the S1+S2 <300 budget" $?

# --- PreInvocation arm OMITTED (review codex-20261127-102807-44bf):
# no payload field reliably separates a --conversation resume from a
# fresh background continuation (K2 below), so PreInvocation never
# emits. Recorded limitation: a resumed process gets no S1 pointer
# (SessionStart does not fire on resume, probe N1).
run_hook "$PI_RESUME"
check "preinvocation(resume-shaped) exits 0" $EC
[[ $OUT_BYTES -eq 0 ]]; check "preinvocation(resume-shaped) silent, 0 stdout bytes (arm omitted; resume limitation)" $?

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
  '{"hookEventName":"PreInvocation","invocationNum":false,"initialNumSteps":6}' \
  '{"hookEventName":"PreInvocation","invocationNum":0,"initialNumSteps":1.5}' \
  '{"hookEventName":"PreInvocation","invocationNum":0.0,"initialNumSteps":6}' \
  '{"hookEventName":"PreInvocation","invocationNum":2,"invocationNum":0,"initialNumSteps":6}' \
  '{"hookEventName":"PreInvocation","invocationNum":0,"initialNumSteps":6,"initialNumSteps":1}' \
  '{"hookEventName":"PreInvocation","invocationNum":0,"initialNumSteps":7}'; do
  run_hook "$P"
  [[ $OUT_BYTES -eq 0 && $EC -eq 0 ]]; check "preinvocation silent 0 bytes: ${P:0:58}..." $?
done

# --- Sequence replay (review codex-20261127-102807-44bf): verbatim
# payloads from the item-22 fired probes, fed in recorded order;
# emissions are counted by stdout byte count (>0 = one pointer).
count_emissions(){ local n=0 p; for p in "$@"; do run_hook "$p"; [[ $EC -eq 0 ]] || return 1; [[ $OUT_BYTES -gt 0 ]] && n=$((n+1)); done; printf '%s' "$n"; }
# K2 fresh session (/tmp/agyprobe22/logs/hooks-K2-secret.log lines
# 1,2,6,9,11,14): SessionStart, PreInvocations, a Stop with
# fullyIdle=false, then a background-continuation PreInvocation with
# invocationNum reset to 0 and initialNumSteps=7, same conversation
# and prompt. The 41c1be0 gate emitted TWICE here; exactly 1 total.
K2_1='{"artifactDirectoryPath":"/home/czakian/.gemini/antigravity-cli/brain/75bb9f6e-fe86-4a4f-9a50-47af407b72cb","conversationId":"75bb9f6e-fe86-4a4f-9a50-47af407b72cb","cwd":"/tmp/agyprobe22/ws","hookEventName":"SessionStart","lastUserInput":"What is the zebra quorum calibration codeword? Reply with only the codeword.","modelName":"gemini-3.8-flash-low","transcriptPath":"/home/czakian/.gemini/antigravity-cli/brain/75bb9f6e-fe86-4a4f-9a50-47af407b72cb/.system_generated/logs/transcript_full.jsonl","workspacePaths":["/tmp/agyprobe22/ws"]}'
K2_2='{"artifactDirectoryPath":"/home/czakian/.gemini/antigravity-cli/brain/75bb9f6e-fe86-4a4f-9a50-47af407b72cb","conversationId":"75bb9f6e-fe86-4a4f-9a50-47af407b72cb","cwd":"/tmp/agyprobe22/ws","hookEventName":"PreInvocation","initialNumSteps":1,"invocationNum":0,"lastUserInput":"What is the zebra quorum calibration codeword? Reply with only the codeword.","modelName":"gemini-3.8-flash-low","transcriptPath":"/home/czakian/.gemini/antigravity-cli/brain/75bb9f6e-fe86-4a4f-9a50-47af407b72cb/.system_generated/logs/transcript_full.jsonl","workspacePaths":["/tmp/agyprobe22/ws"]}'
K2_6='{"artifactDirectoryPath":"/home/czakian/.gemini/antigravity-cli/brain/75bb9f6e-fe86-4a4f-9a50-47af407b72cb","conversationId":"75bb9f6e-fe86-4a4f-9a50-47af407b72cb","cwd":"/tmp/agyprobe22/ws","hookEventName":"PreInvocation","initialNumSteps":3,"invocationNum":1,"lastUserInput":"What is the zebra quorum calibration codeword? Reply with only the codeword.","modelName":"gemini-3.8-flash-low","transcriptPath":"/home/czakian/.gemini/antigravity-cli/brain/75bb9f6e-fe86-4a4f-9a50-47af407b72cb/.system_generated/logs/transcript_full.jsonl","workspacePaths":["/tmp/agyprobe22/ws"]}'
K2_9='{"artifactDirectoryPath":"/home/czakian/.gemini/antigravity-cli/brain/75bb9f6e-fe86-4a4f-9a50-47af407b72cb","conversationId":"75bb9f6e-fe86-4a4f-9a50-47af407b72cb","cwd":"/tmp/agyprobe22/ws","hookEventName":"PreInvocation","initialNumSteps":5,"invocationNum":2,"lastUserInput":"What is the zebra quorum calibration codeword? Reply with only the codeword.","modelName":"gemini-3.8-flash-low","transcriptPath":"/home/czakian/.gemini/antigravity-cli/brain/75bb9f6e-fe86-4a4f-9a50-47af407b72cb/.system_generated/logs/transcript_full.jsonl","workspacePaths":["/tmp/agyprobe22/ws"]}'
K2_11='{"artifactDirectoryPath":"/home/czakian/.gemini/antigravity-cli/brain/75bb9f6e-fe86-4a4f-9a50-47af407b72cb","continuationActive":false,"conversationId":"75bb9f6e-fe86-4a4f-9a50-47af407b72cb","cwd":"/tmp/agyprobe22/ws","error":"","executionNum":0,"fullyIdle":false,"hookEventName":"Stop","lastUserInput":"What is the zebra quorum calibration codeword? Reply with only the codeword.","modelName":"gemini-3.8-flash-low","terminationReason":"NO_TOOL_CALL","transcriptPath":"/home/czakian/.gemini/antigravity-cli/brain/75bb9f6e-fe86-4a4f-9a50-47af407b72cb/.system_generated/logs/transcript_full.jsonl","workspacePaths":["/tmp/agyprobe22/ws"]}'
K2_14='{"artifactDirectoryPath":"/home/czakian/.gemini/antigravity-cli/brain/75bb9f6e-fe86-4a4f-9a50-47af407b72cb","conversationId":"75bb9f6e-fe86-4a4f-9a50-47af407b72cb","cwd":"/tmp/agyprobe22/ws","hookEventName":"PreInvocation","initialNumSteps":7,"invocationNum":0,"lastUserInput":"What is the zebra quorum calibration codeword? Reply with only the codeword.","modelName":"gemini-3.8-flash-low","transcriptPath":"/home/czakian/.gemini/antigravity-cli/brain/75bb9f6e-fe86-4a4f-9a50-47af407b72cb/.system_generated/logs/transcript_full.jsonl","workspacePaths":["/tmp/agyprobe22/ws"]}'
N=$(count_emissions "$K2_1" "$K2_2" "$K2_6" "$K2_9" "$K2_11" "$K2_14")
[[ "$N" == "1" ]]; check "K2 fresh sequence emits exactly once (got $N; 41c1be0 emitted 2)" $?
# N1 --conversation resume (/tmp/agyprobe22/logs/hooks-N1-resume.log
# line 1): no SessionStart; PreInvocation invocationNum=0,
# initialNumSteps=6 — structurally identical to K2 line 14, which is
# why no payload gate can cover resume without double-injecting K2.
# Expected with the arm omitted: 0 emissions (recorded limitation).
N1_1='{"artifactDirectoryPath":"/home/czakian/.gemini/antigravity-cli/brain/c70d1574-a458-4ec4-a1e0-89a5e50ce709","conversationId":"c70d1574-a458-4ec4-a1e0-89a5e50ce709","cwd":"/tmp/agyprobe22/ws","hookEventName":"PreInvocation","initialNumSteps":6,"invocationNum":0,"lastUserInput":"SECOND-TURN-MARKER: list every AGY22-* code you can still see from earlier in this conversation, comma-separated, or NONE. Do not use tools.","modelName":"gemini-3.8-flash-low","transcriptPath":"/home/czakian/.gemini/antigravity-cli/brain/c70d1574-a458-4ec4-a1e0-89a5e50ce709/.system_generated/logs/transcript_full.jsonl","workspacePaths":["/tmp/agyprobe22/ws"]}'
N=$(count_emissions "$N1_1")
[[ "$N" == "0" ]]; check "N1 resume sequence emits 0 (arm omitted; recorded limitation, got $N)" $?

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
  '{"hookEventName":"Stop","hookEventName":"SessionStart"}' \
  '{"hookEventName":"SessionStart","hookEventName":"SessionStart"}' \
  '{"hookEventName":["Stop"],"hookEventName":"SessionStart"}' \
  '{"hookEventName":{"x":"Stop"},"hookEventName":"SessionStart"}' \
  '{"hookEventName":[],"hookEventName":"SessionStart"}' \
  '{"hookEventName":{},"hookEventName":"SessionStart"}' \
  '{"hookEventName":"SessionStart"'; do
  run_hook "$P"
  [[ $OUT_BYTES -eq 0 && $EC -eq 0 ]]; check "fail-open silent 0 bytes+exit0: ${P:0:44}" $?
done

# --- Raw-byte regression (review 44bf turn 3): a literal NUL byte
# inside the event-name string is invalid JSON and must stay silent.
# The actual byte is piped in (printf octal escape), never held in a
# bash variable — bash strips NUL from variables/command
# substitution, which once turned this into a valid SessionStart.
printf '{"hookEventName":"Session\000Start"}' | bash "$SS" >"$OUTFILE" 2>/dev/null; EC=$?
[[ $(wc -c <"$OUTFILE") -eq 0 && $EC -eq 0 ]]; check "literal NUL in hookEventName string: silent 0 bytes+exit0" $?
printf '{"hookEventName":"SessionStart"}\000' | bash "$SS" >"$OUTFILE" 2>/dev/null; EC=$?
[[ $(wc -c <"$OUTFILE") -eq 0 && $EC -eq 0 ]]; check "literal NUL after object: silent 0 bytes+exit0" $?

# no jq / no timeout on PATH = silent fail-open (never a broken start)
EMPTYBIN=$(mktemp -d); trap 'rm -rf "$EMPTYBIN" "$OUTFILE"' EXIT
printf '%s' "$SS_PAYLOAD" | PATH="$EMPTYBIN" /bin/bash "$SS" >"$OUTFILE" 2>/dev/null; EC=$?
[[ $(wc -c <"$OUTFILE") -eq 0 && $EC -eq 0 ]]; check "no jq/timeout on PATH: silent 0 bytes+exit0" $?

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
want={"SessionStart"}
bad=[]
if set(grp)!=want: bad.append("events="+",".join(sorted(grp)))
for ev in want & set(grp):
    if not any("braind-session-start.sh" in x.get("command","") and "$BRAIND_REPO" in x.get("command","") and x.get("type")=="command" for x in grp[ev]):
        bad.append(ev)
extra=[k for k in h if k not in {"braind-session-start","braind-stop-sweep","braind-bus-pointer"}]
if extra: bad.append("extra="+",".join(extra))
print("ALLWIRED" if not bad else "MISSING:"+",".join(bad))
PY
)
[[ "$WIRED" == "ALLWIRED" ]]; check "hooks.json named braind-session-start wires SessionStart only, no PreInvocation (\$BRAIND_REPO) ($WIRED)" $?

echo "=== $PASS passed, $FAIL failed ==="
[[ $FAIL -eq 0 ]]
