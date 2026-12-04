#!/usr/bin/env bash
# Behavioral tests for the braind agy S1 bus seam-pointer hook
# (plan/braind-next item 48, epic 15/P5). Pure stdin/stdout contract
# tests, same conventions as test_session_start.sh (item 25):
#  - SessionStart ONLY (PreInvocation is per-invocation/per-prompt,
#    frozen OUT by seams rev4; agy has no compact seam — none is
#    invented). Emits exactly one injectSteps systemMessage carrying
#    the P1 daemon-owned SEAM_POINTER_TEXT from
#    crates/braind/src/bus.rs VERBATIM (extracted below and compared
#    byte-for-byte; the constant is the source this script copies).
#  - Daemon-free by construction: static text, never a daemon query
#    (ratified plan/braind-next:01M8W8Y95F1EPVNGZ1M5PBZJFS). The text
#    asserts no counts (no digits), so it cannot go stale after ack.
#  - A SEPARATE named hook from item-25 braind-session-start: the
#    item-29 Stop sweep gates on the item-25 pointer's pinned 147
#    proxy tokens (147+rtok<300 in braind-stop-sweep.sh); appending
#    the bus pointer there would shrink the Stop sweep's headroom or disable the
#    sweep. The bus pointer is accounted in P1's own seam budget
#    (pointer + envelope digest <= 300; SEAM_POINTER_TOKENS in
#    bus.rs), asserted below; the combined SessionStart injection
#    (general S1 + bus pointer) is measured and reported, not hidden.
#  - agy injectSteps PERSIST in history, so exactly-once matters:
#    the K2 fresh sequence replays to exactly 1 emission and the N1
#    --conversation resume sequence to 0 (no duplicate re-injection
#    across a resumed session; the persisted copy stays the one).
#  - Fail-open asserted on STDOUT BYTE COUNT: any malformed/wrong
#    payload, duplicate discriminator, literal NUL, or missing
#    jq/timeout = exit 0 with 0 stdout bytes (item-25 lessons).
set -uo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
BP="$HERE/../scripts/braind-bus-pointer.sh"
SS="$HERE/../scripts/braind-session-start.sh"
REPO="$(cd "$HERE/../../../.." && pwd)"
PASS=0; FAIL=0
ok(){ printf '  ok  %s\n' "$*"; PASS=$((PASS+1)); }
fail(){ printf ' FAIL %s\n' "$*" >&2; FAIL=$((FAIL+1)); }
check(){ if [[ $2 -eq 0 ]]; then ok "$1"; else fail "$1"; fi; }
OUTFILE=$(mktemp)
run_hook(){ printf '%s' "$1" | bash "$BP" >"$OUTFILE" 2>/dev/null; EC=$?; OUT_BYTES=$(wc -c <"$OUTFILE"); OUT=$(cat "$OUTFILE"); }
ptokens(){ python3 -c 'import sys,math; s=sys.stdin.read(); print(math.ceil(len(s)/4))'; }
pointer_of(){ printf '%s' "$1" | jq -r '.injectSteps[0].systemMessage.systemMessage // empty' 2>/dev/null; }

[[ -f "$BP" ]]; check "hook script exists" $?
bash -n "$BP" 2>/dev/null; check "bash -n hook script" $?

# The daemon-owned source text (P1, item 44): extracted, never retyped.
WANT=$(python3 - "$REPO/crates/braind/src/bus.rs" <<'PY'
import re,sys
src=open(sys.argv[1],encoding="utf-8").read()
m=re.search(r'pub const SEAM_POINTER_TEXT: &str = "(.*?)";',src,re.S)
if not m: raise SystemExit("SEAM_POINTER_TEXT not found in bus.rs")
print(m.group(1),end="")
PY
)
[[ -n "$WANT" ]]; check "SEAM_POINTER_TEXT extracted from crates/braind/src/bus.rs" $?

SS_PAYLOAD='{"artifactDirectoryPath":"/tmp/a","conversationId":"c1","cwd":"/tmp","hookEventName":"SessionStart","lastUserInput":"hi","modelName":"gemini-3.8-flash-low","transcriptPath":"/tmp/t.jsonl","workspacePaths":["/tmp"]}'

