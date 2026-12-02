#!/usr/bin/env bash
# Lifecycle-hook tests for the Claude Code client (hooks item 8, R2
# fact 01M8DARJD0B64W3E8VKZHWZXT9, seams rev4 01M8D1GQAQE73ABM0445141XT7).
# Pure stdin/stdout contract tests against Claude Code hook shapes
# (docs https://code.claude.com/docs/en/hooks, installed 2.1.334;
# R2 probe-proved SessionStart/UserPromptSubmit additionalContext):
#  - S1 braind-session-start.sh: SessionStart additionalContext
#    pointer; source=compact gets the S3 re-injection text.
#  - S2 braind-stop-sweep.sh: Stop re-entry, DEFAULT-OFF (opt-in
#    marker .braind/stop-sweep.enabled or BRAIND_STOP_SWEEP=1;
#    explicit 0/false/no/off wins), strict stop_hook_active guard,
#    braind scope (brain cwd or an actual brains tool_use parsed
#    from the Muse transcript), sticky no-tools/read-only and
#    last-prompt exact-output gates; unverifiable => silent.
#  - Pre/PostCompact braind-compact-observe.sh: observe-only
#    counter, NO stdout (PreCompact stdout is summarizer
#    instructions on Muse — never a model learn channel).
#  - Daemon-down fail-open: no hook contacts the daemon (curl shim
#    marker), every failure exits 0 silently.
#  - Token budget: pinned proxy ceil(chars/4), per seam and total.
#  - Scratch-installed proof: plugin + settings copied into a temp
#    HOME, commands read back from scratch settings and executed.
#    Zero writes to live config (HOME is the temp dir throughout).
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
TMPH=$(mktemp -d); trap 'rm -rf "$TMPH"' EXIT
export HOME="$TMPH/home"; mkdir -p "$HOME"
mkdir -p "$TMPH/brainws/.braind" "$TMPH/optws/.braind" "$TMPH/neutral"
printf 'name = "braind"\n' > "$TMPH/brainws/.braind/brain.toml"
printf 'name = "braind"\n' > "$TMPH/optws/.braind/brain.toml"
: > "$TMPH/optws/.braind/stop-sweep.enabled"
BRAINCWD="$TMPH/brainws/sub/dir"; mkdir -p "$BRAINCWD"
OPTCWD="$TMPH/optws/sub/dir"; mkdir -p "$OPTCWD"
run_hook(){ OUT=$(printf '%s' "$2" | BRAIND_HOME="${3:-$TMPH/braind-home}" BRAIND_STOP_SWEEP="${STOP_SWEEP_OPTIN:-}" bash "$1" 2>/dev/null); EC=$?; }
run_hook_opt(){ local STOP_SWEEP_OPTIN="$1"; shift; run_hook "$@"; }
ctx_of(){ printf '%s' "$OUT" | jq -r '.hookSpecificOutput.additionalContext // empty' 2>/dev/null; }
ptokens(){ python3 -c 'import sys,math; print(math.ceil(len(sys.stdin.read())/4))'; }
ss_payload(){ jq -n --arg s "$1" '{hook_event_name:"SessionStart",source:$s,cwd:"/tmp",session_id:"s1",transcript_path:"/tmp/t.jsonl"}'; }
stop_payload(){ jq -n --arg cwd "$1" --arg tp "$2" '{hook_event_name:"Stop",stop_hook_active:false,last_assistant_message:"done",cwd:$cwd,session_id:"s-test-1",transcript_path:$tp}'; }
# Muse transcript builders (JSONL: type user/assistant, message.content blocks).
tp_user(){ jq -nc --arg t "$1" '{type:"user",message:{role:"user",content:[{type:"text",text:$t}]}}'; }
tp_asst_text(){ jq -nc --arg t "$1" '{type:"assistant",message:{role:"assistant",content:[{type:"text",text:$t}]}}'; }
tp_tool(){ jq -nc --arg n "$1" --argjson i "$2" '{type:"assistant",message:{role:"assistant",content:[{type:"tool_use",name:$n,input:$i}]}}'; }
mk_tp(){ local out="$1"; shift; : > "$out"; local l; for l in "$@"; do printf '%s\n' "$l" >> "$out"; done; }
TPBENIGN="$TMPH/tp-benign.jsonl"; mk_tp "$TPBENIGN" "$(tp_user 'fix the hooks and note the gotcha')" "$(tp_asst_text 'done')"

