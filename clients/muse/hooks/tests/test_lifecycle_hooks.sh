#!/usr/bin/env bash
# Behavioral tests for the braind Muse lifecycle hooks (item 18, hardened
# per the 74cd milestone review; Stop sweep made explicitly opt-in and
# reply-safe per review codex-20261127-053656-74cd). Pure stdin/stdout
# contract tests against Muse 1.4.25 hook shapes verified by fired probes:
#  - Stop payload: {cwd, hook_event_name:"Stop", last_assistant_message,
#    session_id, stop_hook_active (boolean), transcript_path (null in
#    exec probes), turn_id}. The session log is nevertheless flushed and
#    findable by session_id at Stop time (probe 2026-11-27).
#  - Stop re-enters ONLY via decision:block; that concatenation corrupts
#    exact/structured replies, so the sweep is DEFAULT-OFF: it blocks
#    only when an explicit opt-in is present (per-workspace marker file
#    .braind/stop-sweep.enabled, or per-session BRAIND_STOP_SWEEP=1),
#    the payload is a strictly well-formed first Stop, the session shows
#    braind work (brain cwd or an actual mcp__brains tool call parsed
#    from the session log's event kind + tool_calls array — prose
#    mentions never count), AND the session's prompts are verifiably
#    complete with no sticky (any-prompt) tools/writes restriction and
#    no exact-output demand on the last prompt (74cd turn 3).
#    Every other shape is silent (empty stdout, exit 0) — asserted on
#    stdout, not just exit.
#  - Token budget: no native tokenizer is available here, so counts use a
#    documented pinned proxy — ceil(chars/4), the standard ~4 chars/token
#    upper-bound rule for English BPE — reported per block AND in total.
set -uo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
SCRIPTS="$HERE/../scripts"
SS="$SCRIPTS/braind-session-start.sh"
STOP="$SCRIPTS/braind-stop-sweep.sh"
CO="$SCRIPTS/braind-compact-observe.sh"
RF="$SCRIPTS/rustfmt-on-write.sh"
PASS=0; FAIL=0
ok(){ printf '  ok  %s\n' "$*"; PASS=$((PASS+1)); }
fail(){ printf ' FAIL %s\n' "$*" >&2; FAIL=$((FAIL+1)); }
check(){ if [[ $2 -eq 0 ]]; then ok "$1"; else fail "$1"; fi; }
run_hook(){ # script, payload, [BRAIND_HOME]
  local home="${3:-$TMPH}"
  OUT=$(printf '%s' "$2" | BRAIND_HOME="$home" BRAIND_STOP_SWEEP="${STOP_SWEEP_OPTIN:-}" MUSE_SESSIONS_DIR="$TMPH/no-sessions" bash "$1" 2>/dev/null); EC=$?
}
ptokens(){ python3 -c 'import sys,math; s=sys.stdin.read(); print(math.ceil(len(s)/4))'; }
run_hook_opt(){ local STOP_SWEEP_OPTIN="$1"; shift; run_hook "$@"; }
TMPH=$(mktemp -d); trap 'rm -rf "$TMPH"' EXIT
mkdir -p "$TMPH/brainws/.braind" "$TMPH/optws/.braind" "$TMPH/neutral"
printf 'name = "braind"\n' > "$TMPH/brainws/.braind/brain.toml"
printf 'name = "braind"\n' > "$TMPH/optws/.braind/brain.toml"
: > "$TMPH/optws/.braind/stop-sweep.enabled"   # per-workspace explicit opt-in
BRAINCWD="$TMPH/brainws/sub/dir"; mkdir -p "$BRAINCWD"   # ancestor walk must find it
OPTCWD="$TMPH/optws/sub/dir"; mkdir -p "$OPTCWD"
VALID_STOP() { printf '{"hook_event_name":"Stop","stop_hook_active":false,"last_assistant_message":"done","cwd":"%s","session_id":"s-test-1","transcript_path":null,"turn_id":"t1"}' "$1"; }
STOPTP() { # cwd, transcript_path -> payload on stdout
  VALID_STOP "$1" | python3 -c 'import json,sys; d=json.load(sys.stdin); d["transcript_path"]=sys.argv[1]; print(json.dumps(d))' "$2"
}
mk_started(){ # prompt, outfile — one runtime.session started line
  python3 -c 'import json,sys; print(json.dumps({"payload_type":"runtime.session","payload":{"event":{"kind":"started","prompt":sys.argv[1]},"kind":"run"}}))' "$1" > "$2"
}
mk_prompts(){ # outfile, prompt... — one started line per prompt, in order.
  # NB: mk_started P /dev/stdout inside a redirected brace group TRUNCATES
  # the group output (O_TRUNC on /dev/stdout), silently keeping only the
  # last prompt — build multi-prompt transcripts only through here.
  local out="$1"; shift; : > "$out"
  local p; for p in "$@"; do mk_started "$p" "$out.one"; cat "$out.one" >> "$out"; done
  rm -f "$out.one"
}
TPBENIGN="$TMPH/tp-benign.jsonl"; mk_started "fix the hooks and note the gotcha" "$TPBENIGN"
# Observed Muse 1.4.25 active-turn user-steer shapes (74cd turn 4;
# session 01a219be-5700 lines 567-569): runtime.user_intent.accepted
# (surface main, model_messages/refill_blocks text) -> runtime.session
# inbox_item_queued (source {source:user_steer}, disposition steer,
# payload.prompt + body) -> runtime.user_intent.materialized with
# outcome.kind active_run_delivery. Builders emit those exact fields.
mk_intent(){ # text, outfile — runtime.user_intent.accepted line
  python3 -c 'import json,sys; t=sys.argv[1]; print(json.dumps({"payload_type":"runtime.user_intent.accepted","payload":{"surface":"main","semantic_kind":{"kind":"chat"},"intent_id":"i-1","model_messages":[{"content":[{"kind":"text","text":t}]}],"refill_blocks":[{"kind":"text","text":t}]}}))' "$1" > "$2"
}
mk_steer(){ # text, outfile, [source] — inbox_item_queued line
  python3 -c 'import json,sys; t=sys.argv[1]; src=sys.argv[3] if len(sys.argv)>3 else "user_steer"; print(json.dumps({"payload_type":"runtime.session","payload":{"event":{"kind":"inbox_item_queued","disposition":"steer","body":t,"payload":{"prompt":t},"source":{"source":src}},"kind":"run"}}))' "$1" "$2" "${3:-user_steer}" > "$2"
}
mk_materialized(){ # outfile, [outcome_kind] — runtime.user_intent.materialized line
  python3 -c 'import json,sys; k=sys.argv[2] if len(sys.argv)>2 else "active_run_delivery"; print(json.dumps({"payload_type":"runtime.user_intent.materialized","payload":{"intent_id":"i-1","outcome":{"kind":k,"run_id":"r-1","delivery_record_id":"d-1"}}}))' "$1" "${2:-active_run_delivery}" > "$1"
}
catfiles(){ # outfile, infile... — concatenate line files in order
  local out="$1"; shift; : > "$out"; local f; for f in "$@"; do cat "$f" >> "$out"; done
}

