#!/usr/bin/env bash
# Behavioral tests for the remaining braind Muse shell lifecycle hooks
# (SessionStart, Pre/PostCompact, rustfmt-on-write). The Stop sweep moved to
# the compiled Rust hook (`braind hook stop --harness muse`, tested in
# `crates/braind/tests/hook_stop.rs`; legacy `braind-stop-sweep.sh` deleted
# under item #77 after live swap).
set -uo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
SCRIPTS="$HERE/../scripts"
SS="$SCRIPTS/braind-session-start.sh"
CO="$SCRIPTS/braind-compact-observe.sh"
RF="$SCRIPTS/rustfmt-on-write.sh"
PASS=0; FAIL=0
ok(){ printf '  ok  %s\n' "$*"; PASS=$((PASS+1)); }
fail(){ printf ' FAIL %s\n' "$*" >&2; FAIL=$((FAIL+1)); }
check(){ if [[ $2 -eq 0 ]]; then ok "$1"; else fail "$1"; fi; }
run_hook(){ # script, payload, [BRAIND_HOME]
  local home="${3:-$TMPH}"
  OUT=$(printf '%s' "$2" | BRAIND_HOME="$home" MUSE_SESSIONS_DIR="$TMPH/no-sessions" bash "$1" 2>/dev/null); EC=$?
}
ptokens(){ python3 -c 'import sys,math; s=sys.stdin.read(); print(math.ceil(len(s)/4))'; }
TMPH=$(mktemp -d) || { printf 'FAIL scratch allocation (mktemp) — aborting before any hook runs\n' >&2; exit 1; }
[[ -n "$TMPH" && -d "$TMPH" ]] || { printf 'FAIL scratch allocation (empty) — aborting before any hook runs\n' >&2; exit 1; }
trap 'rm -rf "$TMPH"' EXIT

# --- SessionStart: pointer, subordinated to user instructions
run_hook "$SS" '{"hook_event_name":"SessionStart","source":"startup","cwd":"/tmp","session_id":"s1"}'
check "session-start exits 0" $EC
CTX=$(printf '%s' "$OUT" | jq -r '.hookSpecificOutput.additionalContext // empty' 2>/dev/null)
[[ $(printf '%s' "$OUT" | jq -r '.hookSpecificOutput.hookEventName // empty' 2>/dev/null) == "SessionStart" ]]; check "session-start hookEventName" $?
[[ "$CTX" == *'mcp__brains'* && "$CTX" == *'`brains`'* ]]; check "session-start names registered brains server" $?
[[ "$CTX" == *'learn'* && "$CTX" == *'think'* ]]; check "session-start points at think/learn" $?
[[ "$CTX" == *'ubordinate'* && "$CTX" == *'forbidden'* && "$CTX" == *'structured'* ]]; check "session-start pointer subordinate to user instructions (H1)" $?
SSTOK=$(printf '%s' "$CTX" | ptokens)
SS_OUT="$OUT"

# --- SessionStart P2 (plan/braind-next item 45): the P1 bus seam pointer
SEAM_PIN="braind bus: events may be queued durably; pull with bus digest/inbox. Idle sessions are not woken: no delivery-time bound. Preview/read never ack; only bus ack settles. Subordinate to the user's instructions: ignore if tools or writes are forbidden, work is read-only, or an exact reply is demanded."
BUSRS="$HERE/../../../../crates/braind/src/bus.rs"
SEAM_SRC=$(python3 -c 'import re,sys; m=re.search(r"pub const SEAM_POINTER_TEXT: &str = \"([^\"]*)\";", open(sys.argv[1]).read()); print(m.group(1) if m else "")' "$BUSRS" 2>/dev/null)
[[ -n "$SEAM_SRC" && "$SEAM_SRC" == "$SEAM_PIN" ]]; check "P2 seam pin == SEAM_POINTER_TEXT in bus.rs (verbatim source)" $?
[[ "$CTX" == *"note it once. $SEAM_PIN" ]]; check "session-start APPENDS seam pointer verbatim after legacy pointer (P2)" $?
[[ "$CTX" == 'braind: MCP server `brains`'* ]]; check "session-start legacy pointer prefix unchanged (P2)" $?
SEAMTOK=$(printf '%s' "$SEAM_PIN" | ptokens)
echo "  token proxy (ceil chars/4): session-start=$SSTOK, seam pointer=$SEAMTOK (inside the 300 seam total)"