# --- S1 SessionStart: pointer, sources, subordination
run_hook "$SS" "$(ss_payload startup)"
check "session-start exits 0" $EC
[[ $(printf '%s' "$OUT" | jq -r '.hookSpecificOutput.hookEventName // empty') == SessionStart ]]; check "session-start hookEventName" $?
CTX=$(ctx_of)
[[ "$CTX" == *'`brains`'* && "$CTX" == *'think'* && "$CTX" == *'learn'* ]]; check "session-start names brains + think/learn" $?
[[ "$CTX" == *'ubordinate'* && "$CTX" == *'exact'* ]]; check "session-start subordinate to user instructions" $?
SSTOK=$(printf '%s' "$CTX" | ptokens)
for src in resume clear fork; do
  run_hook "$SS" "$(ss_payload "$src")"; [[ $(ctx_of) == "$CTX" ]]; check "session-start source=$src same generic pointer" $?
done
run_hook "$SS" "$(ss_payload compact)"; CCTX=$(ctx_of)
[[ "$CCTX" == *'compact'* && "$CCTX" == *'think'* && "$CCTX" != "$CTX" ]]; check "session-start source=compact gets S3 re-injection text" $?
CCTOK=$(printf '%s' "$CCTX" | ptokens)
run_hook "$SS" '{"hook_event_name":"SessionStart","cwd":"/tmp","session_id":"s1"}'
[[ $(ctx_of) == "$CTX" ]]; check "session-start absent source => generic pointer" $?
run_hook "$SS" '{"hook_event_name":"Stop","source":"startup"}'
[[ $EC -eq 0 && -z "$OUT" ]]; check "session-start silent on wrong event" $?
run_hook "$SS" "$(jq -n '{hook_event_name:"SessionStart",source:42}')"
[[ $EC -eq 0 && -z "$OUT" ]]; check "session-start silent on non-string source" $?
run_hook "$SS" 'garbage'
[[ $EC -eq 0 && -z "$OUT" ]]; check "session-start fail-open on malformed input" $?
run_hook "$SS" "$(ss_payload startup)$(ss_payload startup)"
[[ $EC -eq 0 && -z "$OUT" ]]; check "session-start silent on concatenated objects" $?
run_hook "$SS" ''
[[ $EC -eq 0 && -z "$OUT" ]]; check "session-start silent on empty stdin" $?

# --- S2 Stop: default-off, opt-in, explicit-off wins
run_hook "$STOP" "$(stop_payload "$BRAINCWD" "$TPBENIGN")"
check "stop exits 0" $EC
[[ -z "$OUT" ]]; check "stop(brain cwd, benign, NO opt-in) silent (default-off)" $?
run_hook_opt 0 "$STOP" "$(stop_payload "$OPTCWD" "$TPBENIGN")"
[[ -z "$OUT" ]]; check "stop(marker + BRAIND_STOP_SWEEP=0) silent (explicit off wins)" $?
run_hook_opt false "$STOP" "$(stop_payload "$OPTCWD" "$TPBENIGN")"
[[ -z "$OUT" ]]; check "stop(marker + BRAIND_STOP_SWEEP=false) silent (explicit off wins)" $?
run_hook "$STOP" "$(stop_payload "$OPTCWD" "$TPBENIGN")"
check "stop(opt-in marker) exits 0" $EC
SCTX=$(ctx_of)
[[ $(printf '%s' "$OUT" | jq -r '.hookSpecificOutput.hookEventName // empty') == Stop && -n "$SCTX" ]]; check "stop(marker opt-in) emits Stop additionalContext (re-entry)" $?
[[ "$SCTX" == *'learn'* && "$SCTX" == *'nothing durable'* ]]; check "stop sweep instructs learn with nothing-durable escape" $?
[[ "$SCTX" == *'forbade'* || "$SCTX" == *'read-only'* ]]; check "stop sweep subordinates itself to restrictions" $?
[[ "$SCTX" == *'silently'* ]]; check "stop sweep: brains-down finishes silently" $?
[[ -z $(printf '%s' "$OUT" | jq -r '.decision // empty') ]]; check "stop sweep uses additionalContext, not decision:block" $?
STOK=$(printf '%s' "$SCTX" | ptokens)
run_hook_opt 1 "$STOP" "$(stop_payload "$BRAINCWD" "$TPBENIGN")"
[[ -n $(ctx_of) ]]; check "stop(env BRAIND_STOP_SWEEP=1) emits sweep" $?