# --- SessionStart: exactly one systemMessage injectStep, verbatim P1 text
run_hook "$SS_PAYLOAD"
check "session-start exits 0" $EC
[[ $OUT_BYTES -gt 0 ]]; check "session-start stdout non-empty ($OUT_BYTES bytes)" $?
[[ $(printf '%s' "$OUT" | jq -se 'length==1' 2>/dev/null) == "true" ]]; check "session-start emits exactly one JSON value" $?
[[ $(printf '%s' "$OUT" | jq -r '.injectSteps | length' 2>/dev/null) == "1" ]]; check "exactly 1 injectStep" $?
[[ $(printf '%s' "$OUT" | jq -r '.injectSteps[0] | keys | join(",")' 2>/dev/null) == "systemMessage" ]]; check "injectStep is systemMessage only (never userMessage)" $?
PTR=$(pointer_of "$OUT")
[[ "$PTR" == "$WANT" ]]; check "pointer text == SEAM_POINTER_TEXT verbatim (bus.rs is the source)" $?
[[ "$PTR" != *$'\n'* ]]; check "pointer is a single line" $?
[[ "$PTR" != *[0-9]* ]]; check "pointer asserts no counts (no digits — cannot go stale after ack)" $?
[[ "$PTR" == *'queued durably'* && "$PTR" == *'bus digest/inbox'* && "$PTR" == *'only bus ack settles'* ]]; check "pointer: queued durably + digest/inbox pull + ack-only settle" $?
[[ "$PTR" != *'reached'* && "$PTR" != *'delivered to'* && "$PTR" != *'will be notified'* ]]; check "copy lint: no reached/delivered/notified promises" $?
BTOK=$(printf '%s' "$PTR" | ptokens)
SSTOK=0
if [[ -f "$SS" ]]; then
  SSOUT=$(printf '%s' "$SS_PAYLOAD" | bash "$SS" 2>/dev/null)
  SSPTR=$(pointer_of "$SSOUT"); SSTOK=$(printf '%s' "$SSPTR" | ptokens)
fi
echo "  token proxy (ceil chars/4): bus pointer=$BTOK (P1 seam budget <=300 incl. envelope); item-25 S1=$SSTOK; combined SessionStart injection=$((BTOK+SSTOK))"
[[ $BTOK -lt 300 ]]; check "bus pointer $BTOK < 300 P1 seam budget (pointer counted inside it)" $?
WANTTOK=$(python3 -c 'import math,sys; print(math.ceil(len(sys.argv[1])/4))' "$WANT")
[[ "$BTOK" == "$WANTTOK" ]]; check "bus pointer tokens == estimate of SEAM_POINTER_TEXT ($WANTTOK)" $?
[[ $SSTOK -le 147 ]]; check "item-25 S1 pointer at or below the Stop gate's pinned 147 (item-29 gate stays conservative, got $SSTOK)" $?
# Item 66 F1: the real combined SessionStart injection (S1 + this bus
# pointer) fits the reserve the envelope renderer leaves for hook text.
RESERVE=$(python3 -c 'import re,sys; m=re.search(r"pub const SEAM_POINTER_TOKENS: usize = (\d+);", open(sys.argv[1]).read()); print(m.group(1) if m else 0)' "$REPO/crates/braind/src/bus.rs" 2>/dev/null)
[[ "$RESERVE" -gt 0 && $((BTOK+SSTOK)) -le $RESERVE ]]; check "combined S1+bus injection $((BTOK+SSTOK)) <= SEAM_POINTER_TOKENS reserve ($RESERVE) in bus.rs" $?

# --- Daemon-free: no network/daemon surface in the script, and it
# emits identically with a nonexistent BRAIND_HOME (daemon-down =
# pointer still inert text; session start never stalls on a query).
grep -Eq 'curl|wget|/dev/tcp|braind[[:space:]]+(connect|serve)|nc[[:space:]]' "$BP" && BAD=1 || BAD=0
[[ $BAD -eq 0 ]]; check "script has no daemon/network call surface (daemon-free pointer)" $?
OUT2=$(printf '%s' "$SS_PAYLOAD" | BRAIND_HOME=/nonexistent-agy48 bash "$BP" 2>/dev/null)
[[ "$(pointer_of "$OUT2")" == "$WANT" ]]; check "daemon-down (bogus BRAIND_HOME): same inert pointer, exit path clean" $?

# --- PreInvocation: never emits (per-prompt family frozen OUT)
for P in \
  '{"hookEventName":"PreInvocation","invocationNum":0,"initialNumSteps":1}' \
  '{"hookEventName":"PreInvocation","invocationNum":0,"initialNumSteps":6}' \
  '{"hookEventName":"PreInvocation","invocationNum":0,"initialNumSteps":7}' \
  '{"hookEventName":"PreInvocation","invocationNum":2,"initialNumSteps":6}'; do
  run_hook "$P"
  [[ $OUT_BYTES -eq 0 && $EC -eq 0 ]]; check "preinvocation silent 0 bytes: ${P:0:58}..." $?
done