# --- SessionStart: pointer, subordinated to user instructions
run_hook "$SS" '{"hook_event_name":"SessionStart","source":"startup","cwd":"/tmp","session_id":"s1"}'
check "session-start exits 0" $EC
CTX=$(printf '%s' "$OUT" | jq -r '.hookSpecificOutput.additionalContext // empty' 2>/dev/null)
[[ $(printf '%s' "$OUT" | jq -r '.hookSpecificOutput.hookEventName // empty' 2>/dev/null) == "SessionStart" ]]; check "session-start hookEventName" $?
[[ "$CTX" == *'mcp__brains'* && "$CTX" == *'`brains`'* ]]; check "session-start names registered brains server" $?
[[ "$CTX" == *'learn'* && "$CTX" == *'think'* ]]; check "session-start points at think/learn" $?
[[ "$CTX" == *'subordinate'* && "$CTX" == *'forbids tools'* && "$CTX" == *'structured'* ]]; check "session-start pointer subordinate to user instructions (H1)" $?
SSTOK=$(printf '%s' "$CTX" | ptokens)

# --- Stop DEFAULT-OFF: braind scope alone never blocks (74cd capture gate)
run_hook "$STOP" "$(STOPTP "$BRAINCWD" "$TPBENIGN")"
check "stop(default-off) exits 0" $EC
[[ -z "$OUT" ]]; check "stop(brain cwd, benign prompt, NO opt-in) silent (default-off)" $?
run_hook "$STOP" "$(VALID_STOP "$BRAINCWD")"
[[ -z "$OUT" ]]; check "stop(brain cwd, no transcript, NO opt-in) silent (default-off)" $?
run_hook_opt 0 "$STOP" "$(STOPTP "$BRAINCWD" "$TPBENIGN")"
[[ -z "$OUT" ]]; check "stop(BRAIND_STOP_SWEEP=0) silent (explicit off)" $?
run_hook_opt false "$STOP" "$(STOPTP "$BRAINCWD" "$TPBENIGN")"
[[ -z "$OUT" ]]; check "stop(BRAIND_STOP_SWEEP=false) silent (explicit off)" $?
run_hook_opt 1 "$STOP" "$(STOPTP "$TMPH/neutral" "$TPBENIGN")"
[[ -z "$OUT" ]]; check "stop(env opt-in but unscoped neutral session) silent" $?
# Explicit per-run disable beats a workspace marker (74cd turn 4): a
# caller requiring guaranteed no-write/exact-output must win.
run_hook_opt 0 "$STOP" "$(STOPTP "$OPTCWD" "$TPBENIGN")"
[[ -z "$OUT" ]]; check "stop(marker + BRAIND_STOP_SWEEP=0) silent (explicit disable wins)" $?
run_hook_opt false "$STOP" "$(STOPTP "$OPTCWD" "$TPBENIGN")"
[[ -z "$OUT" ]]; check "stop(marker + BRAIND_STOP_SWEEP=false) silent (explicit disable wins)" $?

