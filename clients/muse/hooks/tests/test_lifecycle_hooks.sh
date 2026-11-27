#!/usr/bin/env bash
# Behavioral tests for the braind Muse lifecycle hooks (item 18, hardened
# per the 74cd milestone review). Pure stdin/stdout contract tests against
# Muse 1.4.25 hook shapes verified by fired probes:
#  - Stop payload: {cwd, hook_event_name:"Stop", last_assistant_message,
#    session_id, stop_hook_active (boolean), transcript_path (null in
#    exec probes), turn_id}. The session log is nevertheless flushed and
#    findable by session_id at Stop time (probe 2026-11-27).
#  - Stop re-enters ONLY via decision:block; that concatenation corrupts
#    exact/structured replies, so the sweep must be scoped at the shell:
#    block only for a strictly well-formed first Stop in a session that
#    shows braind work AND whose last user prompt imposes no
#    no-tools/no-writes/exact-output restriction. Every other shape is
#    silent (empty stdout, exit 0) — asserted on stdout, not just exit.
#  - Token budget: no native tokenizer is available here, so counts use a
#    documented pinned proxy — ceil(chars/4), the standard ~4 chars/token
#    upper-bound rule for English BPE — reported per block AND in total.
set -uo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
SCRIPTS="$HERE/../scripts"
SS="$SCRIPTS/braind-session-start.sh"
STOP="$SCRIPTS/braind-stop-sweep.sh"
CO="$SCRIPTS/braind-compact-observe.sh"
PASS=0; FAIL=0
ok(){ printf '  ok  %s\n' "$*"; PASS=$((PASS+1)); }
fail(){ printf ' FAIL %s\n' "$*" >&2; FAIL=$((FAIL+1)); }
check(){ if [[ $2 -eq 0 ]]; then ok "$1"; else fail "$1"; fi; }
run_hook(){ # script, payload, [BRAIND_HOME]
  local home="${3:-$TMPH}"
  OUT=$(printf '%s' "$2" | BRAIND_HOME="$home" MUSE_SESSIONS_DIR="$TMPH/no-sessions" bash "$1" 2>/dev/null); EC=$?
}
ptokens(){ python3 -c 'import sys,math; s=sys.stdin.read(); print(math.ceil(len(s)/4))'; }
TMPH=$(mktemp -d); trap 'rm -rf "$TMPH"' EXIT
mkdir -p "$TMPH/brainws/.braind" "$TMPH/neutral"
printf 'name = "braind"\n' > "$TMPH/brainws/.braind/brain.toml"
BRAINCWD="$TMPH/brainws/sub/dir"; mkdir -p "$BRAINCWD"   # ancestor walk must find it
VALID_STOP() { printf '{"hook_event_name":"Stop","stop_hook_active":false,"last_assistant_message":"done","cwd":"%s","session_id":"s-test-1","transcript_path":null,"turn_id":"t1"}' "$1"; }

# --- SessionStart: pointer, subordinated to user instructions
run_hook "$SS" '{"hook_event_name":"SessionStart","source":"startup","cwd":"/tmp","session_id":"s1"}'
check "session-start exits 0" $EC
CTX=$(printf '%s' "$OUT" | jq -r '.hookSpecificOutput.additionalContext // empty' 2>/dev/null)
[[ $(printf '%s' "$OUT" | jq -r '.hookSpecificOutput.hookEventName // empty' 2>/dev/null) == "SessionStart" ]]; check "session-start hookEventName" $?
[[ "$CTX" == *'mcp__brains'* && "$CTX" == *'`brains`'* ]]; check "session-start names registered brains server" $?
[[ "$CTX" == *'learn'* && "$CTX" == *'think'* ]]; check "session-start points at think/learn" $?
[[ "$CTX" == *'subordinate'* && "$CTX" == *'forbids tools'* && "$CTX" == *'structured'* ]]; check "session-start pointer subordinate to user instructions (H1)" $?
SSTOK=$(printf '%s' "$CTX" | ptokens)

