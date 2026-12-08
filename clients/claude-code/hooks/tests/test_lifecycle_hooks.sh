#!/usr/bin/env bash
# Lifecycle-hook tests for the remaining Claude Code shell hooks
# (SessionStart S1 pointer and Pre/PostCompact observe-only).
# The bus SessionStart pointer and Stop sweep moved to the compiled Rust
# hooks wired in `hooks/hooks.json` (`braind hook session-start|stop
# --harness claude`, tested in `crates/braind/tests/hook_stop.rs`; legacy
# `braind-stop-sweep.sh` and `braind-bus-session-start.sh` deleted under #73).
set -uo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
SCRIPTS="$HERE/../scripts"
SS="$SCRIPTS/braind-session-start.sh"
CO="$SCRIPTS/braind-compact-observe.sh"
PASS=0; FAIL=0
ok(){ printf '  ok  %s\n' "$*"; PASS=$((PASS+1)); }
fail(){ printf ' FAIL %s\n' "$*" >&2; FAIL=$((FAIL+1)); }
check(){ if [[ $2 -eq 0 ]]; then ok "$1"; else fail "$1"; fi; }
TMPH=$(mktemp -d); trap 'rm -rf "$TMPH"' EXIT
export HOME="$TMPH/home"; mkdir -p "$HOME"
run_hook(){ OUT=$(printf '%s' "$2" | BRAIND_HOME="${3:-$TMPH/braind-home}" bash "$1" 2>/dev/null); EC=$?; }
ctx_of(){ printf '%s' "$OUT" | jq -r '.hookSpecificOutput.additionalContext // empty' 2>/dev/null; }
ptokens(){ python3 -c 'import sys,math; print(math.ceil(len(sys.stdin.read())/4))'; }
ss_payload(){ jq -n --arg s "$1" '{hook_event_name:"SessionStart",source:$s,cwd:"/tmp",session_id:"s1",transcript_path:"/tmp/t.jsonl"}'; }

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

# --- compact observe: counter only, never stdout
BH="$TMPH/braind-home"; rm -rf "$BH"
run_hook "$CO" '{"hook_event_name":"PreCompact","trigger":"manual","session_id":"s-9","cwd":"/tmp"}' "$BH"
[[ $EC -eq 0 && -z "$OUT" ]]; check "precompact observe exits 0, no stdout" $?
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
ss_payload startup > "$TMPH/p-ss.json"
printf '%s' '{"hook_event_name":"PreCompact","session_id":"s"}' > "$TMPH/p-co.json"
O1=$(PATH="$SHIM" bash "$SS" < "$TMPH/p-ss.json" 2>/dev/null); E1=$?
O3=$(PATH="$SHIM" bash "$CO" < "$TMPH/p-co.json" 2>/dev/null); E3=$?
[[ $E1 -eq 0 && -z "$O1" && $E3 -eq 0 && -z "$O3" ]]; check "jq absent => all hooks exit 0 silent" $?

# --- daemon-down fail-open: hooks never contact a daemon/network.
DSHIM="$TMPH/daemon-shim"; mkdir -p "$DSHIM"
for c in curl wget nc; do printf '#!/bin/sh\necho called >> "%s/called"\nexit 7\n' "$DSHIM" > "$DSHIM/$c"; chmod +x "$DSHIM/$c"; done
mkdir -p "$TMPH/empty-braind-home"
O1=$(printf '%s' "$(ss_payload startup)" | PATH="$DSHIM:$PATH" BRAIND_HOME="$TMPH/empty-braind-home" bash "$SS" 2>/dev/null); E1=$?
[[ $E1 -eq 0 && -n "$O1" && ! -e "$DSHIM/called" ]]; check "daemon-down fail-open: hooks emit, never call network, exit 0" $?

# --- token budget across S1/S3
echo "  token proxy (ceil chars/4): S1=$SSTOK S3-compact=$CCTOK"
[[ $SSTOK -le 150 ]]; check "S1 pointer <=150 proxy tokens ($SSTOK)" $?
[[ $CCTOK -le 150 ]]; check "S3 compact pointer <=150 proxy tokens ($CCTOK)" $?

# --- scratch-installed proof (temp HOME; plugin hooks.json wires Rust SessionStart + Stop)
PLUGIN="$TMPH/plugin"; cp -r "$HERE/../.." "$PLUGIN"
python3 - "$PLUGIN/hooks/hooks.json" <<'PY'
import json, sys
h = json.load(open(sys.argv[1]))["hooks"]
ss = [x.get("command") for g in h.get("SessionStart", []) for x in g.get("hooks", [])]
st = [x.get("command") for g in h.get("Stop", []) for x in g.get("hooks", [])]
assert ss == ["braind hook session-start --harness claude"], ss
assert st == ["braind hook stop --harness claude"], st
PY
check "plugin hooks.json wires Rust SessionStart + Stop" $?
mkdir -p "$HOME/.claude"
python3 - "$PLUGIN" "$HOME/.claude/settings.json" <<'PY'
import json,sys
p,out=sys.argv[1],sys.argv[2]
def grp(s): return {"hooks":[{"type":"command","command":f'"{p}/hooks/scripts/{s}"'}]}
json.dump({"hooks":{
 "SessionStart":[grp("braind-session-start.sh")],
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
SSCMD=$(cmd_for SessionStart braind-session-start.sh); COCMD=$(cmd_for PreCompact braind-compact-observe.sh)
[[ "$SSCMD" == *"$PLUGIN"* && "$COCMD" == *"$PLUGIN"* ]]; check "scratch settings reference copied plugin scripts only" $?
OUT=$(ss_payload startup | bash -c "$SSCMD" 2>/dev/null)
[[ $(ctx_of) == *'brains'* ]]; check "installed session-start emits pointer" $?
OUT=$(ss_payload compact | bash -c "$SSCMD" 2>/dev/null)
[[ $(ctx_of) == *'compact'* ]]; check "installed session-start compact branch emits re-injection" $?
OUT=$(printf '%s' '{"hook_event_name":"PreCompact","trigger":"manual","session_id":"s-inst"}' | BRAIND_HOME="$TMPH/braind-home" bash -c "$COCMD" 2>/dev/null)
[[ -z "$OUT" ]] && grep -q 's-inst' "$TMPH/braind-home/hooks/counters.jsonl"; check "installed compact-observe counts, no stdout" $?

echo "=== $PASS passed, $FAIL failed ==="
[[ $FAIL -eq 0 ]]
