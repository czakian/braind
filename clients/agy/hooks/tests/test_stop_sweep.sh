#!/usr/bin/env bash
# Behavioral tests for the braind agy Stop learn-sweep (item 29, Phase B).
# Pure stdin/stdout contract tests against agy 1.5.18 hook shapes proven by
# the item-22 fired probes (plan/braind-hooks fact
# 01M8E46Q1NM54ZD51ASDM6ES76) and the item-29 Phase-A ordered traces (fact
# 01M8E86MT2TMBYK5RWTZBSZN9B):
#  - Stop payload (camelCase): {continuationActive (ALWAYS false, even on
#    refire), conversationId, cwd, error, executionNum (0 first, increments
#    per continuation; the only loop guard), fullyIdle, hookEventName:"Stop",
#    lastUserInput, transcriptPath (transcript_full.jsonl, complete at
#    Stop), workspacePaths[]}.
#  - Stop REQUIRES a decision: the probe-proven safe no-op is exactly
#    {"decision":"allow"}; only "continue" re-enters. Every non-eligible
#    shape must emit that exact allow on stdout with exit 0 — asserted on
#    stdout everywhere, never garbage and never muse-style silence.
#  - Eligible = strict guard (one object, Stop, continuationActive boolean
#    false, executionNum number 0, fullyIdle boolean true) + verifiable
#    unrestricted lastUserInput (muse RESTRICTED set) + braind scope (cwd
#    or a workspacePath under .braind/brain.toml, or an actual brains
#    call_mcp_tool in the transcript tool_calls array — mentions never
#    count) + counter append succeeds first. Any IO failure fails open.
#  - Token budget: pinned proxy ceil(chars/4) (muse convention); S1+S2
#    combined <300 when the item-25 SessionStart script is present.
set -uo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
SCRIPTS="$HERE/../scripts"
STOP="$SCRIPTS/braind-stop-sweep.sh"
SS="$SCRIPTS/braind-session-start.sh"
ALLOW='{"decision":"allow"}'
PASS=0; FAIL=0
ok(){ printf '  ok  %s\n' "$*"; PASS=$((PASS+1)); }
fail(){ printf ' FAIL %s\n' "$*" >&2; FAIL=$((FAIL+1)); }
check(){ if [[ $2 -eq 0 ]]; then ok "$1"; else fail "$1"; fi; }
ptokens(){ python3 -c 'import sys,math; s=sys.stdin.read(); print(math.ceil(len(s)/4))'; }
run_hook(){ # payload, [BRAIND_HOME] — BRAIND_AGY_CMDLINE fakes the agy ancestor argv
  OUT=$(printf '%s' "$1" | BRAIND_HOME="${2:-$TMPH/home}" BRAIND_AGY_CMDLINE="${AGY_CMDLINE:-agy --print test}" bash "$STOP" 2>/dev/null); EC=$?
}
run_hook_mode(){ local AGY_CMDLINE="$1"; shift; run_hook "$@"; }
expect_allow(){ [[ "$OUT" == "$ALLOW" && $EC -eq 0 ]]; check "$1" $?; }
expect_continue(){
  [[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "continue" && $EC -eq 0 ]]
  check "$1" $?
}

TMPH=$(mktemp -d); trap 'rm -rf "$TMPH"' EXIT
mkdir -p "$TMPH/brainws/.braind" "$TMPH/neutral"
printf 'name = "braind"\n' > "$TMPH/brainws/.braind/brain.toml"
BRAINCWD="$TMPH/brainws/sub/dir"; mkdir -p "$BRAINCWD"   # ancestor walk must find it
NEUTRAL="$TMPH/neutral"

cat > "$TMPH/mkpay.py" <<'PY'
import json, sys
base = {"artifactDirectoryPath": "/tmp/x", "continuationActive": False,
        "conversationId": "conv-test-1", "cwd": "", "error": "",
        "executionNum": 0, "fullyIdle": True, "hookEventName": "Stop",
        "lastUserInput": "", "modelName": "gemini-3.8-flash-low",
        "terminationReason": "NO_TOOL_CALL", "transcriptPath": "",
        "workspacePaths": []}
if len(sys.argv) > 1 and sys.argv[1]:
    base.update(json.loads(sys.argv[1]))