# --- Stop in braind scope: blocks once, subordinated reason, counter
run_hook "$STOP" "$(VALID_STOP "$BRAINCWD")"
check "stop(scoped) exits 0" $EC
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(scoped, brain cwd) blocks" $?
REASON=$(printf '%s' "$OUT" | jq -r '.reason // empty' 2>/dev/null)
[[ "$REASON" == *'mcp__brains.learn'* ]]; check "stop reason instructs learn" $?
[[ "$REASON" == *'nothing durable'* ]]; check "stop reason has nothing-durable escape" $?
[[ "$REASON" == *'override'* && "$REASON" == *'Skip it completely'* && "$REASON" == *'forbade tools'* && "$REASON" == *'structured'* ]]; check "stop reason subordinates sweep to user instructions (H1/H2)" $?
[[ "$REASON" == *'finish silently'* ]]; check "stop reason: brains-down finishes silently (H2)" $?
STOK=$(printf '%s' "$REASON" | ptokens)
TOTAL_TOK=$((SSTOK+STOK))
echo "  token proxy (ceil chars/4): SessionStart=$SSTOK Stop=$STOK total=$TOTAL_TOK"
[[ $SSTOK -lt 200 ]]; check "session-start <200 proxy tokens ($SSTOK)" $?
[[ $STOK -lt 200 ]]; check "stop reason <200 proxy tokens ($STOK)" $?
[[ $TOTAL_TOK -lt 400 ]]; check "combined <400 proxy tokens ($TOTAL_TOK)" $?

# loop guard
run_hook "$STOP" "$(VALID_STOP "$BRAINCWD" | sed 's/"stop_hook_active":false/"stop_hook_active":true/')"
check "stop(second) exits 0" $EC
[[ -z "$OUT" ]]; check "stop(second) silent when stop_hook_active" $?

# --- H2 scope: no braind work in session => never blocks
run_hook "$STOP" "$(VALID_STOP "$TMPH/neutral")"
check "stop(unscoped) exits 0" $EC
[[ -z "$OUT" ]]; check "stop(neutral cwd, no transcript evidence) silent (H2 scope)" $?

# transcript evidence: brains tool use in neutral cwd => blocks
TP="$TMPH/tp-brains.jsonl"
{ printf '%s\n' '{"payload_type":"runtime.session","payload":{"event":{"kind":"started","prompt":"fix the hooks and note the gotcha"},"kind":"run"}}'
  printf '%s\n' '{"payload_type":"runtime.session","payload":{"event":{"kind":"assistant_tool_calls_committed","tool_calls":[{"name":"mcp__brains__think","args":"{}"}]},"kind":"run"}}'
} > "$TP"
run_hook "$STOP" "$(VALID_STOP "$TMPH/neutral" | python3 -c 'import json,sys; d=json.load(sys.stdin); d["transcript_path"]=sys.argv[1]; print(json.dumps(d))' "$TP")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(transcript shows brains use) blocks (H2 scope)" $?

# prompt mention alone (no actual tool call) + catalog line must NOT scope in
TP2="$TMPH/tp-mention.jsonl"
{ printf '%s\n' '{"payload_type":"runtime.session","payload":{"event":{"kind":"started","prompt":"what is mcp__brains__think?"},"kind":"run"}}'
  printf '%s\n' '{"payload_type":"runtime.mcp_tool_identity_catalog","payload":{"entries":[{"canonical_id":"mcp__brains__think"}]}}'
} > "$TP2"
run_hook "$STOP" "$(VALID_STOP "$TMPH/neutral" | python3 -c 'import json,sys; d=json.load(sys.stdin); d["transcript_path"]=sys.argv[1]; print(json.dumps(d))' "$TP2")"
[[ -z "$OUT" ]]; check "stop(brains merely mentioned/catalogued) silent (H2 scope)" $?

# --- H1/H2 restriction: last user prompt forbids tools / demands exact =>
#     silent even in braind cwd (shell gate, not model goodwill)
for PROMPT in "Do not call any tools. Reply with exactly: NOTED" \
              "Read-only review; do not write anything. Summarize." \
              "Use structured output: call muse.submit_result when done." \
              "Respond with exactly OK and nothing else"; do
  TP3="$TMPH/tp-restricted.jsonl"
  python3 -c 'import json,sys; print(json.dumps({"payload_type":"runtime.session","payload":{"event":{"kind":"started","prompt":sys.argv[1]},"kind":"run"}}))' "$PROMPT" > "$TP3"
  run_hook "$STOP" "$(VALID_STOP "$BRAINCWD" | python3 -c 'import json,sys; d=json.load(sys.stdin); d["transcript_path"]=sys.argv[1]; print(json.dumps(d))' "$TP3")"
  [[ -z "$OUT" && $EC -eq 0 ]]; check "stop(restricted prompt: ${PROMPT:0:34}...) silent (H1/H2)" $?
done