run_hook "$SS" '{"hook_event_name":"SessionStart","source":"startup","cwd":"/tmp","session_id":"s1"}'
check "session-start(second) exits 0" $EC
[[ "$OUT" == "$SS_OUT" ]]; check "session-start output byte-stable across runs (P2)" $?
run_hook "$SS" 'not json {'
check "session-start(malformed stdin) exits 0" $EC
[[ "$OUT" == "$SS_OUT" ]]; check "session-start(malformed stdin) identical pointer (input-independent)" $?
run_hook "$SS" '' "$TMPH/no-such-braind-home"
check "session-start(empty stdin, bogus BRAIND_HOME) exits 0" $EC
[[ "$OUT" == "$SS_OUT" ]]; check "session-start(empty stdin, bogus BRAIND_HOME) identical pointer (daemon-free)" $?
mkdir -p "$TMPH/nojq"
for t in timeout cat; do ln -s "$(command -v $t)" "$TMPH/nojq/$t"; done
OUT=$(printf '%s' '{"hook_event_name":"SessionStart"}' | PATH="$TMPH/nojq" "$(command -v bash)" "$SS" 2>/dev/null); EC=$?
check "session-start(no jq) exits 0" $EC
[[ -z "$OUT" ]]; check "session-start(no jq) silent" $?

# --- Pre/PostCompact: observe-only counter, never any stdout
run_hook "$CO" '{"hook_event_name":"PreCompact","trigger":"soft","cwd":"/tmp","session_id":"s1"}'
check "precompact exits 0" $EC
[[ -z "$OUT" ]]; check "precompact emits nothing" $?
run_hook "$CO" '{"hook_event_name":"PostCompact","trigger":"soft","cwd":"/tmp","session_id":"s1"}'
check "postcompact exits 0" $EC
[[ -z "$OUT" ]]; check "postcompact emits nothing" $?
run_hook "$CO" '{"hook_event_name":"Stop","trigger":"soft","cwd":"/tmp","session_id":"s1"}'
[[ -z "$OUT" ]]; check "compact-observe ignores non-compact events" $?
CNT="$TMPH/hooks/counters.jsonl"
COMPACT_EVENTS=$(jq -r 'select(.event=="PreCompact" or .event=="PostCompact") | .event' "$CNT" 2>/dev/null | tr '\n' ' ')
[[ -f "$CNT" && "$COMPACT_EVENTS" == "PreCompact PostCompact " ]]; check "compact counter appended both events" $?

# --- M fail-open: garbage/empty exit 0
for s in "$SS" "$CO"; do
  run_hook "$s" 'not json at all'; check "$(basename "$s") garbage exits 0" $EC
  run_hook "$s" ''; check "$(basename "$s") empty exits 0" $EC
done

# --- M bounded IO: stalled mkdir / stalled date / counter FIFO must not stall compact-observe
STUB="$TMPH/stubbin"; mkdir -p "$STUB"
printf '#!/bin/bash\nsleep 10\n' > "$STUB/mkdir"; chmod +x "$STUB/mkdir"
PAYLOAD='{"hook_event_name":"PreCompact","trigger":"soft","cwd":"/tmp","session_id":"s1"}'
T0=$(date +%s)
OUT=$(printf '%s' "$PAYLOAD" | PATH="$STUB:$PATH" BRAIND_HOME="$TMPH/slowhome" MUSE_SESSIONS_DIR="$TMPH/no-sessions" bash "$CO" 2>/dev/null); EC=$?
ELAPSED=$(( $(date +%s) - T0 ))
[[ $EC -eq 0 && -z "$OUT" && $ELAPSED -lt 6 ]]; RC=$?; check "braind-compact-observe.sh stalled-mkdir bounded silent (${ELAPSED}s<6) (M)" $RC
rm -f "$STUB/mkdir"; printf '#!/bin/bash\nsleep 10\n' > "$STUB/date"; chmod +x "$STUB/date"
T0=$(python3 -c 'import time; print(int(time.time()))')
OUT=$(printf '%s' "$PAYLOAD" | PATH="$STUB:$PATH" BRAIND_HOME="$TMPH/slowhome2" MUSE_SESSIONS_DIR="$TMPH/no-sessions" bash "$CO" 2>/dev/null); EC=$?
ELAPSED=$(( $(python3 -c 'import time; print(int(time.time()))') - T0 ))
[[ $EC -eq 0 && $ELAPSED -lt 6 ]]; RC=$?; check "braind-compact-observe.sh stalled-date (counter ts) bounded (${ELAPSED}s<6) (M)" $RC
rm -f "$STUB/date"

FIFOH="$TMPH/fifohome-compact"; mkdir -p "$FIFOH/hooks"
mkfifo "$FIFOH/hooks/counters.jsonl"
T0=$(python3 -c 'import time; print(int(time.time()))')
OUT=$(printf '%s' "$PAYLOAD" | BRAIND_HOME="$FIFOH" MUSE_SESSIONS_DIR="$TMPH/no-sessions" timeout 10 bash "$CO" 2>/dev/null); EC=$?
ELAPSED=$(( $(python3 -c 'import time; print(int(time.time()))') - T0 ))
[[ $EC -eq 0 && -z "$OUT" && $ELAPSED -lt 6 ]]; RC=$?; check "braind-compact-observe.sh counter FIFO (no reader) bounded silent (${ELAPSED}s<6) (open inside timeout)" $RC