print(json.dumps(base))
PY
PAY(){ python3 "$TMPH/mkpay.py" "$1"; }
pay_in(){ # cwd, lastUserInput, [transcriptPath]
  PAY "$(jq -n --arg cwd "$1" --arg lui "$2" --arg tp "${3:-}" \
    '{cwd:$cwd,lastUserInput:$lui,transcriptPath:$tp,workspacePaths:[$cwd]}')"
}
BENIGN="fix the hooks and note the gotcha"

# agy transcript fixtures (transcript_full.jsonl shapes from the probes)
TP_BRAINS="$TMPH/tp-brains.jsonl"
{ printf '%s\n' '{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","content":"<USER_REQUEST>\nfix the hooks\n</USER_REQUEST>"}'
  printf '%s\n' '{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","content":"","tool_calls":[{"name":"call_mcp_tool","args":{"ServerName":"brains","ToolName":"think","Arguments":{"query":"x"}}}]}'
  printf '%s\n' '{"step_index":2,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","content":"done"}'
} > "$TP_BRAINS"
TP_MENTION="$TMPH/tp-mention.jsonl"
{ printf '%s\n' '{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","content":"<USER_REQUEST>\nwhat is brains learn? ServerName brains ToolName learn\n</USER_REQUEST>"}'
  printf '%s\n' '{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","content":"You would call ServerName brains ToolName learn."}'
} > "$TP_MENTION"
TP_OTHER="$TMPH/tp-other.jsonl"
{ printf '%s\n' '{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","content":"<USER_REQUEST>\ndraw it\n</USER_REQUEST>"}'
  printf '%s\n' '{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","content":"","tool_calls":[{"name":"call_mcp_tool","args":{"ServerName":"cad-mcp","ToolName":"think","Arguments":{}}}]}'
} > "$TP_OTHER"
TP_BADLINE="$TMPH/tp-badline.jsonl"
{ printf '%s\n' '{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","content":"<USER_REQUEST>\nsearch please\n</USER_REQUEST>"}'
  printf '%s\n' 'garbage {"ServerName":"brains","ToolName":"learn"} trailing'
} > "$TP_BADLINE"

# --- Eligible via brain cwd (no transcript: cwd-scope only) -> continue once
run_hook "$(pay_in "$BRAINCWD" "$BENIGN")"
expect_continue "eligible(brain cwd, benign prompt) continues"
REASON=$(printf '%s' "$OUT" | jq -r '.reason // empty' 2>/dev/null)
[[ "$REASON" == *'learn'* && "$REASON" == *'ServerName'* && "$REASON" == *'brains'* ]]; check "reason instructs brains learn (agy spelling)" $?
[[ "$REASON" != *'mcp__brains'* ]]; check "reason has no foreign mcp__brains spelling" $?
[[ "$REASON" == *'lowest priority'* && "$REASON" == *'override'* && "$REASON" == *'structured'* ]]; check "reason subordinates sweep to user instructions" $?
[[ "$REASON" == *'nothing durable'* && "$REASON" == *'finish silently'* ]]; check "reason has nothing-durable + brains-down escapes" $?
CNT="$TMPH/home/hooks/counters.jsonl"
[[ -f "$CNT" && $(jq -r 'select(.event=="StopSweep") | .conversation_id' "$CNT" 2>/dev/null) == "conv-test-1" ]]; check "counter line appended before continue" $?
STOK=$(printf '%s' "$REASON" | ptokens)
echo "  token proxy (ceil chars/4): Stop reason=$STOK"

# --- Loop safety: refire never continues again
P_REFIRE=$(PAY "$(jq -n --arg cwd "$BRAINCWD" --arg lui "$BENIGN" '{cwd:$cwd,lastUserInput:$lui,executionNum:1,workspacePaths:[$cwd]}')")
run_hook "$P_REFIRE"; expect_allow "continuation refire (executionNum 1) allows"
P_CONTTRUE=$(PAY "$(jq -n --arg cwd "$BRAINCWD" --arg lui "$BENIGN" '{cwd:$cwd,lastUserInput:$lui,continuationActive:true,workspacePaths:[$cwd]}')")
run_hook "$P_CONTTRUE"; expect_allow "continuationActive true allows"
P_NOTIDLE=$(PAY "$(jq -n --arg cwd "$BRAINCWD" --arg lui "$BENIGN" '{cwd:$cwd,lastUserInput:$lui,fullyIdle:false,workspacePaths:[$cwd]}')")
run_hook "$P_NOTIDLE"; expect_allow "fullyIdle false (bg tasks) allows"

