#!/usr/bin/env bash
# Behavioral tests for the braind Muse lifecycle hooks (item 18).
# Pure stdin/stdout contract tests against Muse 1.4.25 hook shapes:
# payloads verified by fired probes (Stop carries stop_hook_active +
# last_assistant_message; additionalContext is UNSUPPORTED on Stop and
# Pre/PostCompact, supported on SessionStart; Stop re-enters via
# decision:block + reason). Every hook must fail open: exit 0 and no
# blocking output on garbage input or an unwritable counter home (the
# daemon-down case: hooks never talk to the daemon at all).
set -uo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
SCRIPTS="$HERE/../scripts"
SS="$SCRIPTS/braind-session-start.sh"
STOP="$SCRIPTS/braind-stop-sweep.sh"
CO="$SCRIPTS/braind-compact-observe.sh"
PASS=0; FAIL=0
ok(){ printf '  ok  %s\n' "$*"; PASS=$((PASS+1)); }
fail(){ printf ' FAIL %s\n' "$*" >&2; FAIL=$((FAIL+1)); }
check(){ # name, condition-result(0/1)
  if [[ $2 -eq 0 ]]; then ok "$1"; else fail "$1"; fi
}
run_hook(){ # script, payload, [env BRAIND_HOME override]
  local home="${3:-$TMPH}"
  OUT=$(printf '%s' "$2" | BRAIND_HOME="$home" bash "$1" 2>/dev/null); EC=$?
}
TMPH=$(mktemp -d); trap 'rm -rf "$TMPH"' EXIT

# --- SessionStart: additionalContext pointer naming the registered server
run_hook "$SS" '{"hook_event_name":"SessionStart","source":"startup","cwd":"/tmp","session_id":"s1"}'
check "session-start exits 0" $EC
CTX=$(printf '%s' "$OUT" | jq -r '.hookSpecificOutput.additionalContext // empty' 2>/dev/null)
[[ $(printf '%s' "$OUT" | jq -r '.hookSpecificOutput.hookEventName // empty' 2>/dev/null) == "SessionStart" ]]; check "session-start hookEventName" $?
[[ "$CTX" == *'mcp__brains'* && "$CTX" == *'`brains`'* ]]; check "session-start names registered brains server" $?
[[ "$CTX" == *'learn'* && "$CTX" == *'think'* ]]; check "session-start points at think/learn" $?
WORDS=$(printf '%s' "$CTX" | wc -w); [[ $WORDS -lt 220 ]]; check "session-start under 300 tokens (~words=$WORDS)" $?

# --- Stop sweep: blocks exactly once with a nothing-durable escape
run_hook "$STOP" '{"hook_event_name":"Stop","stop_hook_active":false,"last_assistant_message":"done","cwd":"/tmp","session_id":"s1"}'
check "stop exits 0" $EC
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop first fire blocks" $?
REASON=$(printf '%s' "$OUT" | jq -r '.reason // empty' 2>/dev/null)
[[ "$REASON" == *'mcp__brains.learn'* ]]; check "stop reason instructs learn" $?
[[ "$REASON" == *'nothing durable'* ]]; check "stop reason has nothing-durable escape" $?
RWORDS=$(printf '%s' "$REASON" | wc -w); [[ $RWORDS -lt 220 ]]; check "stop reason under 300 tokens (~words=$RWORDS)" $?
# loop guard: second fire is silent
run_hook "$STOP" '{"hook_event_name":"Stop","stop_hook_active":true,"last_assistant_message":"done","cwd":"/tmp","session_id":"s1"}'
check "stop(second) exits 0" $EC
[[ -z "$OUT" ]]; check "stop(second) silent when stop_hook_active" $?

# --- Pre/PostCompact: observe-only counter, never any stdout
run_hook "$CO" '{"hook_event_name":"PreCompact","trigger":"soft","cwd":"/tmp","session_id":"s1"}'
check "precompact exits 0" $EC
[[ -z "$OUT" ]]; check "precompact emits nothing (no unsupported fields)" $?
run_hook "$CO" '{"hook_event_name":"PostCompact","trigger":"soft","cwd":"/tmp","session_id":"s1"}'
check "postcompact exits 0" $EC
[[ -z "$OUT" ]]; check "postcompact emits nothing" $?
CNT="$TMPH/hooks/counters.jsonl"
COMPACT_EVENTS=$(jq -r 'select(.event=="PreCompact" or .event=="PostCompact") | .event' "$CNT" 2>/dev/null | tr '\n' ' ')
[[ -f "$CNT" && "$COMPACT_EVENTS" == "PreCompact PostCompact " ]]; check "compact counter appended both events" $?
[[ $(jq -r 'select(.event=="StopSweep") | .event' "$CNT" 2>/dev/null | wc -l) -ge 1 ]]; check "stop sweep counter recorded" $?

# --- Fail-open: garbage stdin, empty stdin, unwritable counter home (daemon down)
for s in "$SS" "$STOP" "$CO"; do
  run_hook "$s" 'not json at all'; check "$(basename $s) garbage exits 0" $EC
  run_hook "$s" ''; check "$(basename $s) empty exits 0" $EC
  run_hook "$s" '{"hook_event_name":"Stop","stop_hook_active":false}' '/nonexistent/braind/home'
  check "$(basename $s) unwritable-home exits 0" $EC
done
# garbage must never block the stop
run_hook "$STOP" 'not json at all'
[[ "$OUT" != *'"block"'* ]]; check "stop garbage never blocks" $?

# --- hooks.json wires all three lifecycle events to real scripts
python3 - "$HERE/../hooks.json" <<'PY'
import json,sys,os
h=json.load(open(sys.argv[1]))["hooks"]
want={"SessionStart":"braind-session-start.sh","Stop":"braind-stop-sweep.sh",
      "PreCompact":"braind-compact-observe.sh","PostCompact":"braind-compact-observe.sh"}
bad=[]
for ev,script in want.items():
    cmds=[x.get("command","") for grp in h.get(ev,[]) for x in grp.get("hooks",[])]
    if not any(script in c for c in cmds): bad.append(ev)
print("MISSING:"+",".join(bad) if bad else "ALLWIRED")
PY
WIRED=$(python3 - "$HERE/../hooks.json" <<'PY'
import json,sys
h=json.load(open(sys.argv[1]))["hooks"]
want={"SessionStart":"braind-session-start.sh","Stop":"braind-stop-sweep.sh",
      "PreCompact":"braind-compact-observe.sh","PostCompact":"braind-compact-observe.sh"}
bad=[ev for ev,s in want.items() if not any(s in x.get("command","") for g in h.get(ev,[]) for x in g.get("hooks",[]))]
print("ALLWIRED" if not bad else "MISSING:"+",".join(bad))
PY
)
[[ "$WIRED" == "ALLWIRED" ]]; check "hooks.json wires SessionStart/Stop/Pre/PostCompact ($WIRED)" $?

echo "=== $PASS passed, $FAIL failed ==="
[[ $FAIL -eq 0 ]]