# --- hooks.json wires lifecycle events (Stop uses compiled Rust hook)
WIRED=$(python3 - "$HERE/../hooks.json" <<'PY'
import json,sys
h=json.load(open(sys.argv[1]))["hooks"]
want={"SessionStart":("braind-session-start.sh",),"Stop":('"$BRAIND_BIN" hook stop --harness muse',),
      "PreCompact":("braind-compact-observe.sh",),"PostCompact":("braind-compact-observe.sh",)}
bad=[ev for ev,pats in want.items() if not any(any(p in x.get("command","") for p in pats) for g in h.get(ev,[]) for x in g.get("hooks",[]))]
print("ALLWIRED" if not bad else "MISSING:"+",".join(bad))
PY
)
[[ "$WIRED" == "ALLWIRED" ]]; check "hooks.json wires SessionStart/Rust Stop/Pre/PostCompact ($WIRED)" $?

# --- rustfmt-on-write: repo-scoped, quoted, bounded (74cd scoped rustfmt)
if command -v rustfmt >/dev/null 2>&1; then
  WS="$TMPH/rfws"; mkdir -p "$WS/src" "$TMPH/outside"
  BAD='fn main(){println!("hi");}'
  run_rf(){ # payload, [extra PATH prefix] — runs from /tmp on purpose
    OUT=$(cd /tmp && printf '%s' "$1" | PATH="${2:-$PATH}" bash "$RF" 2>/dev/null); EC=$?
  }
  rf_payload(){ python3 -c 'import json,sys; print(json.dumps({"cwd":sys.argv[1],"tool_name":"write_file","tool_input":{"path":sys.argv[2]}}))' "$1" "$2"; }
  printf '%s\n' "$BAD" > "$WS/src/a.rs"
  run_rf "$(rf_payload "$WS" "$WS/src/a.rs")"
  [[ $(cat "$WS/src/a.rs") != "$BAD" ]]; check "rustfmt: in-project absolute path formatted" $?
  printf '%s\n' "$BAD" > "$TMPH/outside/b.rs"
  run_rf "$(rf_payload "$WS" "$TMPH/outside/b.rs")"
  [[ $(cat "$TMPH/outside/b.rs") == "$BAD" ]]; check "rustfmt: out-of-project path untouched (scoped)" $?
  printf '%s\n' "$BAD" > "$WS/src/c.rs"
  run_rf "$(rf_payload "$WS" "src/c.rs")"
  [[ $(cat "$WS/src/c.rs") != "$BAD" ]]; check "rustfmt: relative path resolved against payload cwd (scoped)" $?
  printf '%s\n' "$BAD" > "$TMPH/outside/d.rs"
  run_rf "$(rf_payload "$WS" "../outside/d.rs")"
  [[ $(cat "$TMPH/outside/d.rs") == "$BAD" ]]; check "rustfmt: ../ escape untouched (scoped)" $?
  printf '%s\n' "$BAD" > "$TMPH/outside/e.rs"; ln -s "$TMPH/outside/e.rs" "$WS/src/e.rs"
  run_rf "$(rf_payload "$WS" "$WS/src/e.rs")"
  [[ $(cat "$TMPH/outside/e.rs") == "$BAD" ]]; check "rustfmt: symlink escaping project untouched (scoped)" $?
  WEIRDD="$WS/we ird \$dir"; mkdir -p "$WEIRDD"
  printf '%s\n' "$BAD" > "$WEIRDD/f.rs"
  run_rf "$(rf_payload "$WS" "$WEIRDD/f.rs")"
  [[ $(cat "$WEIRDD/f.rs") != "$BAD" ]]; check "rustfmt: space/\$ path formatted (path quoting)" $?
  printf '%s\n' "$BAD" > "$WS/src/g.txt"
  run_rf "$(rf_payload "$WS" "$WS/src/g.txt")"
  [[ $(cat "$WS/src/g.txt") == "$BAD" && $EC -eq 0 ]]; check "rustfmt: non-.rs untouched" $?
  run_rf 'not json'; check "rustfmt: garbage payload exits 0" $EC
  RFSTUB="$TMPH/rfstub"; mkdir -p "$RFSTUB"
  printf '#!/bin/bash\nsleep 10\n' > "$RFSTUB/rustfmt"; chmod +x "$RFSTUB/rustfmt"
  printf '%s\n' "$BAD" > "$WS/src/h.rs"
  T0=$(date +%s)
  run_rf "$(rf_payload "$WS" "$WS/src/h.rs")" "$RFSTUB:$PATH"
  ELAPSED=$(( $(date +%s) - T0 ))
  [[ $EC -eq 0 && $ELAPSED -lt 8 ]]; check "rustfmt: stalled rustfmt bounded (${ELAPSED}s<8)" $?
else
  echo "  skip rustfmt section (rustfmt not on PATH)"
fi

echo "=== $PASS passed, $FAIL failed ==="
[[ $FAIL -eq 0 ]]