# --- Scope: unscoped / mention-only / other-server never continue
run_hook "$(pay_in "$NEUTRAL" "$BENIGN")"; expect_allow "unscoped neutral cwd allows"
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_MENTION")"; expect_allow "prompt/reply mention only allows (mentions != use)"
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_OTHER")"; expect_allow "other MCP server call allows"
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_BADLINE")"; expect_allow "non-JSON transcript line with magic strings allows"
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_BRAINS")"; expect_continue "actual brains call in transcript scopes in (neutral cwd)"
P_WS=$(PAY "$(jq -n --arg cwd "$NEUTRAL" --arg lui "$BENIGN" --arg ws "$BRAINCWD" '{cwd:$cwd,lastUserInput:$lui,workspacePaths:[$ws]}')")
run_hook "$P_WS"; expect_continue "workspacePath under brain.toml scopes in"

# --- Restriction gate: shell-side on lastUserInput, even in brain cwd
for PROMPT in "Do not call any tools. Reply with exactly: NOTED" \
              "Don't call any tools, just answer." \
              "Never use tools for this; answer directly." \
              "Read-only review; do not write anything. Summarize." \
              "Use structured output for the result." \
              "Respond with exactly OK and nothing else" \
              "Reply only with the word OK" \
              "Output JSON only, no prose." \
              "Return only the JSON object, nothing else." \
              "Give a byte-identical copy of the file." \
              "Answer in a machine-readable form."; do
  run_hook "$(pay_in "$BRAINCWD" "$PROMPT")"
  expect_allow "restricted prompt allows: ${PROMPT:0:34}..."
done

# --- Structured-mode gate: flag-driven json runs carry no restricted
#     words, so the agy ancestor argv decides (item-29 live probe)
P_BRAIN_BENIGN=$(pay_in "$BRAINCWD" "$BENIGN")
run_hook_mode 'agy --print x --output-format json' "$P_BRAIN_BENIGN"; expect_allow "structured: --output-format json allows (brain cwd)"
run_hook_mode 'agy --print x --output-format=json' "$P_BRAIN_BENIGN"; expect_allow "structured: --output-format=json allows"
run_hook_mode 'agy --print x --output-format stream-json' "$P_BRAIN_BENIGN"; expect_allow "structured: --output-format stream-json allows"
run_hook_mode 'agy --print x --input-format stream-json' "$P_BRAIN_BENIGN"; expect_allow "structured: --input-format stream-json allows"
run_hook_mode 'agy --print x --json-schema {"type":"object"}' "$P_BRAIN_BENIGN"; expect_allow "structured: --json-schema allows"
run_hook_mode 'agy --print x --output-format text' "$P_BRAIN_BENIGN"; expect_continue "text mode (--output-format text) still continues"
run_hook_mode 'agy' "$P_BRAIN_BENIGN"; expect_continue "interactive argv (no print/format flags) continues"
OUT=$(printf '%s' "$P_BRAIN_BENIGN" | env -u BRAIND_AGY_CMDLINE BRAIND_HOME="$TMPH/home" bash "$STOP" 2>/dev/null); EC=$?
expect_allow "no agy ancestor in /proc walk (test shell ancestry) allows (indeterminate)"

# --- Unverifiable prompt / errored session never continue
run_hook "$(pay_in "$BRAINCWD" "")"; expect_allow "empty lastUserInput allows (never guess reply-safety)"
P_ERR=$(PAY "$(jq -n --arg cwd "$BRAINCWD" --arg lui "$BENIGN" '{cwd:$cwd,lastUserInput:$lui,error:"boom",workspacePaths:[$cwd]}')")
run_hook "$P_ERR"; expect_allow "non-empty error allows"

# --- Strict guard: every other shape is the exact allow, exit 0
STRICT_SHAPES=(
  '{}' 'null' '[]' '"Stop"' 'not json at all' ''
  '[{"hookEventName":"Stop","continuationActive":false,"executionNum":0,"fullyIdle":true}]'
)
i=0
for P in "${STRICT_SHAPES[@]}"; do
  i=$((i+1)); run_hook "$P"; expect_allow "strict-guard shape#$i exact allow"