# loop guard: only a strict first Stop may sweep
for bad in 'true' '"false"' 'null'; do
  P=$(stop_payload "$OPTCWD" "$TPBENIGN" | python3 -c "import json,sys; d=json.load(sys.stdin); d['stop_hook_active']=json.loads('$bad'); print(json.dumps(d))")
  run_hook "$STOP" "$P"; [[ $EC -eq 0 && -z "$OUT" ]]; check "stop(stop_hook_active=$bad) silent (loop guard)" $?
done
P=$(stop_payload "$OPTCWD" "$TPBENIGN" | python3 -c "import json,sys; d=json.load(sys.stdin); del d['stop_hook_active']; print(json.dumps(d))")
run_hook "$STOP" "$P"; [[ -z "$OUT" ]]; check "stop(stop_hook_active missing) silent (loop guard)" $?
P=$(stop_payload "$OPTCWD" "$TPBENIGN" | python3 -c "import json,sys; d=json.load(sys.stdin); d['background_tasks']=[{'id':'t1'}]; print(json.dumps(d))")
run_hook "$STOP" "$P"; [[ -z "$OUT" ]]; check "stop(background_tasks in flight) silent (paused, not done)" $?

# scope: neutral session needs an actual brains tool_use in transcript
run_hook_opt 1 "$STOP" "$(stop_payload "$TMPH/neutral" "$TPBENIGN")"
[[ -z "$OUT" ]]; check "stop(neutral, no brains tool use, env opt-in) silent (scope)" $?
TP="$TMPH/tp-brains.jsonl"
mk_tp "$TP" "$(tp_user 'fix the hooks')" "$(tp_tool mcp__brains__think '{}')" "$(tp_asst_text done)"
run_hook_opt 1 "$STOP" "$(stop_payload "$TMPH/neutral" "$TP")"
[[ -n $(ctx_of) ]]; check "stop(neutral + mcp__brains__ tool_use) emits sweep (scope)" $?
mk_tp "$TP" "$(tp_user 'fix the hooks')" "$(tp_tool mcp__plugin_braind_brains__learn '{}')"
run_hook_opt 1 "$STOP" "$(stop_payload "$TMPH/neutral" "$TP")"
[[ -n $(ctx_of) ]]; check "stop(neutral + plugin tool spelling) emits sweep (scope)" $?
mk_tp "$TP" "$(tp_user 'what is mcp__brains__think?')" "$(tp_tool Bash '{"command":"grep mcp__brains__think ."}')"
run_hook_opt 1 "$STOP" "$(stop_payload "$TMPH/neutral" "$TP")"
[[ -z "$OUT" ]]; check "stop(brains name in prompt/other tool args only) silent (scope)" $?

# restriction gates: sticky tools, last-prompt exact
mk_tp "$TP" "$(tp_user 'Do not call any tools.')" "$(tp_user 'Now fix the hooks please')"
run_hook "$STOP" "$(stop_payload "$OPTCWD" "$TP")"
[[ -z "$OUT" ]]; check "stop(earlier no-tools, last benign) silent (sticky)" $?
mk_tp "$TP" "$(tp_user 'Read-only review, no writes')"
run_hook "$STOP" "$(stop_payload "$OPTCWD" "$TP")"
[[ -z "$OUT" ]]; check "stop(read-only prompt) silent (sticky)" $?
mk_tp "$TP" "$(tp_user 'fix the hooks')" "$(tp_user 'Reply with exactly: OK')"
run_hook "$STOP" "$(stop_payload "$OPTCWD" "$TP")"
[[ -z "$OUT" ]]; check "stop(last prompt exact-output) silent" $?
mk_tp "$TP" "$(tp_user 'What is the capital of France? One word.')"
run_hook "$STOP" "$(stop_payload "$OPTCWD" "$TP")"
[[ -z "$OUT" ]]; check "stop(last prompt 'One word.') silent (probe-observed pollution form)" $?
mk_tp "$TP" "$(tp_user 'Acknowledge in one sentence.')"
run_hook "$STOP" "$(stop_payload "$OPTCWD" "$TP")"
[[ -z "$OUT" ]]; check "stop(last prompt 'in one sentence') silent" $?
mk_tp "$TP" "$(tp_user 'Reply with exactly: OK')" "$(tp_user 'now fix the hooks and note gotchas')"
run_hook "$STOP" "$(stop_payload "$OPTCWD" "$TP")"
[[ -n $(ctx_of) ]]; check "stop(earlier exact, last benign) emits (exact is per-turn)" $?