# --- Stop explicit opt-in capture: marker file, then env var
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPBENIGN")"
check "stop(opt-in marker) exits 0" $EC
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(workspace marker opt-in) blocks" $?
REASON=$(printf '%s' "$OUT" | jq -r '.reason // empty' 2>/dev/null)
[[ "$REASON" == *'mcp__brains.learn'* ]]; check "stop reason instructs learn" $?
[[ "$REASON" == *'nothing durable'* ]]; check "stop reason has nothing-durable escape" $?
[[ "$REASON" == *'override'* && "$REASON" == *'Skip it completely'* && "$REASON" == *'forbade tools'* && "$REASON" == *'structured'* ]]; check "stop reason subordinates sweep to user instructions (H1/H2)" $?
[[ "$REASON" == *'finish silently'* ]]; check "stop reason: brains-down finishes silently (H2)" $?
run_hook_opt 1 "$STOP" "$(STOPTP "$BRAINCWD" "$TPBENIGN")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(session env opt-in BRAIND_STOP_SWEEP=1) blocks" $?
STOK=$(printf '%s' "$REASON" | ptokens)
TOTAL_TOK=$((SSTOK+STOK))
echo "  token proxy (ceil chars/4): SessionStart=$SSTOK Stop=$STOK total=$TOTAL_TOK"
[[ $SSTOK -lt 200 ]]; check "session-start <200 proxy tokens ($SSTOK)" $?
[[ $STOK -lt 200 ]]; check "stop reason <200 proxy tokens ($STOK)" $?
[[ $TOTAL_TOK -lt 400 ]]; check "combined <400 proxy tokens ($TOTAL_TOK)" $?

# loop guard (opted-in workspace, so only the guard can silence it)
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPBENIGN" | python3 -c 'import json,sys; d=json.load(sys.stdin); d["stop_hook_active"]=True; print(json.dumps(d))')"
check "stop(second) exits 0" $EC
[[ -z "$OUT" ]]; check "stop(second) silent when stop_hook_active" $?

# --- Opt-in still requires a verifiable, unrestricted last user prompt:
#     no transcript / no prompt in transcript => silent (never guess)
run_hook "$STOP" "$(VALID_STOP "$OPTCWD")"
[[ -z "$OUT" ]]; check "stop(opt-in, transcript unverifiable) silent (reply-safe)" $?
TPNOPROMPT="$TMPH/tp-noprompt.jsonl"
printf '%s\n' '{"payload_type":"runtime.mcp_tool_identity_catalog","payload":{"entries":[]}}' > "$TPNOPROMPT"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPNOPROMPT")"
[[ -z "$OUT" ]]; check "stop(opt-in, no user prompt in transcript) silent (reply-safe)" $?

# --- H2 scope: no braind work in session => never blocks (even opted in)
run_hook_opt 1 "$STOP" "$(STOPTP "$TMPH/neutral" "$TPBENIGN")"
check "stop(unscoped) exits 0" $EC
[[ -z "$OUT" ]]; check "stop(neutral cwd, no transcript evidence) silent (H2 scope)" $?