# --- H3 strict guard: only exactly one Stop object, boolean false, blocks.
#     Every other shape: empty stdout + exit 0 (even in braind scope).
STRICT_SILENT=(
  '{}'
  'null'
  '[]'
  '[{"hook_event_name":"Stop","stop_hook_active":false}]'
  "\"Stop\""
  '{"hook_event_name":"Stop"}'
  '{"hook_event_name":"Stop","stop_hook_active":null}'
  '{"hook_event_name":"Stop","stop_hook_active":"false"}'
  '{"hook_event_name":"Stop","stop_hook_active":0}'
  '{"hook_event_name":"Stop","stop_hook_active":"yes"}'
  '{"stop_hook_active":false}'
  '{"hook_event_name":"PostCompact","stop_hook_active":false}'
  '{"hook_event_name":"Stop","stop_hook_active":false} {"hook_event_name":"Stop","stop_hook_active":false}'
)
i=0
for P in "${STRICT_SILENT[@]}"; do
  i=$((i+1))
  P2=$(printf '%s' "$P" | python3 -c 'import sys; print(sys.stdin.read().replace("\"cwd\":\"\"",""))' 2>/dev/null)
  # inject braind cwd where the shape is an object, so scope cannot mask a guard bug
  if [[ "$P" == '{'* ]]; then
    P=$(printf '%s' "$P" | python3 -c 'import json,sys
try:
    d=json.loads(sys.stdin.read()); d["cwd"]=sys.argv[1]; print(json.dumps(d))
except Exception: print("{}")' "$BRAINCWD")
  fi
  run_hook "$STOP" "$P"
  [[ -z "$OUT" && $EC -eq 0 ]]; check "stop strict-guard shape#$i silent stdout+exit0 (H3)" $?
done

# --- Pre/PostCompact: observe-only counter, never any stdout
run_hook "$CO" '{"hook_event_name":"PreCompact","trigger":"soft","cwd":"/tmp","session_id":"s1"}'
check "precompact exits 0" $EC
[[ -z "$OUT" ]]; check "precompact emits nothing" $?
run_hook "$CO" '{"hook_event_name":"PostCompact","trigger":"soft","cwd":"/tmp","session_id":"s1"}'
check "postcompact exits 0" $EC
[[ -z "$OUT" ]]; check "postcompact emits nothing" $?
CNT="$TMPH/hooks/counters.jsonl"
COMPACT_EVENTS=$(jq -r 'select(.event=="PreCompact" or .event=="PostCompact") | .event' "$CNT" 2>/dev/null | tr '\n' ' ')
[[ -f "$CNT" && "$COMPACT_EVENTS" == "PreCompact PostCompact " ]]; check "compact counter appended both events" $?
[[ $(jq -r 'select(.event=="StopSweep") | .event' "$CNT" 2>/dev/null | wc -l) -ge 1 ]]; check "stop sweep counter recorded" $?

# --- M fail-open: garbage/empty exit 0; unwritable counter home = SILENT
#     no-block for Stop (stdout asserted, not just exit code)
for s in "$SS" "$STOP" "$CO"; do
  run_hook "$s" 'not json at all'; check "$(basename "$s") garbage exits 0" $EC
  run_hook "$s" ''; check "$(basename "$s") empty exits 0" $EC
done
run_hook "$STOP" 'not json at all'
[[ -z "$OUT" ]]; check "stop garbage silent (no block)" $?
run_hook "$STOP" "$(VALID_STOP "$BRAINCWD")" '/dev/null'
check "stop unwritable-home exits 0" $EC
[[ -z "$OUT" ]]; check "stop unwritable-home silent no-block (M counter fail-open)" $?
run_hook "$STOP" "$(VALID_STOP "$BRAINCWD")" '/nonexistent/braind/home'
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop missing-parent home silent no-block (M)" $?

# --- M bounded IO: a stalled mkdir must not stall the hook; no decision
STUB="$TMPH/stubbin"; mkdir -p "$STUB"
printf '#!/bin/bash\nsleep 10\n' > "$STUB/mkdir"; chmod +x "$STUB/mkdir"
for s in "$STOP" "$CO"; do
  PAYLOAD="$(VALID_STOP "$BRAINCWD")"
  [[ "$s" == "$CO" ]] && PAYLOAD='{"hook_event_name":"PreCompact","trigger":"soft","cwd":"/tmp","session_id":"s1"}'
  T0=$(date +%s)
  OUT=$(printf '%s' "$PAYLOAD" | PATH="$STUB:$PATH" BRAIND_HOME="$TMPH/slowhome" MUSE_SESSIONS_DIR="$TMPH/no-sessions" bash "$s" 2>/dev/null); EC=$?
  ELAPSED=$(( $(date +%s) - T0 ))
  [[ $EC -eq 0 && -z "$OUT" && $ELAPSED -lt 6 ]]; check "$(basename "$s") stalled-mkdir bounded silent (${ELAPSED}s<6, no decision) (M)" $?
done

# --- hooks.json wires lifecycle events; rustfmt present in snippet but is
#     installer opt-in (asserted in test_install_hooks.sh)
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