# --- Sequence replays (item-22 probe payloads, as in test_session_start):
# K2 fresh session emits EXACTLY once across the whole sequence;
# N1 resume emits 0 — the persisted injectStep from the original
# SessionStart is already in history, so resume must not duplicate it.
count_emissions(){ local n=0 p; for p in "$@"; do run_hook "$p"; [[ $EC -eq 0 ]] || return 1; [[ $OUT_BYTES -gt 0 ]] && n=$((n+1)); done; printf '%s' "$n"; }
K2_1='{"conversationId":"75bb9f6e","cwd":"/tmp/agyprobe22/ws","hookEventName":"SessionStart","lastUserInput":"q","modelName":"m","transcriptPath":"/tmp/t","workspacePaths":["/tmp/agyprobe22/ws"]}'
K2_2='{"conversationId":"75bb9f6e","cwd":"/tmp/agyprobe22/ws","hookEventName":"PreInvocation","initialNumSteps":1,"invocationNum":0,"lastUserInput":"q","modelName":"m","transcriptPath":"/tmp/t","workspacePaths":["/tmp/agyprobe22/ws"]}'
K2_11='{"conversationId":"75bb9f6e","continuationActive":false,"cwd":"/tmp/agyprobe22/ws","executionNum":0,"fullyIdle":false,"hookEventName":"Stop","lastUserInput":"q","modelName":"m","terminationReason":"NO_TOOL_CALL","transcriptPath":"/tmp/t","workspacePaths":["/tmp/agyprobe22/ws"]}'
K2_14='{"conversationId":"75bb9f6e","cwd":"/tmp/agyprobe22/ws","hookEventName":"PreInvocation","initialNumSteps":7,"invocationNum":0,"lastUserInput":"q","modelName":"m","transcriptPath":"/tmp/t","workspacePaths":["/tmp/agyprobe22/ws"]}'
N=$(count_emissions "$K2_1" "$K2_2" "$K2_11" "$K2_14")
[[ "$N" == "1" ]]; check "K2 fresh sequence emits exactly once, Stop emits nothing (got $N)" $?
N1_1='{"conversationId":"c70d1574","cwd":"/tmp/agyprobe22/ws","hookEventName":"PreInvocation","initialNumSteps":6,"invocationNum":0,"lastUserInput":"again","modelName":"m","transcriptPath":"/tmp/t","workspacePaths":["/tmp/agyprobe22/ws"]}'
N=$(count_emissions "$N1_1")
[[ "$N" == "0" ]]; check "N1 resume emits 0 (persisted copy already in history; no duplicate re-injection, got $N)" $?

# --- Fail-open: empty stdout + exit 0 for every malformed/wrong shape
for P in \
  '' \
  'not json at all' \
  '[]' \
  '[{"hookEventName":"SessionStart"}]' \
  'null' \
  '"SessionStart"' \
  '{}' \
  '{"hookEventName":"Stop"}' \
  '{"hookEventName":"sessionstart"}' \
  '{"hookEventName":"SessionStart"} {"hookEventName":"SessionStart"}' \
  '{"hookEventName":"SessionStart"} trailing-garbage' \
  '{"hookEventName":"Stop","hookEventName":"SessionStart"}' \
  '{"hookEventName":["Stop"],"hookEventName":"SessionStart"}' \
  '{"hookEventName":{"x":"Stop"},"hookEventName":"SessionStart"}' \
  '{"hookEventName":"SessionStart"'; do
  run_hook "$P"
  [[ $OUT_BYTES -eq 0 && $EC -eq 0 ]]; check "fail-open silent 0 bytes+exit0: ${P:0:44}" $?
done
printf '{"hookEventName":"Session\000Start"}' | bash "$BP" >"$OUTFILE" 2>/dev/null; EC=$?
[[ $(wc -c <"$OUTFILE") -eq 0 && $EC -eq 0 ]]; check "literal NUL in hookEventName string: silent 0 bytes+exit0" $?
EMPTYBIN=$(mktemp -d); trap 'rm -rf "$EMPTYBIN" "$OUTFILE"' EXIT
printf '%s' "$SS_PAYLOAD" | PATH="$EMPTYBIN" /bin/bash "$BP" >"$OUTFILE" 2>/dev/null; EC=$?
[[ $(wc -c <"$OUTFILE") -eq 0 && $EC -eq 0 ]]; check "no jq/timeout on PATH: silent 0 bytes+exit0" $?

# --- hooks.json wires the named braind-bus-pointer on SessionStart only
WIRED=$(python3 - "$HERE/../hooks.json" <<'PY'
import json,sys
try:
    h=json.load(open(sys.argv[1]))
except Exception as e:
    print("BADJSON:"+str(e)); raise SystemExit
bad=[]
grp=h.get("braind-bus-pointer")
if not isinstance(grp,dict):
    bad.append("NONAME")
else:
    if set(grp)!={"SessionStart"}: bad.append("events="+",".join(sorted(grp)))
    elif not any("braind-bus-pointer.sh" in x.get("command","") and "$BRAIND_REPO" in x.get("command","") and x.get("type")=="command" for x in grp["SessionStart"]):
        bad.append("SessionStart")
extra=[k for k in h if k not in {"braind-session-start","braind-stop-sweep","braind-bus-pointer"}]
if extra: bad.append("extra="+",".join(extra))
if set(h.get("braind-session-start",{}))!={"SessionStart"}: bad.append("s1-changed")
if set(h.get("braind-stop-sweep",{}))!={"Stop"}: bad.append("stop-changed")
print("ALLWIRED" if not bad else "MISSING:"+",".join(bad))
PY
)
[[ "$WIRED" == "ALLWIRED" ]]; check "hooks.json named braind-bus-pointer wires SessionStart only (\$BRAIND_REPO); S1/Stop groups intact ($WIRED)" $?

echo "=== $PASS passed, $FAIL failed ==="
[[ $FAIL -eq 0 ]]