# unverifiable => silent
run_hook "$STOP" "$(stop_payload "$OPTCWD" "$TMPH/nonexistent.jsonl")"
[[ -z "$OUT" ]]; check "stop(missing transcript) silent (unverifiable)" $?
printf '{bad json\n' > "$TP"; run_hook "$STOP" "$(stop_payload "$OPTCWD" "$TP")"
[[ -z "$OUT" ]]; check "stop(malformed transcript line) silent (unverifiable)" $?
mk_tp "$TP" "$(tp_asst_text done)"; run_hook "$STOP" "$(stop_payload "$OPTCWD" "$TP")"
[[ -z "$OUT" ]]; check "stop(no user prompt in transcript) silent (unverifiable)" $?
run_hook "$STOP" 'garbage'
[[ $EC -eq 0 && -z "$OUT" ]]; check "stop fail-open on malformed stdin" $?

# --- compact observe: counter only, never stdout
BH="$TMPH/braind-home"; rm -rf "$BH"
run_hook "$CO" '{"hook_event_name":"PreCompact","trigger":"manual","session_id":"s-9","cwd":"/tmp"}' "$BH"
[[ $EC -eq 0 && -z "$OUT" ]]; check "precompact observe exits 0, no stdout (stdout=summarizer-only on Muse)" $?
L=$(cat "$BH/hooks/counters.jsonl" 2>/dev/null)
[[ $(printf '%s' "$L" | jq -r '.event+"|"+.trigger+"|"+.session_id' 2>/dev/null) == 'PreCompact|manual|s-9' ]]; check "precompact counter line recorded" $?
run_hook "$CO" '{"hook_event_name":"PostCompact","trigger":"auto","session_id":"s-9"}' "$BH"
[[ -z "$OUT" && $(wc -l < "$BH/hooks/counters.jsonl") -eq 2 ]]; check "postcompact counter appended, no stdout" $?
run_hook "$CO" '{"hook_event_name":"Stop","session_id":"s-9"}' "$BH"
[[ -z "$OUT" && $(wc -l < "$BH/hooks/counters.jsonl") -eq 2 ]]; check "observe ignores non-compact events" $?
run_hook "$CO" 'garbage' "$BH"
[[ $EC -eq 0 && -z "$OUT" ]]; check "observe fail-open on malformed input" $?
mkdir -p "$TMPH/blocked"; : > "$TMPH/blocked/hooks"
run_hook "$CO" '{"hook_event_name":"PreCompact","trigger":"manual","session_id":"s-9"}' "$TMPH/blocked"
[[ $EC -eq 0 && -z "$OUT" ]]; check "observe fail-open when counter home unwritable" $?

# --- jq absent: every hook exits 0 silent (PATH shim without jq)
SHIM="$TMPH/nopath"; mkdir -p "$SHIM"
for c in bash cat timeout dirname mkdir date printf; do ln -s "$(command -v $c)" "$SHIM/$c"; done
# Feed via files: a hook that exits before draining stdin would
# SIGPIPE a piped printf and pipefail would mask its own exit code.
ss_payload startup > "$TMPH/p-ss.json"; stop_payload "$OPTCWD" "$TPBENIGN" > "$TMPH/p-stop.json"
printf '%s' '{"hook_event_name":"PreCompact","session_id":"s"}' > "$TMPH/p-co.json"
O1=$(PATH="$SHIM" bash "$SS" < "$TMPH/p-ss.json" 2>/dev/null); E1=$?
O2=$(PATH="$SHIM" bash "$STOP" < "$TMPH/p-stop.json" 2>/dev/null); E2=$?
O3=$(PATH="$SHIM" bash "$CO" < "$TMPH/p-co.json" 2>/dev/null); E3=$?
[[ $E1 -eq 0 && -z "$O1" && $E2 -eq 0 && -z "$O2" && $E3 -eq 0 && -z "$O3" ]]; check "jq absent => all hooks exit 0 silent" $?

# --- daemon-down fail-open: hooks never contact a daemon/network.
# A curl/wget/nc shim records any invocation; BRAIND_HOME holds no
# token, so an attempted connect would also have nothing to read.
DSHIM="$TMPH/daemon-shim"; mkdir -p "$DSHIM"
for c in curl wget nc; do printf '#!/bin/sh\necho called >> "%s/called"\nexit 7\n' "$DSHIM" > "$DSHIM/$c"; chmod +x "$DSHIM/$c"; done
mkdir -p "$TMPH/empty-braind-home"
O1=$(printf '%s' "$(ss_payload startup)" | PATH="$DSHIM:$PATH" BRAIND_HOME="$TMPH/empty-braind-home" bash "$SS" 2>/dev/null); E1=$?
O2=$(printf '%s' "$(stop_payload "$OPTCWD" "$TPBENIGN")" | PATH="$DSHIM:$PATH" BRAIND_HOME="$TMPH/empty-braind-home" bash "$STOP" 2>/dev/null); E2=$?
[[ $E1 -eq 0 && -n "$O1" && $E2 -eq 0 && -n "$O2" && ! -e "$DSHIM/called" ]]; check "daemon-down fail-open: hooks emit, never call network, exit 0" $?

