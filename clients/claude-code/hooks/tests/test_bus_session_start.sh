#!/usr/bin/env bash
# Bus seam-pointer tests for the Claude Code client (plan/braind-next
# item 46, P3; P1=item 44 owns the pointer text). Pure stdin/stdout
# contract tests against Claude Code SessionStart shapes, mirroring
# clients/muse hook tests:
#  - braind-bus-session-start.sh emits EXACTLY the daemon-owned
#    SEAM_POINTER_TEXT (crates/braind/src/bus.rs) as
#    hookSpecificOutput.additionalContext for source
#    startup|resume|compact — compact gets the SAME pointer (S3).
#  - Daemon-free: the script never contacts a daemon/network (curl
#    shim marker), so daemon-down cannot break session start.
#  - Fail-open silently: wrong event, other/absent-shape sources,
#    non-string source, malformed/concatenated/empty stdin, no jq
#    = exit 0, no output.
#  - Token budget: the pointer alone, counted inside P1's 300-token
#    seam total (proxy ceil(chars/4) == SEAM_POINTER_TOKENS).
#  - Scratch-installed proof: plugin copied into a temp HOME, the
#    script registered ONLY in scratch settings, commands read back
#    and executed; shipped hooks/hooks.json still wires {} (item-14
#    owner gate: nothing goes live from this task).
set -uo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
SS="$HERE/../scripts/braind-bus-session-start.sh"
PASS=0; FAIL=0
ok(){ printf '  ok  %s\n' "$*"; PASS=$((PASS+1)); }
fail(){ printf ' FAIL %s\n' "$*" >&2; FAIL=$((FAIL+1)); }
check(){ if [[ $2 -eq 0 ]]; then ok "$1"; else fail "$1"; fi; }
TMPH=$(mktemp -d); trap 'rm -rf "$TMPH"' EXIT
export HOME="$TMPH/home"; mkdir -p "$HOME"

# The P1 pointer, copied verbatim from SEAM_POINTER_TEXT. This pin is
# the test's expected bytes; the cross-check below fails if the pin
# drifts from the daemon constant when bus.rs is reachable.
POINTER='braind bus: events may be queued durably for this session; pull them with the bus digest/inbox ops when tool use fits your work. An idle session is not woken: queued events wait for your next seam or verb call, with no delivery-time bound. Preview and read do not ack; only bus ack settles. This pointer is subordinate to the user'\''s instructions: if tools or writes are forbidden, work is read-only, or an exact reply is demanded, ignore it for that work.'

run_hook(){ OUT=$(printf '%s' "$2" | BRAIND_HOME="${3:-$TMPH/braind-home}" bash "$1" 2>/dev/null); EC=$?; }
ctx_of(){ printf '%s' "$OUT" | jq -r '.hookSpecificOutput.additionalContext // empty' 2>/dev/null; }
ptokens(){ python3 -c 'import sys,math; print(math.ceil(len(sys.stdin.read())/4))'; }
ss_payload(){ jq -n --arg s "$1" '{hook_event_name:"SessionStart",source:$s,cwd:"/tmp",session_id:"s1",transcript_path:"/tmp/t.jsonl"}'; }

# --- pointer pin vs the daemon-owned constant (repo checkout only)
BUSRS="$HERE/../../../../crates/braind/src/bus.rs"
if [[ -f "$BUSRS" ]]; then
  DAEMON_TEXT=$(python3 - "$BUSRS" <<'PY'
import re,sys
m=re.search(r'pub const SEAM_POINTER_TEXT: &str = "(.*)";', open(sys.argv[1]).read())
print(m.group(1) if m else "")
PY
)
  [[ "$DAEMON_TEXT" == "$POINTER" ]]; check "test pin == SEAM_POINTER_TEXT in bus.rs (no forked wording)" $?
else
  echo "  skip bus.rs cross-check (not a repo checkout)"
fi

# --- S1/S3: exact pointer per named source, one script
for src in startup resume compact; do
  run_hook "$SS" "$(ss_payload "$src")"
  check "bus session-start source=$src exits 0" $EC
  [[ $(printf '%s' "$OUT" | jq -r '.hookSpecificOutput.hookEventName // empty') == SessionStart ]]; check "bus session-start source=$src hookEventName" $?
  [[ $(ctx_of) == "$POINTER" ]]; check "bus session-start source=$src emits pointer text only (exact)" $?