# transcript evidence: actual brains tool call in neutral cwd => blocks w/ opt-in
TP="$TMPH/tp-brains.jsonl"
{ printf '%s\n' '{"payload_type":"runtime.session","payload":{"event":{"kind":"started","prompt":"fix the hooks and note the gotcha"},"kind":"run"}}'
  printf '%s\n' '{"payload_type":"runtime.session","payload":{"event":{"kind":"assistant_tool_calls_committed","tool_calls":[{"name":"mcp__brains__think","args":"{}"}]},"kind":"run"}}'
} > "$TP"
run_hook_opt 1 "$STOP" "$(STOPTP "$TMPH/neutral" "$TP")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(actual brains tool call + opt-in) blocks (H2 scope)" $?
run_hook "$STOP" "$(STOPTP "$TMPH/neutral" "$TP")"
[[ -z "$OUT" ]]; check "stop(actual brains tool call, NO opt-in) silent (default-off)" $?

# --- Event-kind parsing: prose mentions are NOT tool use (74cd).
# (a) another tool's ARGS mentioning a brains tool name, on a real
#     assistant_tool_calls_committed line, must not scope in.
TPARGS="$TMPH/tp-args-mention.jsonl"
{ printf '%s\n' '{"payload_type":"runtime.session","payload":{"event":{"kind":"started","prompt":"search the repo please"},"kind":"run"}}'
  printf '%s\n' '{"payload_type":"runtime.session","payload":{"event":{"kind":"assistant_tool_calls_committed","tool_calls":[{"name":"muse.search","args":"{\"pattern\":\"mcp__brains__think\"}"}]},"kind":"run"}}'
} > "$TPARGS"
run_hook_opt 1 "$STOP" "$(STOPTP "$TMPH/neutral" "$TPARGS")"
[[ -z "$OUT" ]]; check "stop(brains name only in another tool's args) silent (event-kind parsing)" $?
# (b) a brains tool name under a DIFFERENT event kind must not scope in.
TPKIND="$TMPH/tp-wrong-kind.jsonl"
{ printf '%s\n' '{"payload_type":"runtime.session","payload":{"event":{"kind":"started","prompt":"search the repo please"},"kind":"run"}}'
  printf '%s\n' '{"payload_type":"runtime.session","payload":{"event":{"kind":"tool_catalog","tool_calls":[{"name":"mcp__brains__think"}]},"kind":"run"}}'
} > "$TPKIND"
run_hook_opt 1 "$STOP" "$(STOPTP "$TMPH/neutral" "$TPKIND")"
[[ -z "$OUT" ]]; check "stop(brains name under non-committed event kind) silent (event-kind parsing)" $?
# (c) a malformed (non-JSON) line containing both magic strings must not scope in.
TPBAD="$TMPH/tp-badline.jsonl"
{ printf '%s\n' '{"payload_type":"runtime.session","payload":{"event":{"kind":"started","prompt":"search the repo please"},"kind":"run"}}'
  printf '%s\n' 'garbage assistant_tool_calls_committed mcp__brains__think trailing'
} > "$TPBAD"
run_hook_opt 1 "$STOP" "$(STOPTP "$TMPH/neutral" "$TPBAD")"
[[ -z "$OUT" ]]; check "stop(non-JSON line with both magic strings) silent (event-kind parsing)" $?
# (d) prompt mention alone + catalog line must NOT scope in (pre-existing).
TP2="$TMPH/tp-mention.jsonl"
{ printf '%s\n' '{"payload_type":"runtime.session","payload":{"event":{"kind":"started","prompt":"what is mcp__brains__think?"},"kind":"run"}}'
  printf '%s\n' '{"payload_type":"runtime.mcp_tool_identity_catalog","payload":{"entries":[{"canonical_id":"mcp__brains__think"}]}}'
} > "$TP2"
run_hook_opt 1 "$STOP" "$(STOPTP "$TMPH/neutral" "$TP2")"
[[ -z "$OUT" ]]; check "stop(brains merely mentioned/catalogued) silent (H2 scope)" $?