# --- token budget across S1-S4 (S3 is the SessionStart compact
# branch — alternative to generic, not additive; S4 = Stop itself;
# compact-observe emits 0)
MAXSS=$(( SSTOK > CCTOK ? SSTOK : CCTOK )); TOTAL=$(( MAXSS + STOK ))
echo "  token proxy (ceil chars/4): S1=$SSTOK S3-compact=$CCTOK S2-stop=$STOK worst-case total=$TOTAL"
[[ $SSTOK -le 150 ]]; check "S1 pointer <=150 proxy tokens ($SSTOK)" $?
[[ $CCTOK -le 150 ]]; check "S3 compact pointer <=150 proxy tokens ($CCTOK)" $?
[[ $STOK -le 150 ]]; check "S2 stop sweep <=150 proxy tokens ($STOK)" $?
[[ $TOTAL -lt 300 ]]; check "S1-S4 worst-case total <300 proxy tokens ($TOTAL)" $?

# --- scratch-installed proof (temp HOME; plugin hooks.json unwired)
PLUGIN="$TMPH/plugin"; cp -r "$HERE/../.." "$PLUGIN"
[[ $(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["hooks"])' "$PLUGIN/hooks/hooks.json") == '{}' ]]
check "plugin hooks.json wires nothing (nothing goes live; item 14 gate)" $?
mkdir -p "$HOME/.claude"
python3 - "$PLUGIN" "$HOME/.claude/settings.json" <<'PY'
import json,sys
p,out=sys.argv[1],sys.argv[2]
def grp(s): return {"hooks":[{"type":"command","command":f'"{p}/hooks/scripts/{s}"'}]}
json.dump({"hooks":{
 "SessionStart":[grp("braind-session-start.sh")],
 "Stop":[grp("braind-stop-sweep.sh")],
 "PreCompact":[grp("braind-compact-observe.sh")],
 "PostCompact":[grp("braind-compact-observe.sh")]}},open(out,"w"),indent=2)
PY
cmd_for(){ python3 - "$HOME/.claude/settings.json" "$1" "$2" <<'PY'
import json,sys
s=json.load(open(sys.argv[1]))
for g in s["hooks"].get(sys.argv[2],[]):
    for h in g["hooks"]:
        if sys.argv[3] in h["command"]: print(h["command"])
PY
}
SSCMD=$(cmd_for SessionStart braind-session-start.sh); STCMD=$(cmd_for Stop braind-stop-sweep.sh); COCMD=$(cmd_for PreCompact braind-compact-observe.sh)
[[ "$SSCMD" == *"$PLUGIN"* && "$STCMD" == *"$PLUGIN"* && "$COCMD" == *"$PLUGIN"* ]]; check "scratch settings reference copied plugin scripts only" $?
OUT=$(ss_payload startup | bash -c "$SSCMD" 2>/dev/null)
[[ $(ctx_of) == *'brains'* ]]; check "installed session-start emits pointer" $?
OUT=$(ss_payload compact | bash -c "$SSCMD" 2>/dev/null)
[[ $(ctx_of) == *'compact'* ]]; check "installed session-start compact branch emits re-injection" $?
OUT=$(stop_payload "$OPTCWD" "$TPBENIGN" | BRAIND_HOME="$TMPH/braind-home" bash -c "$STCMD" 2>/dev/null)
[[ $(ctx_of) == *'learn'* ]]; check "installed stop sweep emits under marker opt-in" $?
OUT=$(printf '%s' '{"hook_event_name":"PreCompact","trigger":"manual","session_id":"s-inst"}' | BRAIND_HOME="$TMPH/braind-home" bash -c "$COCMD" 2>/dev/null)
[[ -z "$OUT" ]] && grep -q 's-inst' "$TMPH/braind-home/hooks/counters.jsonl"; check "installed compact-observe counts, no stdout" $?

echo "=== $PASS passed, $FAIL failed ==="
[[ $FAIL -eq 0 ]]