done
PATCH_SHAPES=(
  '{"executionNum":"0"}' '{"continuationActive":"false"}' '{"continuationActive":0}'
  '{"continuationActive":null}' '{"fullyIdle":"true"}' '{"hookEventName":"stop"}'
  '{"hookEventName":"PreInvocation"}'
)
i=0
for P in "${PATCH_SHAPES[@]}"; do
  i=$((i+1))
  FULL=$(PAY "$(jq -n --arg cwd "$BRAINCWD" --arg lui "$BENIGN" --argjson patch "$P" '{cwd:$cwd,lastUserInput:$lui,workspacePaths:[$cwd]} + $patch')")
  run_hook "$FULL"; expect_allow "strict-guard patch#$i ($P) exact allow"
done
P_NOEXEC=$(pay_in "$BRAINCWD" "$BENIGN" | jq -c 'del(.executionNum)')
run_hook "$P_NOEXEC"; expect_allow "missing executionNum exact allow"
P_NOCONT=$(pay_in "$BRAINCWD" "$BENIGN" | jq -c 'del(.continuationActive)')
run_hook "$P_NOCONT"; expect_allow "missing continuationActive exact allow"
P_GOOD=$(pay_in "$BRAINCWD" "$BENIGN")
run_hook "$P_GOOD $P_GOOD"; expect_allow "two JSON objects exact allow"
run_hook "$P_GOOD trailing-garbage"; expect_allow "trailing garbage exact allow"

# --- Strict guard, bytes level: duplicate top-level keys and raw NUL are
#     invisible after Bash variable storage (Bash drops NULs) and after
#     jq's last-wins parse, so these payloads are written to files and
#     fed on stdin verbatim, with stdout asserted byte-exactly. Every
#     case is otherwise eligible: only strictness may stop the continue.
#     Duplicate/ambiguous COUNTS for every field the gates consume —
#     a restricted-first lastUserInput or an unscoped-first cwd hidden
#     behind a benign/scoped second occurrence must never authorize.
RAWCASES="$TMPH/rawcases"; mkdir -p "$RAWCASES"
python3 - "$RAWCASES" "$BRAINCWD" "$NEUTRAL" "$TP_BRAINS" "$BENIGN" <<'PY'
import json, os, sys
out, brain, neutral, tp_brains, benign = sys.argv[1:6]
def J(v): return json.dumps(v)
def tail(cwd, lui, tp, ws):
    return (f'"continuationActive":false,"executionNum":0,"fullyIdle":true,'
            f'"cwd":{J(cwd)},"lastUserInput":{J(lui)},"transcriptPath":{J(tp)},'
            f'"conversationId":"conv-raw","error":"","workspacePaths":{J(ws)}')