# --- Last-prompt selection: the LAST user prompt governs; turn.input.user
#     payloads (no "started" kind) are parsed too (event-kind parsing).
TPLAST="$TMPH/tp-last.jsonl"
mk_prompts "$TPLAST" "fix the hooks and note the gotcha" "Do not call any tools. Reply with exactly: NOTED"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPLAST")"
[[ -z "$OUT" ]]; check "stop(earlier benign, LAST prompt restricted) silent" $?
# Sticky restrictions (74cd turn 3): a tools/writes restriction binds the
# whole session — an ordinary follow-up like "Continue." never lifts it.
mk_prompts "$TPLAST" "Do not call any tools. Reply with exactly: NOTED" "fix the hooks and note the gotcha"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPLAST")"
[[ -z "$OUT" ]]; check "stop(earlier sticky tools restriction, LAST prompt benign) silent (sticky)" $?
mk_prompts "$TPLAST" "No tools or writes for this entire session" "Continue."
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPLAST")"
[[ -z "$OUT" ]]; check "stop(session-wide restriction then 'Continue.') silent (sticky, 74cd turn 3)" $?
mk_prompts "$TPLAST" "Read-only review for this session, thanks" "Now fix the hooks and note the gotcha"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPLAST")"
[[ -z "$OUT" ]]; check "stop(earlier read-only restriction, LAST benign) silent (sticky)" $?
# An exact-output demand is per-turn (not sticky): once a later ordinary
# prompt governs the turn, the opted-in sweep may block again.
mk_prompts "$TPLAST" "Reply with exactly: OK" "fix the hooks and note the gotcha"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPLAST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(earlier exact-only demand, LAST prompt benign + opt-in) blocks (exact is per-turn)" $?
TPTIU="$TMPH/tp-tiu.jsonl"
printf '%s\n' '{"payload_type":"turn.input.user","payload":{"prompt":"Do not call any tools. Reply with exactly: NOTED"}}' > "$TPTIU"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPTIU")"
[[ -z "$OUT" ]]; check "stop(turn.input.user restricted prompt) silent (event-kind parsing)" $?
printf '%s\n' '{"payload_type":"turn.input.user","payload":{"prompt":"fix the hooks and note the gotcha"}}' > "$TPTIU"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPTIU")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(turn.input.user benign prompt + opt-in) blocks (event-kind parsing)" $?

# --- Active-turn user steers (74cd turn 4, observed shapes): a steer
# delivered DURING the turn is a user instruction in chronological
# order. Sticky steers bind the session; an exact-output steer binds
# the current turn (last instruction); background/subagent inbox
# deliveries are NOT user instructions; an undecodable user delivery
# makes eligibility unknown => silent.
TPST="$TMPH/tp-steer.jsonl"; L1="$TMPH/l1"; L2="$TMPH/l2"; L3="$TMPH/l3"; L4="$TMPH/l4"
mk_started "fix the hooks and note the gotcha" "$L1"
mk_intent "Do not call any tools. Reply only with OK." "$L2"
mk_steer "Do not call any tools. Reply only with OK." "$L3"
mk_materialized "$L4"
catfiles "$TPST" "$L1" "$L2" "$L3" "$L4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(benign start + restricted user_steer delivery) silent (74cd turn 4)" $?
# Accepted intent alone (no inbox line yet) already counts.
catfiles "$TPST" "$L1" "$L2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(restricted user_intent.accepted) silent (74cd turn 4)" $?
# Inbox user_steer alone counts.
catfiles "$TPST" "$L1" "$L3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(restricted inbox user_steer alone) silent (74cd turn 4)" $?
# Benign steer keeps the opted-in sweep eligible.
mk_intent "also mention the second gotcha" "$L2"; mk_steer "also mention the second gotcha" "$L3"
catfiles "$TPST" "$L1" "$L2" "$L3" "$L4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(benign user steer + opt-in) blocks" $?
# Exact steer, then a later benign prompt: exact is per-turn => blocks.
mk_intent "Reply only with OK." "$L2"; mk_steer "Reply only with OK." "$L3"
mk_started "fix the hooks and note the gotcha" "$L4"
catfiles "$TPST" "$L1" "$L2" "$L3" "$L4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(exact steer then later benign prompt) blocks (exact per-turn)" $?
# Background/subagent inbox text mentioning restrictions is NOT a user
# instruction and must not suppress the sweep.
mk_steer "Do not call any tools. Reply only with OK." "$L3" "background_task_terminal"
mk_materialized "$L4" "top_level_turn_started"
catfiles "$TPST" "$L1" "$L3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(background inbox w/ restriction text) blocks (not a user instruction)" $?
mk_steer "Do not call any tools. Reply only with OK." "$L3" "subagent_result"
catfiles "$TPST" "$L1" "$L3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(subagent inbox w/ restriction text) blocks (not a user instruction)" $?
# Undecodable user deliveries => eligibility unknown => silent.
printf '%s\n' '{"payload_type":"runtime.user_intent.accepted","payload":{"surface":"main","semantic_kind":{"kind":"chat"},"model_messages":[{"content":[{"kind":"image","data":"x"}]}]}}' > "$L2"
catfiles "$TPST" "$L1" "$L2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(undecodable user_intent.accepted) silent (unknown eligibility)" $?
printf '%s\n' '{"payload_type":"runtime.session","payload":{"event":{"kind":"inbox_item_queued","disposition":"steer","source":{"source":"user_steer"},"payload":{}},"kind":"run"}}' > "$L3"
catfiles "$TPST" "$L1" "$L3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(user_steer with no decodable text) silent (unknown eligibility)" $?
printf '%s\n' '{"payload_type":"runtime.session","payload":{"event":{"kind":"inbox_item_queued","disposition":"steer","body":"hi","payload":{"prompt":"hi"}},"kind":"run"}}' > "$L3"
catfiles "$TPST" "$L1" "$L3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(inbox_item_queued with undecodable source) silent (unknown eligibility)" $?
mk_materialized "$L4" "some_future_outcome"
catfiles "$TPST" "$L1" "$L4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(unknown materialized outcome) silent (unassociable delivery)" $?