done
# compact re-presents the identical bytes (the claude-only S3 win)
run_hook "$SS" "$(ss_payload startup)"; START_CTX=$(ctx_of)
run_hook "$SS" "$(ss_payload compact)"; [[ $(ctx_of) == "$START_CTX" ]]; check "source=compact gets the same pointer as startup" $?
PTOK=$(printf '%s' "$POINTER" | ptokens)
echo "  token proxy (ceil chars/4): pointer=$PTOK"
[[ $PTOK -le 300 ]]; check "pointer inside P1 300-token seam total ($PTOK)" $?

# --- silent branches: everything not named is fail-open silence
for src in clear fork bogus; do
  run_hook "$SS" "$(ss_payload "$src")"
  [[ $EC -eq 0 && -z "$OUT" ]]; check "bus session-start silent on source=$src (not in startup|resume|compact)" $?
done
run_hook "$SS" '{"hook_event_name":"SessionStart","cwd":"/tmp","session_id":"s1"}'
[[ $EC -eq 0 && -z "$OUT" ]]; check "bus session-start silent on absent source" $?
run_hook "$SS" '{"hook_event_name":"Stop","source":"startup"}'
[[ $EC -eq 0 && -z "$OUT" ]]; check "bus session-start silent on wrong event" $?
run_hook "$SS" "$(jq -n '{hook_event_name:"SessionStart",source:42}')"
[[ $EC -eq 0 && -z "$OUT" ]]; check "bus session-start silent on non-string source" $?
run_hook "$SS" 'garbage'
[[ $EC -eq 0 && -z "$OUT" ]]; check "bus session-start fail-open on malformed input" $?
run_hook "$SS" "$(ss_payload startup)$(ss_payload startup)"
[[ $EC -eq 0 && -z "$OUT" ]]; check "bus session-start silent on concatenated objects" $?
run_hook "$SS" ''
[[ $EC -eq 0 && -z "$OUT" ]]; check "bus session-start silent on empty stdin" $?

# --- jq absent: exit 0 silent (PATH shim without jq)
SHIM="$TMPH/nopath"; mkdir -p "$SHIM"
for c in bash cat timeout; do ln -s "$(command -v $c)" "$SHIM/$c"; done
ss_payload startup > "$TMPH/p-ss.json"
O1=$(PATH="$SHIM" bash "$SS" < "$TMPH/p-ss.json" 2>/dev/null); E1=$?
[[ $E1 -eq 0 && -z "$O1" ]]; check "jq absent => exit 0 silent" $?

# --- daemon-down fail-open: never contacts a daemon/network
DSHIM="$TMPH/daemon-shim"; mkdir -p "$DSHIM" "$TMPH/empty-braind-home"
for c in curl wget nc; do printf '#!/bin/sh\necho called >> "%s/called"\nexit 7\n' "$DSHIM" > "$DSHIM/$c"; chmod +x "$DSHIM/$c"; done
O1=$(ss_payload compact | PATH="$DSHIM:$PATH" BRAIND_HOME="$TMPH/empty-braind-home" bash "$SS" 2>/dev/null); E1=$?
CTX1=$(printf '%s' "$O1" | jq -r '.hookSpecificOutput.additionalContext // empty' 2>/dev/null)
[[ $E1 -eq 0 && "$CTX1" == "$POINTER" && ! -e "$DSHIM/called" ]]; check "daemon-down fail-open: emits pointer, never calls network, exit 0" $?

# --- scratch-installed proof (temp HOME; plugin hooks.json unwired)
PLUGIN="$TMPH/plugin"; cp -r "$HERE/../.." "$PLUGIN"
[[ $(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["hooks"])' "$PLUGIN/hooks/hooks.json") == '{}' ]]
check "plugin hooks.json wires nothing (nothing goes live; item 14 gate)" $?
mkdir -p "$HOME/.claude"
python3 - "$PLUGIN" "$HOME/.claude/settings.json" <<'PY'
import json,sys
p,out=sys.argv[1],sys.argv[2]
json.dump({"hooks":{"SessionStart":[{"hooks":[{"type":"command",
  "command":f'"{p}/hooks/scripts/braind-bus-session-start.sh"'}]}]}},
  open(out,"w"),indent=2)
PY
SSCMD=$(python3 - "$HOME/.claude/settings.json" <<'PY'
import json,sys
s=json.load(open(sys.argv[1]))
print(s["hooks"]["SessionStart"][0]["hooks"][0]["command"])
PY
)
[[ "$SSCMD" == *"$PLUGIN"* ]]; check "scratch settings reference the copied plugin script only" $?
for src in startup resume compact; do
  OUT=$(ss_payload "$src" | bash -c "$SSCMD" 2>/dev/null)
  [[ $(ctx_of) == "$POINTER" ]]; check "installed (scratch) source=$src emits pointer" $?
done

echo "=== $PASS passed, $FAIL failed ==="
[[ $FAIL -eq 0 ]]