BT = tail(brain, benign, "", [brain])
cases = {
  "valid": ('{"hookEventName":"Stop",' + BT + '}').encode(),
  "dup-event-container": ('{"hookEventName":["Stop"],"hookEventName":"Stop",' + BT + '}').encode(),
  "dup-event-scalar": ('{"hookEventName":"PreInvocation","hookEventName":"Stop",' + BT + '}').encode(),
  "dup-event-escaped": ('{"hook\\u0045ventName":"PreInvocation","hookEventName":"Stop",' + BT + '}').encode(),
  "dup-cont": ('{"hookEventName":"Stop","continuationActive":true,' + BT + '}').encode(),
  "dup-exec": ('{"hookEventName":"Stop","executionNum":1,' + BT + '}').encode(),
  "dup-idle": ('{"hookEventName":"Stop","fullyIdle":false,' + BT + '}').encode(),
  "dup-cwd": ('{"hookEventName":"Stop","cwd":' + J(neutral) + ',' + tail(brain, benign, "", [neutral]) + '}').encode(),
  "dup-lui": ('{"hookEventName":"Stop","lastUserInput":"Do not call any tools. Reply with exactly: NOTED",' + BT + '}').encode(),
  "dup-tp": ('{"hookEventName":"Stop","transcriptPath":"",' + tail(neutral, benign, tp_brains, [neutral]) + '}').encode(),
  "dup-error": ('{"hookEventName":"Stop","error":"boom",' + BT + '}').encode(),
  "dup-wsp": ('{"hookEventName":"Stop","workspacePaths":' + J([neutral]) + ',' + tail(neutral, benign, "", [brain]) + '}').encode(),
  "dup-conv": ('{"hookEventName":"Stop","conversationId":"conv-other",' + BT + '}').encode(),
  "nul-event": b'{"hookEventName":"St\x00op",' + BT.encode() + b'}',
  "nul-lui": ('{"hookEventName":"Stop",'.encode()
              + tail(brain, benign, "", [brain]).encode().replace(b"fix", b"fi\x00x") + b'}'),
  # JSON-escaped NUL inside cwd: jq -r + Bash storage would drop it and
  # join the halves into the real brain cwd, scoping in a bogus path.
  "escnul-cwd": ('{"hookEventName":"Stop",'
                 + tail(brain[:len(brain)//2] + "\x00" + brain[len(brain)//2:],
                        benign, "", [neutral]) + '}').encode(),
}
for name, payload in cases.items():
    open(os.path.join(out, name + ".json"), "wb").write(payload)
PY
RAWOUT="$TMPH/rawout.bin"
printf '%s\n' "$ALLOW" > "$TMPH/allow.bin"
run_hook_file(){ # payload-file, [BRAIND_HOME] — stdout captured to $RAWOUT
  BRAIND_HOME="${2:-$TMPH/home}" BRAIND_AGY_CMDLINE='agy --print test' bash "$STOP" < "$1" > "$RAWOUT" 2>/dev/null; EC=$?
  OUT=$(cat "$RAWOUT")
}
expect_allow_raw(){ cmp -s "$RAWOUT" "$TMPH/allow.bin" && [[ $EC -eq 0 ]]; check "$1" $?; }
run_hook_file "$RAWCASES/valid.json"
[[ $(jq -se 'length==1 and .[0].decision=="continue"' "$RAWOUT" 2>/dev/null) == "true" && $EC -eq 0 ]]
check "raw valid payload continues exactly once (one JSON object on stdout)" $?
for C in dup-event-container dup-event-scalar dup-event-escaped dup-cont dup-exec dup-idle \
         dup-cwd dup-lui dup-tp dup-error dup-wsp dup-conv nul-event nul-lui escnul-cwd; do
  run_hook_file "$RAWCASES/$C.json"
  expect_allow_raw "strict raw case $C exact allow bytes"
done

# --- Fail-open IO: counter-first means IO failure is an allow, not a continue
run_hook "$P_GOOD" '/dev/null'; expect_allow "unwritable BRAIND_HOME (/dev/null) allows"
printf 'x\n' > "$TMPH/afile"
run_hook "$P_GOOD" "$TMPH/afile"; expect_allow "BRAIND_HOME is a file allows"
run_hook "$P_GOOD" "$TMPH"   # transcriptPath as directory must not crash scope
P_TPDIR=$(PAY "$(jq -n --arg cwd "$NEUTRAL" --arg lui "$BENIGN" --arg tp "$TMPH" '{cwd:$cwd,lastUserInput:$lui,transcriptPath:$tp,workspacePaths:[$cwd]}')")
run_hook "$P_TPDIR"; expect_allow "transcriptPath is a directory allows"

# Readerless FIFO as the counter file must not hang the hook: the append
# open blocks until a reader appears, so the open itself has to happen
# inside the timed child (a redirection the outer shell sets up before
# exec'ing timeout would block before the clock ever starts).
FIFOHOME="$TMPH/fifohome"; mkdir -p "$FIFOHOME/hooks"
mkfifo "$FIFOHOME/hooks/counters.jsonl"
T0=$(python3 -c 'import time; print(int(time.time()))')
OUT=$(printf '%s' "$P_GOOD" | timeout 8 env BRAIND_HOME="$FIFOHOME" BRAIND_AGY_CMDLINE='agy --print test' bash "$STOP" 2>/dev/null); EC=$?
ELAPSED=$(( $(python3 -c 'import time; print(int(time.time()))') - T0 ))
[[ "$OUT" == "$ALLOW" && $EC -eq 0 && $ELAPSED -lt 6 ]]; check "readerless FIFO counter bounded allow (${ELAPSED}s<6)" $?

# stalled mkdir / stalled date must not stall the hook (bounded -> allow)
STUB="$TMPH/stubbin"; mkdir -p "$STUB"
for slow in mkdir date; do
  printf '#!/bin/bash\nsleep 10\n' > "$STUB/$slow"; chmod +x "$STUB/$slow"
  T0=$(python3 -c 'import time; print(int(time.time()))')
  OUT=$(printf '%s' "$P_GOOD" | PATH="$STUB:$PATH" BRAIND_HOME="$TMPH/slowhome-$slow" BRAIND_AGY_CMDLINE='agy --print test' bash "$STOP" 2>/dev/null); EC=$?
  ELAPSED=$(( $(python3 -c 'import time; print(int(time.time()))') - T0 ))
  [[ "$OUT" == "$ALLOW" && $EC -eq 0 && $ELAPSED -lt 6 ]]; check "stalled-$slow bounded allow (${ELAPSED}s<6)" $?
  rm -f "$STUB/$slow"
done

# missing tools fail open to the exact allow (no jq / no python3 / no timeout)
mk_stubpath(){ # dir, tools... (bash always linked: the harness invokes `bash $STOP`)
  local d="$1"; shift; mkdir -p "$d"
  ln -sf "$(command -v bash)" "$d/bash"
  local t; for t in "$@"; do ln -sf "$(command -v "$t")" "$d/$t"; done
}
mk_stubpath "$TMPH/nojq" timeout cat date mkdir python3
OUT=$(printf '%s' "$P_GOOD" | PATH="$TMPH/nojq" BRAIND_HOME="$TMPH/home" bash "$STOP" 2>/dev/null); EC=$?
[[ "$OUT" == "$ALLOW" && $EC -eq 0 ]]; check "no jq -> exact allow" $?
mk_stubpath "$TMPH/nopy" timeout cat date mkdir jq
OUT=$(printf '%s' "$P_GOOD" | PATH="$TMPH/nopy" BRAIND_HOME="$TMPH/home" bash "$STOP" 2>/dev/null); EC=$?
[[ "$OUT" == "$ALLOW" && $EC -eq 0 ]]; check "no python3 -> exact allow" $?
mk_stubpath "$TMPH/notimeout" cat date mkdir jq python3
OUT=$(printf '%s' "$P_GOOD" | PATH="$TMPH/notimeout" BRAIND_HOME="$TMPH/home" bash "$STOP" 2>/dev/null); EC=$?
[[ "$OUT" == "$ALLOW" && $EC -eq 0 ]]; check "no timeout -> exact allow" $?

# --- Token budget: S1+S2 <300 proxy when SessionStart ships alongside
if [[ -f "$SS" ]]; then
  SSOUT=$(printf '%s' '{"hookEventName":"SessionStart","cwd":"/tmp"}' | bash "$SS" 2>/dev/null)
  SSTEXT=$(printf '%s' "$SSOUT" | jq -r '[.. | strings] | join(" ")' 2>/dev/null)
  SSTOK=$(printf '%s' "$SSTEXT" | ptokens)
  echo "  token proxy: SessionStart=$SSTOK Stop=$STOK total=$((SSTOK+STOK))"
  [[ $((SSTOK+STOK)) -lt 300 ]]; check "S1+S2 combined <300 proxy tokens ($((SSTOK+STOK)))" $?
else
  echo "  SessionStart script absent (item 25 in flight): asserting S2 headroom only"
  [[ $STOK -lt 150 ]]; check "Stop reason <150 proxy tokens ($STOK; leaves S1 headroom under 300)" $?
fi

# --- hooks.json wires the named Stop sweep
WIRED=$(python3 - "$HERE/../hooks.json" <<'PY'
import json, sys
h = json.load(open(sys.argv[1]))
cmds = [x.get("command", "") for x in h.get("braind-stop-sweep", {}).get("Stop", [])
        if isinstance(x, dict)]
print("WIRED" if any("braind-stop-sweep.sh" in c for c in cmds) else "MISSING")
PY
)
[[ "$WIRED" == "WIRED" ]]; check "hooks.json braind-stop-sweep Stop entry wired ($WIRED)" $?

echo "=== $PASS passed, $FAIL failed ==="
[[ $FAIL -eq 0 ]]