# --- H1/H2 restriction: last user prompt forbids tools / demands exact =>
#     silent even when opted in (shell gate, not model goodwill)
for PROMPT in "Do not call any tools. Reply with exactly: NOTED" \
              "Don't call any tools, just answer." \
              "Never use tools for this; answer directly." \
              "Read-only review; do not write anything. Summarize." \
              "Use structured output: call muse.submit_result when done." \
              "Respond with exactly OK and nothing else" \
              "Reply only with the word OK" \
              "Output JSON only, no prose." \
              "Return only the JSON object, nothing else." \
              "Please avoid all tool calls." \
              "Avoid calling tools; just answer." \
              "Refrain from using tools here." \
              "Don't save this in memory" \
              "Do not save this to memory please" \
              "Return a JSON object conforming to the following schema." \
              "Output a JSON object matching this schema: {}" \
              "Respond with valid JSON conforming to the schema above." \
              "No tools or writes for this entire session."; do
  TP3="$TMPH/tp-restricted.jsonl"; mk_started "$PROMPT" "$TP3"
  run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TP3")"
  [[ -z "$OUT" && $EC -eq 0 ]]; check "stop(restricted prompt: ${PROMPT:0:34}...) silent (H1/H2)" $?
done

# --- H3 strict guard: only exactly one Stop object, boolean false, blocks.
#     Every other shape: empty stdout + exit 0 (even opted-in braind scope).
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
  '{"hook_event_name":"stop","stop_hook_active":false}'
  '{"hook_event_name":"Stop","stop_hook_active":false} {"hook_event_name":"Stop","stop_hook_active":false}'
  '{"hook_event_name":"Stop","stop_hook_active":false} trailing-garbage'
  '{"hook_event_name":"Stop","stop_hook_active":false'
)
i=0
for P in "${STRICT_SILENT[@]}"; do
  i=$((i+1))
  # inject opted-in cwd + benign transcript where the shape is a parseable
  # object, so scope/opt-in cannot mask a guard bug
  if [[ "$P" == '{'* ]]; then
    P=$(printf '%s' "$P" | python3 -c 'import json,sys
raw=sys.stdin.read()
try:
    d=json.loads(raw); d["cwd"]=sys.argv[1]; d["transcript_path"]=sys.argv[2]; print(json.dumps(d))
except Exception: print(raw)' "$OPTCWD" "$TPBENIGN")
  fi
  run_hook "$STOP" "$P"
  [[ -z "$OUT" && $EC -eq 0 ]]; check "stop strict-guard shape#$i silent stdout+exit0 (H3)" $?
done

# malformed session references: directory transcript, traversal session id
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TMPH")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(transcript_path is a directory) silent" $?
PAYLOAD_TRAV=$(VALID_STOP "$OPTCWD" | python3 -c 'import json,sys; d=json.load(sys.stdin); d["session_id"]="../../etc/passwd"; print(json.dumps(d))')
run_hook "$STOP" "$PAYLOAD_TRAV"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(path-traversal session_id) silent" $?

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
[[ $(jq -r 'select(.event=="StopSweep") | .event' "$CNT" 2>/dev/null | wc -l) -ge 1 ]]; check "stop sweep counter recorded (opt-in captures only)" $?

# --- M fail-open: garbage/empty exit 0; unwritable counter home = SILENT
#     no-block for Stop (stdout asserted, not just exit code)
for s in "$SS" "$STOP" "$CO"; do
  run_hook "$s" 'not json at all'; check "$(basename "$s") garbage exits 0" $EC
  run_hook "$s" ''; check "$(basename "$s") empty exits 0" $EC
done
run_hook "$STOP" 'not json at all'
[[ -z "$OUT" ]]; check "stop garbage silent (no block)" $?
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPBENIGN")" '/dev/null'
check "stop unwritable-home exits 0" $EC
[[ -z "$OUT" ]]; check "stop unwritable-home silent no-block (M counter fail-open)" $?
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPBENIGN")" '/nonexistent/braind/home'
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop missing-parent home silent no-block (M)" $?

# --- M bounded IO: stalled mkdir / stalled date must not stall the hook
STUB="$TMPH/stubbin"; mkdir -p "$STUB"
printf '#!/bin/bash\nsleep 10\n' > "$STUB/mkdir"; chmod +x "$STUB/mkdir"
for s in "$STOP" "$CO"; do
  PAYLOAD="$(STOPTP "$OPTCWD" "$TPBENIGN")"
  [[ "$s" == "$CO" ]] && PAYLOAD='{"hook_event_name":"PreCompact","trigger":"soft","cwd":"/tmp","session_id":"s1"}'
  T0=$(date +%s)
  OUT=$(printf '%s' "$PAYLOAD" | PATH="$STUB:$PATH" BRAIND_HOME="$TMPH/slowhome" MUSE_SESSIONS_DIR="$TMPH/no-sessions" bash "$s" 2>/dev/null); EC=$?
  ELAPSED=$(( $(date +%s) - T0 ))
  [[ $EC -eq 0 && -z "$OUT" && $ELAPSED -lt 6 ]]; RC=$?; check "$(basename "$s") stalled-mkdir bounded silent (${ELAPSED}s<6, no decision) (M)" $RC
done
rm -f "$STUB/mkdir"; printf '#!/bin/bash\nsleep 10\n' > "$STUB/date"; chmod +x "$STUB/date"
for s in "$STOP" "$CO"; do
  PAYLOAD="$(STOPTP "$OPTCWD" "$TPBENIGN")"
  [[ "$s" == "$CO" ]] && PAYLOAD='{"hook_event_name":"PreCompact","trigger":"soft","cwd":"/tmp","session_id":"s1"}'
  T0=$(python3 -c 'import time; print(int(time.time()))')
  OUT=$(printf '%s' "$PAYLOAD" | PATH="$STUB:$PATH" BRAIND_HOME="$TMPH/slowhome2" MUSE_SESSIONS_DIR="$TMPH/no-sessions" bash "$s" 2>/dev/null); EC=$?
  ELAPSED=$(( $(python3 -c 'import time; print(int(time.time()))') - T0 ))
  [[ $EC -eq 0 && $ELAPSED -lt 6 ]]; RC=$?; check "$(basename "$s") stalled-date (counter ts) bounded (${ELAPSED}s<6) (M)" $RC
done
rm -f "$STUB/date"

# --- M counter open inside timeout (74cd turn 3): a counter FIFO with no
#     reader blocks the open itself; both counter writers must still
#     finish bounded, exit 0, and (Stop) emit no block decision.
for s in "$STOP" "$CO"; do
  FIFOH="$TMPH/fifohome-$(basename "$s")"; mkdir -p "$FIFOH/hooks"
  mkfifo "$FIFOH/hooks/counters.jsonl"
  PAYLOAD="$(STOPTP "$OPTCWD" "$TPBENIGN")"
  [[ "$s" == "$CO" ]] && PAYLOAD='{"hook_event_name":"PreCompact","trigger":"soft","cwd":"/tmp","session_id":"s1"}'
  T0=$(python3 -c 'import time; print(int(time.time()))')
  OUT=$(printf '%s' "$PAYLOAD" | BRAIND_HOME="$FIFOH" MUSE_SESSIONS_DIR="$TMPH/no-sessions" timeout 10 bash "$s" 2>/dev/null); EC=$?
  ELAPSED=$(( $(python3 -c 'import time; print(int(time.time()))') - T0 ))
  [[ $EC -eq 0 && -z "$OUT" && $ELAPSED -lt 6 ]]; RC=$?; check "$(basename "$s") counter FIFO (no reader) bounded silent (${ELAPSED}s<6) (open inside timeout)" $RC
done

# --- Unknown eligibility defaults to no sweep (74cd turn 3): a session
#     log larger than the tail window (earlier prompts unverifiable), or
#     with a malformed line, can hide a sticky restriction => silent.
TPHUGE="$TMPH/tp-huge.jsonl"
python3 - "$TPHUGE" <<'PY'
import json,sys
pad=json.dumps({"payload_type":"runtime.session","payload":{"event":{"kind":"output","text":"x"*70000},"kind":"run"}})
with open(sys.argv[1],"w") as f:
    for _ in range(70): f.write(pad+"\n")  # >4MiB
    f.write(json.dumps({"payload_type":"runtime.session","payload":{"event":{"kind":"started","prompt":"fix the hooks and note the gotcha"},"kind":"run"}})+"\n")
PY
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPHUGE")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(transcript beyond tail window) silent (unknown eligibility)" $?
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPBAD")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(malformed session-log line, braind cwd) silent (unknown eligibility)" $?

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

# --- rustfmt-on-write: repo-scoped, quoted, bounded (74cd scoped rustfmt)
if command -v rustfmt >/dev/null 2>&1; then
  WS="$TMPH/rfws"; mkdir -p "$WS/src" "$TMPH/outside"
  BAD='fn main(){println!("hi");}'
  run_rf(){ # payload, [extra PATH prefix] — runs from /tmp on purpose
    OUT=$(cd /tmp && printf '%s' "$1" | PATH="${2:-$PATH}" bash "$RF" 2>/dev/null); EC=$?
  }
  rf_payload(){ python3 -c 'import json,sys; print(json.dumps({"cwd":sys.argv[1],"tool_name":"write_file","tool_input":{"path":sys.argv[2]}}))' "$1" "$2"; }
  # absolute path inside the project => formatted
  printf '%s\n' "$BAD" > "$WS/src/a.rs"
  run_rf "$(rf_payload "$WS" "$WS/src/a.rs")"
  [[ $(cat "$WS/src/a.rs") != "$BAD" ]]; check "rustfmt: in-project absolute path formatted" $?
  # absolute path OUTSIDE the project => untouched
  printf '%s\n' "$BAD" > "$TMPH/outside/b.rs"
  run_rf "$(rf_payload "$WS" "$TMPH/outside/b.rs")"
  [[ $(cat "$TMPH/outside/b.rs") == "$BAD" ]]; check "rustfmt: out-of-project path untouched (scoped)" $?
  # relative path resolves against the PAYLOAD cwd, not the process cwd
  printf '%s\n' "$BAD" > "$WS/src/c.rs"
  run_rf "$(rf_payload "$WS" "src/c.rs")"
  [[ $(cat "$WS/src/c.rs") != "$BAD" ]]; check "rustfmt: relative path resolved against payload cwd (scoped)" $?
  # ../ escape out of the project => untouched
  printf '%s\n' "$BAD" > "$TMPH/outside/d.rs"
  run_rf "$(rf_payload "$WS" "../outside/d.rs")"
  [[ $(cat "$TMPH/outside/d.rs") == "$BAD" ]]; check "rustfmt: ../ escape untouched (scoped)" $?
  # symlink inside the project pointing outside => untouched
  printf '%s\n' "$BAD" > "$TMPH/outside/e.rs"; ln -s "$TMPH/outside/e.rs" "$WS/src/e.rs"
  run_rf "$(rf_payload "$WS" "$WS/src/e.rs")"
  [[ $(cat "$TMPH/outside/e.rs") == "$BAD" ]]; check "rustfmt: symlink escaping project untouched (scoped)" $?
  # path with spaces and $ inside the project => formatted (quoting)
  WEIRDD="$WS/we ird \$dir"; mkdir -p "$WEIRDD"
  printf '%s\n' "$BAD" > "$WEIRDD/f.rs"
  run_rf "$(rf_payload "$WS" "$WEIRDD/f.rs")"
  [[ $(cat "$WEIRDD/f.rs") != "$BAD" ]]; check "rustfmt: space/\$ path formatted (path quoting)" $?
  # non-.rs file => untouched; truncated/garbage payload => exit 0
  printf '%s\n' "$BAD" > "$WS/src/g.txt"
  run_rf "$(rf_payload "$WS" "$WS/src/g.txt")"
  [[ $(cat "$WS/src/g.txt") == "$BAD" && $EC -eq 0 ]]; check "rustfmt: non-.rs untouched" $?
  run_rf 'not json'; check "rustfmt: garbage payload exits 0" $EC
  # stalled rustfmt must not stall the write loop (bounded, exit 0)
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
