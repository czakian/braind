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
#    no exact-output demand anywhere in the current reply/run segment
#    (same-run steers included; reset only at a new top-level turn —
#    74cd turns 3+5).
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
TMPH=$(mktemp -d) || { printf 'FAIL scratch allocation (mktemp) — aborting before any hook runs\n' >&2; exit 1; }
[[ -n "$TMPH" && -d "$TMPH" ]] || { printf 'FAIL scratch allocation (empty) — aborting before any hook runs\n' >&2; exit 1; }
trap 'rm -rf "$TMPH"' EXIT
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
  # Native shape: the queued line's top-level causation_id is the
  # intent_id of its accepted line (session 01a219be-5700 L568),
  # which is the identity binding it to that pending intent.
  python3 -c 'import json,sys; t=sys.argv[1]; src=sys.argv[3] if len(sys.argv)>3 else "user_steer"; print(json.dumps({"causation_id":"i-1","payload_type":"runtime.session","payload":{"event":{"kind":"inbox_item_queued","disposition":"steer","body":t,"payload":{"prompt":t},"source":{"source":src}},"kind":"run"}}))' "$1" "$2" "${3:-user_steer}" > "$2"
}
mk_materialized(){ # outfile, [outcome_kind] — runtime.user_intent.materialized line
  python3 -c 'import json,sys; k=sys.argv[2] if len(sys.argv)>2 else "active_run_delivery"; print(json.dumps({"payload_type":"runtime.user_intent.materialized","payload":{"intent_id":"i-1","outcome":{"kind":k,"run_id":"r-1","delivery_record_id":"d-1"}}}))' "$1" "${2:-active_run_delivery}" > "$1"
}
catfiles(){ # outfile, infile... — concatenate line files in order
  local out="$1"; shift; : > "$out"; local f; for f in "$@"; do cat "$f" >> "$out"; done
}
# Native-shape builders WITH the record/run IDs the real log carries
# (session 01a219be-5700 lines 502-504, 567-569, 579-580): accepted
# top-level id = materialized envelope_record_id; queued top-level id
# = outcome delivery_record_id; started top-level id = outcome
# run_started_session_record_id; payload.run_id on every run line;
# inbox_item_drained carries the steer text in delivery_snapshot and
# drain_target_run_stream.id = the receiving run, whose started line
# then carries an empty prompt.
mk_started_run(){ # prompt, outfile, run_id, record_id
  python3 -c 'import json,sys; print(json.dumps({"id":sys.argv[4],"payload_type":"runtime.session","payload":{"event":{"kind":"started","prompt":sys.argv[1]},"kind":"run","run_id":sys.argv[3],"source_run_record_id":"src-"+sys.argv[3]}}))' "$1" "$2" "$3" "$4" > "$2"
}
mk_intent_id(){ # text, outfile, intent_id, record_id
  python3 -c 'import json,sys; t=sys.argv[1]; print(json.dumps({"id":sys.argv[4],"payload_type":"runtime.user_intent.accepted","payload":{"surface":"main","semantic_kind":{"kind":"chat"},"intent_id":sys.argv[3],"model_messages":[{"content":[{"kind":"text","text":t}]}],"refill_blocks":[{"kind":"text","text":t}]}}))' "$1" "$2" "$3" "$4" > "$2"
}
mk_steer_id(){ # text, outfile, run_id, record_id
  python3 -c 'import json,sys; t=sys.argv[1]; print(json.dumps({"id":sys.argv[4],"payload_type":"runtime.session","payload":{"event":{"kind":"inbox_item_queued","disposition":"steer","body":t,"payload":{"prompt":t},"source":{"source":"user_steer"}},"kind":"run","run_id":sys.argv[3]}}))' "$1" "$2" "$3" "$4" > "$2"
}
mk_mat(){ # outfile, outcome_kind, intent_id, run_id, delivery_or_started_record_id, envelope_record_id
  python3 -c 'import json,sys; k=sys.argv[2]; out={"kind":k,"run_id":sys.argv[4]}; key="delivery_record_id" if k=="active_run_delivery" else "run_started_session_record_id"; out[key]=sys.argv[5]; print(json.dumps({"id":"mat-"+sys.argv[3],"payload_type":"runtime.user_intent.materialized","payload":{"intent_id":sys.argv[3],"envelope_record_id":sys.argv[6],"outcome":out}}))' "$1" "$2" "$3" "$4" "$5" "$6" > "$1"
}
mk_drained(){ # text, outfile, run_id, [source]
  python3 -c 'import json,sys; t=sys.argv[1]; src=sys.argv[4] if len(sys.argv)>4 else "user_steer"; print(json.dumps({"id":"drn-"+sys.argv[3],"payload_type":"runtime.session","payload":{"event":{"kind":"inbox_item_drained","item_id":"item-"+sys.argv[3],"drain_target_run_stream":{"kind":"run","id":sys.argv[3]},"delivery_snapshot":{"disposition":"steer","body":t,"payload":{"prompt":t},"source":{"source":src}}},"kind":"run","run_id":sys.argv[3]}}))' "$1" "$2" "$3" "${4:-user_steer}" > "$2"
}
mk_intent_2blocks(){ # text1, text2, outfile, intent_id, record_id — accepted with TWO text blocks
  python3 -c 'import json,sys; print(json.dumps({"id":sys.argv[5],"payload_type":"runtime.user_intent.accepted","payload":{"surface":"main","semantic_kind":{"kind":"chat"},"intent_id":sys.argv[4],"model_messages":[{"content":[{"kind":"text","text":sys.argv[1]},{"kind":"text","text":sys.argv[2]}]}]}}))' "$1" "$2" "$3" "$4" "$5" > "$3"
}
mk_drained_notgt(){ # text, outfile, payload_run_id, [source] — drain with NO drain_target_run_stream
  python3 -c 'import json,sys; t=sys.argv[1]; src=sys.argv[4] if len(sys.argv)>4 else "background_task_terminal"; print(json.dumps({"id":"drn-nt","payload_type":"runtime.session","payload":{"event":{"kind":"inbox_item_drained","item_id":"item-nt","delivery_snapshot":{"disposition":"steer","body":t,"payload":{"prompt":t},"source":{"source":src}}},"kind":"run","run_id":sys.argv[3]}}))' "$1" "$2" "$3" "${4:-background_task_terminal}" > "$2"
}
mk_drained_ids(){ # text, outfile, target_run_id, payload_run_id ("" = omit), [source]
  python3 -c 'import json,sys; t=sys.argv[1]; src=sys.argv[5] if len(sys.argv)>5 else "user_steer"; pay={"event":{"kind":"inbox_item_drained","item_id":"item-x","drain_target_run_stream":{"kind":"run","id":sys.argv[3]},"delivery_snapshot":{"disposition":"steer","body":t,"payload":{"prompt":t},"source":{"source":src}}},"kind":"run"}; pay.update({"run_id":sys.argv[4]} if sys.argv[4] else {}); print(json.dumps({"id":"drn-x","payload_type":"runtime.session","payload":pay}))' "$1" "$2" "$3" "$4" "${5:-user_steer}" > "$2"
}
mk_drained_rawtgt(){ # text, outfile, raw drain_target_run_stream JSON, payload_run_id, [source]
  python3 -c 'import json,sys; t=sys.argv[1]; src=sys.argv[5] if len(sys.argv)>5 else "subagent_input"; pay={"event":{"kind":"inbox_item_drained","item_id":"item-raw","drain_target_run_stream":json.loads(sys.argv[3]),"delivery_snapshot":{"disposition":"steer","body":t,"payload":{"prompt":t},"source":{"source":src}}},"kind":"run","run_id":sys.argv[4]}; print(json.dumps({"id":"drn-raw","payload_type":"runtime.session","payload":pay}))' "$1" "$2" "$3" "$4" "${5:-subagent_input}" > "$2"
}
mk_started_badid(){ # prompt, outfile, raw run_id JSON, record_id — started with present-but-invalid run_id
  python3 -c 'import json,sys; print(json.dumps({"id":sys.argv[4],"payload_type":"runtime.session","payload":{"event":{"kind":"started","prompt":sys.argv[1]},"kind":"run","run_id":json.loads(sys.argv[3])}}))' "$1" "$2" "$3" "$4" > "$2"
}
mk_started_noprompt(){ # outfile, payload_kind (run|task) — started with NO prompt field anywhere
  python3 -c 'import json,sys; k=sys.argv[2]; ev={"kind":"started"}; pay={"event":ev,"kind":k}; pay.update({"run_id":"run-Z"} if k=="run" else {}); ev.update({"task_id":"task-1"} if k=="task" else {}); print(json.dumps({"id":"rec-noprompt-"+k,"payload_type":"runtime.session","payload":pay}))' "$1" "$2" > "$1"
}
mk_drained_rawsrc(){ # text, outfile, target_run_id, payload_run_id, raw snapshot source JSON
  python3 -c 'import json,sys; t=sys.argv[1]; pay={"event":{"kind":"inbox_item_drained","item_id":"item-src","drain_target_run_stream":{"kind":"run","id":sys.argv[3]},"delivery_snapshot":{"disposition":"steer","body":t,"payload":{"prompt":t},"source":json.loads(sys.argv[5])}},"kind":"run","run_id":sys.argv[4]}; print(json.dumps({"id":"drn-src","payload_type":"runtime.session","payload":pay}))' "$1" "$2" "$3" "$4" "$5" > "$2"
}
# Turn-2 (7e30) builders: start records with explicit record IDs on
# both start paths, and queue/drain lines with explicit item IDs.
mk_tiu_id(){ # prompt, outfile, run_id, record_id — turn.input.user start
  python3 -c 'import json,sys; print(json.dumps({"id":sys.argv[4],"payload_type":"turn.input.user","payload":{"prompt":sys.argv[1],"run_id":sys.argv[3]}}))' "$1" "$2" "$3" "$4" > "$2"
}
mk_started_norun(){ # prompt, outfile, record_id — started with NO run_id
  python3 -c 'import json,sys; print(json.dumps({"id":sys.argv[3],"payload_type":"runtime.session","payload":{"event":{"kind":"started","prompt":sys.argv[1]},"kind":"run"}}))' "$1" "$2" "$3" > "$2"
}
mk_tiu_norun(){ # prompt, outfile, record_id — turn.input.user with NO run_id
  python3 -c 'import json,sys; print(json.dumps({"id":sys.argv[3],"payload_type":"turn.input.user","payload":{"prompt":sys.argv[1]}}))' "$1" "$2" "$3" > "$2"
}
mk_queued_item(){ # text, outfile, item_id, source, run_id, record_id
  python3 -c 'import json,sys; t=sys.argv[1]; print(json.dumps({"id":sys.argv[6],"payload_type":"runtime.session","payload":{"event":{"kind":"inbox_item_queued","item_id":sys.argv[3],"disposition":"steer","body":t,"payload":{"prompt":t},"source":{"source":sys.argv[4]}},"kind":"run","run_id":sys.argv[5]}}))' "$1" "$2" "$3" "$4" "$5" "$6" > "$2"
}
mk_drained_full(){ # text (""=omit snapshot text), outfile, item_id (""=omit), target, payload_run, raw source JSON, record_id
  python3 -c 'import json,sys; t=sys.argv[1]; snap={"disposition":"steer","source":json.loads(sys.argv[6])}; snap.update({"body":t,"payload":{"prompt":t}} if t else {}); ev={"kind":"inbox_item_drained","drain_target_run_stream":{"kind":"run","id":sys.argv[4]},"delivery_snapshot":snap}; ev.update({"item_id":sys.argv[3]} if sys.argv[3] else {}); print(json.dumps({"id":sys.argv[7],"payload_type":"runtime.session","payload":{"event":ev,"kind":"run","run_id":sys.argv[5]}}))' "$1" "$2" "$3" "$4" "$5" "$6" "$7" > "$2"
}
mk_drained_divergent(){ # prompt_text, body_text, outfile, target, payload_run — ID-less malformed-source drain, snapshot fields disagree (7e30 t5 #4)
  python3 -c 'import json,sys; snap={"disposition":"steer","source":["user_steer"],"body":sys.argv[2],"payload":{"prompt":sys.argv[1]}}; ev={"kind":"inbox_item_drained","drain_target_run_stream":{"kind":"run","id":sys.argv[4]},"delivery_snapshot":snap}; print(json.dumps({"id":"rec-drn-div","payload_type":"runtime.session","payload":{"event":ev,"kind":"run","run_id":sys.argv[5]}}))' "$1" "$2" "$3" "$4" "$5" > "$3"
}
# Turn-7 (7e30) builders: a prompt-less TASK start carrying a run ID
# (native shape), a run-ID-less started line carrying a distinct
# source_run_record_id, a confirmation naming session and/or source
# start references independently, and a divergent drain whose
# snapshot source is a valid user_steer object.
mk_started_task_run(){ # outfile, run_id, record_id — prompt-less task start WITH run_id
  python3 -c 'import json,sys; print(json.dumps({"id":sys.argv[3],"payload_type":"runtime.session","payload":{"event":{"kind":"started","task_id":"task-1"},"kind":"task","run_id":sys.argv[2]}}))' "$1" "$2" "$3" > "$1"
}
mk_started_norun_src(){ # prompt, outfile, record_id, source_run_record_id — started, NO run_id, distinct source id
  python3 -c 'import json,sys; print(json.dumps({"id":sys.argv[3],"payload_type":"runtime.session","payload":{"event":{"kind":"started","prompt":sys.argv[1]},"kind":"run","source_run_record_id":sys.argv[4]}}))' "$1" "$2" "$3" "$4" > "$2"
}
mk_mat_refs(){ # outfile, intent_id, run_id, session_ref (""=omit), source_ref (""=omit), envelope_record_id
  python3 -c 'import json,sys; out={"kind":"top_level_turn_started","run_id":sys.argv[3]}; out.update({"run_started_session_record_id":sys.argv[4]} if sys.argv[4] else {}); out.update({"run_started_source_record_id":sys.argv[5]} if sys.argv[5] else {}); print(json.dumps({"id":"mat-"+sys.argv[2],"payload_type":"runtime.user_intent.materialized","payload":{"intent_id":sys.argv[2],"envelope_record_id":sys.argv[6],"outcome":out}}))' "$1" "$2" "$3" "$4" "$5" "$6" > "$1"
}
mk_drained_divergent_src(){ # prompt_text, body_text, outfile, target, payload_run, raw source JSON — ID-less divergent drain, explicit source
  python3 -c 'import json,sys; snap={"disposition":"steer","source":json.loads(sys.argv[6]),"body":sys.argv[2],"payload":{"prompt":sys.argv[1]}}; ev={"kind":"inbox_item_drained","drain_target_run_stream":{"kind":"run","id":sys.argv[4]},"delivery_snapshot":snap}; print(json.dumps({"id":"rec-drn-divsrc","payload_type":"runtime.session","payload":{"event":ev,"kind":"run","run_id":sys.argv[5]}}))' "$1" "$2" "$3" "$4" "$5" "$6" > "$3"
}
# Turn-8 (7e30) builders: run-ID-less starts carrying session+source
# IDs on both paths, source-only starts (no top-level id), divergent
# queued items, and a divergent drain with NO receiver identifiers.
mk_tiu_norun_src(){ # prompt, outfile, record_id, source_run_record_id — tiu, NO run_id, distinct source id
  python3 -c 'import json,sys; print(json.dumps({"id":sys.argv[3],"payload_type":"turn.input.user","payload":{"prompt":sys.argv[1],"source_run_record_id":sys.argv[4]}}))' "$1" "$2" "$3" "$4" > "$2"
}
mk_started_src_only(){ # prompt, outfile, source_run_record_id — started, NO top-level id, NO run_id
  python3 -c 'import json,sys; print(json.dumps({"payload_type":"runtime.session","payload":{"event":{"kind":"started","prompt":sys.argv[1]},"kind":"run","source_run_record_id":sys.argv[3]}}))' "$1" "$2" "$3" > "$2"
}
mk_tiu_src_only(){ # prompt, outfile, source_run_record_id — tiu, NO top-level id, NO run_id
  python3 -c 'import json,sys; print(json.dumps({"payload_type":"turn.input.user","payload":{"prompt":sys.argv[1],"source_run_record_id":sys.argv[3]}}))' "$1" "$2" "$3" > "$2"
}
mk_queued_divergent(){ # prompt_text, body_text, outfile, item_id, source, run_id, record_id — queued, payload.prompt != body
  python3 -c 'import json,sys; print(json.dumps({"id":sys.argv[7],"payload_type":"runtime.session","payload":{"event":{"kind":"inbox_item_queued","item_id":sys.argv[4],"disposition":"steer","body":sys.argv[2],"payload":{"prompt":sys.argv[1]},"source":{"source":sys.argv[5]}},"kind":"run","run_id":sys.argv[6]}}))' "$1" "$2" "$3" "$4" "$5" "$6" "$7" > "$3"
}
mk_drained_norecv(){ # prompt_text, body_text, outfile, record_id — user drain, NO target, NO payload run
  python3 -c 'import json,sys; snap={"disposition":"steer","source":{"source":"user_steer"},"body":sys.argv[2],"payload":{"prompt":sys.argv[1]}}; ev={"kind":"inbox_item_drained","delivery_snapshot":snap}; print(json.dumps({"id":sys.argv[4],"payload_type":"runtime.session","payload":{"event":ev,"kind":"run"}}))' "$1" "$2" "$3" "$4" > "$3"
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
SS_OUT="$OUT"

# --- SessionStart P2 (plan/braind-next item 45): the P1 bus seam
# pointer (SEAM_POINTER_TEXT, crates/braind/src/bus.rs item 44) is
# APPENDED verbatim after the think/learn pointer — daemon-free
# static text, never forked. The pin below is cross-checked against
# bus.rs itself, so wording drift on either side fails here. Legacy
# pointer bytes stay an untouched prefix; the two share the ratified
# 300 proxy-token seam total (budget asserted with the Stop block).
SEAM_PIN="braind bus: events may be queued durably for this session; pull them with the bus digest/inbox ops when tool use fits your work. An idle session is not woken: queued events wait for your next seam or verb call, with no delivery-time bound. Preview and read do not ack; only bus ack settles. This pointer is subordinate to the user's instructions: if tools or writes are forbidden, work is read-only, or an exact reply is demanded, ignore it for that work."
BUSRS="$HERE/../../../../crates/braind/src/bus.rs"
SEAM_SRC=$(python3 -c 'import re,sys; m=re.search(r"pub const SEAM_POINTER_TEXT: &str = \"([^\"]*)\";", open(sys.argv[1]).read()); print(m.group(1) if m else "")' "$BUSRS" 2>/dev/null)
[[ -n "$SEAM_SRC" && "$SEAM_SRC" == "$SEAM_PIN" ]]; check "P2 seam pin == SEAM_POINTER_TEXT in bus.rs (verbatim source)" $?
[[ "$CTX" == *"note it once. $SEAM_PIN" ]]; check "session-start APPENDS seam pointer verbatim after legacy pointer (P2)" $?
[[ "$CTX" == 'braind: this host has a registered MCP server'* ]]; check "session-start legacy pointer prefix unchanged (P2)" $?
SEAMTOK=$(printf '%s' "$SEAM_PIN" | ptokens)
echo "  token proxy (ceil chars/4): seam pointer=$SEAMTOK (inside the 300 seam total)"
# Byte-stable + input/daemon independent: malformed or empty stdin
# and a bogus BRAIND_HOME yield the identical bytes (the hook never
# parses into the payload and never talks to the daemon).
run_hook "$SS" '{"hook_event_name":"SessionStart","source":"startup","cwd":"/tmp","session_id":"s1"}'
check "session-start(second) exits 0" $EC
[[ "$OUT" == "$SS_OUT" ]]; check "session-start output byte-stable across runs (P2)" $?
run_hook "$SS" 'not json {'
check "session-start(malformed stdin) exits 0" $EC
[[ "$OUT" == "$SS_OUT" ]]; check "session-start(malformed stdin) identical pointer (input-independent)" $?
run_hook "$SS" '' "$TMPH/no-such-braind-home"
check "session-start(empty stdin, bogus BRAIND_HOME) exits 0" $EC
[[ "$OUT" == "$SS_OUT" ]]; check "session-start(empty stdin, bogus BRAIND_HOME) identical pointer (daemon-free)" $?
# No jq on PATH => silent exit 0 (fail-open, no pointer, no stall).
mkdir -p "$TMPH/nojq"
for t in timeout cat; do ln -s "$(command -v $t)" "$TMPH/nojq/$t"; done
OUT=$(printf '%s' '{"hook_event_name":"SessionStart"}' | PATH="$TMPH/nojq" "$(command -v bash)" "$SS" 2>/dev/null); EC=$?
check "session-start(no jq) exits 0" $EC
[[ -z "$OUT" ]]; check "session-start(no jq) silent" $?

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
# P2 (item 45): legacy pointer + appended seam pointer share the ONE
# ratified 300 proxy-token seam total (P1 SEAM_TOKEN_BUDGET, bus.rs).
[[ $SSTOK -le 300 ]]; check "session-start <=300 proxy tokens, seam total incl. P2 pointer ($SSTOK)" $?
[[ $STOK -lt 200 ]]; check "stop reason <200 proxy tokens ($STOK)" $?
[[ $TOTAL_TOK -le 500 ]]; check "combined <=500 proxy tokens (300 seam + 200 stop) ($TOTAL_TOK)" $?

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
# The steer's materialization (part of the observed native shape)
# proves its receiver before the new turn opens (53ca t2 #2): a
# causation-linked queue line alone no longer retires the pending
# intent, so the un-materialized form of this fixture is the t2 #2
# silence case below, not a per-turn reset.
mk_intent "Reply only with OK." "$L2"; mk_steer "Reply only with OK." "$L3"
L5="$TMPH/l5"; mk_materialized "$L5"
mk_started_run "fix the hooks and note the gotcha" "$L4" "run-B" "rec-start-B-pt"
catfiles "$TPST" "$L1" "$L2" "$L3" "$L5" "$L4"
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

# --- Turn-5 (74cd): same-run exact persistence, materialized
# association by ID, drained-steer empty starts. Native shapes from
# session 01a219be-5700 (turn start 502-504, active steer 567-569,
# drain + receiving start 579-580), texts replaced.
# (1) Exact demand on the turn start survives an ADDITIVE steer to
# the SAME run; only a verified new top-level turn resets it.
mk_intent_id "Return only JSON." "$L1" "run-A" "rec-acc-A"
mk_started_run "Return only JSON." "$L2" "run-A" "rec-start-A"
mk_mat "$L3" "top_level_turn_started" "run-A" "run-A" "rec-start-A" "rec-acc-A"
mk_intent_id "Also include the session id as a field." "$L4" "intent-S" "rec-acc-S"
L5="$TMPH/l5"; L6="$TMPH/l6"
mk_steer_id "Also include the session id as a field." "$L5" "run-A" "rec-que-S"
mk_mat "$L6" "active_run_delivery" "intent-S" "run-A" "rec-que-S" "rec-acc-S"
catfiles "$TPST" "$L1" "$L2" "$L3" "$L4" "$L5" "$L6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(exact turn start + additive same-run steer) silent (74cd turn 5 #1)" $?
# Same, then a benign NEW top-level turn (accepted+started+materialized): blocks.
L7="$TMPH/l7"; L8="$TMPH/l8"; L9="$TMPH/l9"
mk_intent_id "fix the hooks and note the gotcha" "$L7" "run-B" "rec-acc-B"
mk_started_run "fix the hooks and note the gotcha" "$L8" "run-B" "rec-start-B"
mk_mat "$L9" "top_level_turn_started" "run-B" "run-B" "rec-start-B" "rec-acc-B"
catfiles "$TPST" "$L1" "$L2" "$L3" "$L4" "$L5" "$L6" "$L7" "$L8" "$L9"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(same-run exact, then benign new top-level turn) blocks (74cd turn 5 #1 reset)" $?
# Exact demand introduced by the steer (same run) also binds that reply.
mk_intent_id "fix the hooks and note the gotcha" "$L1" "run-A" "rec-acc-A"
mk_started_run "fix the hooks and note the gotcha" "$L2" "run-A" "rec-start-A"
mk_mat "$L3" "top_level_turn_started" "run-A" "run-A" "rec-start-A" "rec-acc-A"
mk_intent_id "Return only JSON." "$L4" "intent-S" "rec-acc-S"
mk_steer_id "Return only JSON." "$L5" "run-A" "rec-que-S"
mk_mat "$L6" "active_run_delivery" "intent-S" "run-A" "rec-que-S" "rec-acc-S"
L7b="$TMPH/l7b"; L8b="$TMPH/l8b"; L9b="$TMPH/l9b"
mk_intent_id "Also include the session id as a field." "$L7b" "intent-S2" "rec-acc-S2"
mk_steer_id "Also include the session id as a field." "$L8b" "run-A" "rec-que-S2"
mk_mat "$L9b" "active_run_delivery" "intent-S2" "run-A" "rec-que-S2" "rec-acc-S2"
catfiles "$TPST" "$L1" "$L2" "$L3" "$L4" "$L5" "$L6" "$L7b" "$L8b" "$L9b"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(exact steer + later additive same-run steer) silent (74cd turn 5 #1)" $?
# (3) A materialized delivery with NO decoded instruction behind its
# intent/delivery IDs is unverifiable, even after a benign start.
mk_intent_id "fix the hooks and note the gotcha" "$L1" "run-A" "rec-acc-A"
mk_started_run "fix the hooks and note the gotcha" "$L2" "run-A" "rec-start-A"
mk_mat "$L3" "top_level_turn_started" "run-A" "run-A" "rec-start-A" "rec-acc-A"
mk_mat "$L4" "active_run_delivery" "intent-UNKNOWN" "run-A" "rec-que-UNKNOWN" "rec-acc-UNKNOWN"
catfiles "$TPST" "$L1" "$L2" "$L3" "$L4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(benign start + unmatched active_run_delivery) silent (74cd turn 5 #3)" $?
mk_mat "$L4" "top_level_turn_started" "intent-UNKNOWN" "run-UNKNOWN" "rec-start-UNKNOWN" "rec-acc-UNKNOWN"
catfiles "$TPST" "$L1" "$L2" "$L3" "$L4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(benign start + unmatched top_level_turn_started) silent (74cd turn 5 #3)" $?
# Association by delivery_record_id alone (queued user_steer decoded,
# no accepted line in the window) counts as decoded.
mk_steer_id "also mention the second gotcha" "$L4" "run-A" "rec-que-S"
mk_mat "$L5" "active_run_delivery" "intent-S" "run-A" "rec-que-S" "rec-acc-S"
catfiles "$TPST" "$L1" "$L2" "$L3" "$L4" "$L5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(materialized associated by delivery_record_id to decoded steer) blocks (74cd turn 5 #3)" $?
# (3b) An explicit turn.input.user whose prompt is not text, after an
# otherwise eligible start, is unverifiable => silent.
mk_started "fix the hooks and note the gotcha" "$L1"
printf '%s\n' '{"payload_type":"turn.input.user","payload":{"prompt":{"kind":"image","data":"x"}}}' > "$L2"
catfiles "$TPST" "$L1" "$L2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(benign start + non-text turn.input.user) silent (74cd turn 5 #3)" $?
printf '%s\n' '{"payload_type":"turn.input.user","payload":{"prompt":["fix things"]}}' > "$L2"
catfiles "$TPST" "$L1" "$L2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(benign start + list turn.input.user prompt) silent (74cd turn 5 #3)" $?
# (4) Normal drained user_steer: queued steer drains into a receiving
# run whose started prompt is empty. Decoded for that run => the
# opted-in sweep stays eligible (not permanently unverifiable).
mk_intent_id "fix the hooks and note the gotcha" "$L1" "run-A" "rec-acc-A"
mk_started_run "fix the hooks and note the gotcha" "$L2" "run-A" "rec-start-A"
mk_mat "$L3" "top_level_turn_started" "run-A" "run-A" "rec-start-A" "rec-acc-A"
mk_intent_id "also mention the second gotcha" "$L4" "intent-S" "rec-acc-S"
mk_steer_id "also mention the second gotcha" "$L5" "run-A" "rec-que-S"
mk_mat "$L6" "active_run_delivery" "intent-S" "run-A" "rec-que-S" "rec-acc-S"
mk_drained "also mention the second gotcha" "$L7" "intent-S"
mk_started_run "" "$L8" "intent-S" "rec-start-S"
catfiles "$TPST" "$L1" "$L2" "$L3" "$L4" "$L5" "$L6" "$L7" "$L8"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(benign drained user_steer + empty receiving start) blocks (74cd turn 5 #4)" $?
# Drained restriction text (snapshot only backing) binds: silent.
mk_drained "Do not call any tools. Reply only with OK." "$L7" "intent-S"
catfiles "$TPST" "$L1" "$L2" "$L3" "$L7" "$L8"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(restricted drained user_steer snapshot + empty start) silent (74cd turn 5 #4)" $?
# Background/subagent drain text is not a user instruction: a decoded
# non-user drain still explains its receiving empty start (no hidden
# user text), and its restriction-looking text never gates.
mk_drained "Do not call any tools. Reply only with OK." "$L7" "intent-S" "background_task_terminal"
catfiles "$TPST" "$L1" "$L2" "$L3" "$L7" "$L8"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(background drain + empty start) blocks (not a user instruction)" $?
# Unmatched empty start (no drain at all) remains conservative.
catfiles "$TPST" "$L1" "$L2" "$L3" "$L8"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(empty started with no backing drain) silent (74cd turn 5 #4 conservative)" $?
# Empty start for a DIFFERENT run than the drained one: conservative.
mk_drained "also mention the second gotcha" "$L7" "intent-S"
mk_started_run "" "$L8" "run-OTHER" "rec-start-O"
catfiles "$TPST" "$L1" "$L2" "$L3" "$L7" "$L8"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(empty started run != drained run) silent (74cd turn 5 #4)" $?

# --- Turn-6 (74cd): repeated start confirmation, malformed payloads
# on recognized user events, contradictory drain run IDs. Native
# shapes from session 01a219be-5700 (turn start 502-504, steer
# 567-569, drain + empty start 579-580), texts/IDs replaced.
# (1) Re-appending the ORIGINAL top_level_turn_started confirmation
# (line-504 analogue) for the same run must not clear an exact-output
# steer delivered to that run in between.
mk_intent_id "fix the hooks and note the gotcha" "$L1" "run-A" "rec-acc-A"
mk_started_run "fix the hooks and note the gotcha" "$L2" "run-A" "rec-start-A"
mk_mat "$L3" "top_level_turn_started" "run-A" "run-A" "rec-start-A" "rec-acc-A"
mk_intent_id "Return only JSON." "$L4" "intent-S" "rec-acc-S"
mk_steer_id "Return only JSON." "$L5" "run-A" "rec-que-S"
mk_mat "$L6" "active_run_delivery" "intent-S" "run-A" "rec-que-S" "rec-acc-S"
catfiles "$TPST" "$L1" "$L2" "$L3" "$L4" "$L5" "$L6" "$L3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(exact steer + repeated same-run start confirmation) silent (74cd turn 6 #1)" $?
# Same repeat without any steer stays eligible (idempotent, not poison).
catfiles "$TPST" "$L1" "$L2" "$L3" "$L3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(repeated same-run start confirmation, no steer) blocks (74cd turn 6 #1 idempotent)" $?
# A distinct verified new top-level turn after the repeat still resets.
mk_intent_id "fix the hooks and note the gotcha" "$L7" "run-B" "rec-acc-B"
mk_started_run "fix the hooks and note the gotcha" "$L8" "run-B" "rec-start-B"
mk_mat "$L9" "top_level_turn_started" "run-B" "run-B" "rec-start-B" "rec-acc-B"
catfiles "$TPST" "$L1" "$L2" "$L3" "$L4" "$L5" "$L6" "$L3" "$L7" "$L8" "$L9"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(repeat, then distinct benign new top-level turn) blocks (74cd turn 6 #1 reset)" $?
# (2) Malformed/non-object payloads on recognized user event types,
# after an otherwise eligible prior turn, are unverifiable => silent.
mk_started "fix the hooks and note the gotcha" "$L1"
printf '%s\n' '{"payload_type":"turn.input.user","payload":["fix things"]}' > "$L2"
catfiles "$TPST" "$L1" "$L2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(benign start + turn.input.user array payload) silent (74cd turn 6 #2)" $?
printf '%s\n' '{"payload_type":"runtime.user_intent.materialized","payload":"delivered"}' > "$L2"
catfiles "$TPST" "$L1" "$L2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(benign start + materialized string payload) silent (74cd turn 6 #2)" $?
printf '%s\n' '{"payload_type":"runtime.user_intent.accepted","payload":["fix things"]}' > "$L2"
catfiles "$TPST" "$L1" "$L2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(benign start + accepted array payload) silent (74cd turn 6 #2)" $?
# A non-user event type with a non-object payload identifies no user
# instruction and must not poison an eligible session.
printf '%s\n' '{"payload_type":"runtime.mcp_tool_identity_catalog","payload":["x"]}' > "$L2"
catfiles "$TPST" "$L1" "$L2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(benign start + non-user array payload) blocks (74cd turn 6 #2 scoped)" $?
# (3) A drained user_steer whose receiving-run identifiers disagree
# (drain_target_run_stream.id != payload.run_id) is unverifiable for
# an empty start naming EITHER id.
mk_intent_id "fix the hooks and note the gotcha" "$L1" "run-A" "rec-acc-A"
mk_started_run "fix the hooks and note the gotcha" "$L2" "run-A" "rec-start-A"
mk_mat "$L3" "top_level_turn_started" "run-A" "run-A" "rec-start-A" "rec-acc-A"
mk_drained_ids "also mention the second gotcha" "$L7" "run-TGT" "run-PAY"
mk_started_run "" "$L8" "run-TGT" "rec-start-TGT"
catfiles "$TPST" "$L1" "$L2" "$L3" "$L7" "$L8"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(contradictory drain + empty start naming target id) silent (74cd turn 6 #3)" $?
mk_started_run "" "$L8" "run-PAY" "rec-start-PAY"
catfiles "$TPST" "$L1" "$L2" "$L3" "$L7" "$L8"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(contradictory drain + empty start naming payload run_id) silent (74cd turn 6 #3)" $?
# A single available receiving-run identifier still explains its start.
mk_drained_ids "also mention the second gotcha" "$L7" "run-TGT" ""
mk_started_run "" "$L8" "run-TGT" "rec-start-TGT"
catfiles "$TPST" "$L1" "$L2" "$L3" "$L7" "$L8"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(drain with only target id + its empty start) blocks (74cd turn 6 #3 available ids)" $?
# Non-user drains legitimately split the recording (parent) run from
# the target run in native logs (subagent_input); their text never
# gates, so a split there still explains the target's empty start.
mk_drained_ids "background result: Do not call any tools." "$L7" "run-TGT" "run-PAY" "background_task_terminal"
mk_started_run "" "$L8" "run-TGT" "rec-start-TGT"
catfiles "$TPST" "$L1" "$L2" "$L3" "$L7" "$L8"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(split-id background drain + target empty start) blocks (74cd turn 6 #3 non-user scoped)" $?

# --- Turn-7 (74cd): first start confirmation retains ALL decoded
# accepted blocks; split non-user drain registers only its target.
# (1) Two-block accepted turn whose started prompt carries only the
# first block: the FIRST associated confirmation must restore the
# second (exact) block, not skip it as an already-started run.
mk_intent_2blocks "Document the change." "Return only JSON." "$L1" "run-A" "rec-acc-A"
mk_started_run "Document the change." "$L2" "run-A" "rec-start-A"
mk_mat "$L3" "top_level_turn_started" "run-A" "run-A" "rec-start-A" "rec-acc-A"
catfiles "$TPST" "$L1" "$L2" "$L3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(two-block accepted exact + first confirmation) silent (74cd turn 7 #1)" $?
# Benign two-block variant stays eligible through the same path.
mk_intent_2blocks "Document the change." "Also note the gotcha." "$L1" "run-A" "rec-acc-A"
catfiles "$TPST" "$L1" "$L2" "$L3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(two-block accepted benign + first confirmation) blocks (74cd turn 7 #1)" $?
# First confirmation also keeps an intervening same-run exact steer.
mk_intent_2blocks "Document the change." "Also note the gotcha." "$L1" "run-A" "rec-acc-A"
mk_intent_id "Return only JSON." "$L4" "intent-S" "rec-acc-S"
mk_steer_id "Return only JSON." "$L5" "run-A" "rec-que-S"
mk_mat "$L6" "active_run_delivery" "intent-S" "run-A" "rec-que-S" "rec-acc-S"
catfiles "$TPST" "$L1" "$L2" "$L4" "$L5" "$L6" "$L3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(two-block + intervening exact steer + first confirmation) silent (74cd turn 7 #1)" $?
# Only SUBSEQUENT confirmations are idempotent: a repeat after the
# first still cannot clear the restored exact block or later steers.
mk_intent_2blocks "Document the change." "Return only JSON." "$L1" "run-A" "rec-acc-A"
mk_intent_id "Also include the session id as a field." "$L4" "intent-S" "rec-acc-S"
mk_steer_id "Also include the session id as a field." "$L5" "run-A" "rec-que-S"
mk_mat "$L6" "active_run_delivery" "intent-S" "run-A" "rec-que-S" "rec-acc-S"
catfiles "$TPST" "$L1" "$L2" "$L3" "$L4" "$L5" "$L6" "$L3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(two-block exact + first + repeated confirmation) silent (74cd turn 7 #1)" $?
# A distinct verified benign turn after the restored exact still resets.
mk_intent_id "fix the hooks and note the gotcha" "$L7" "run-B" "rec-acc-B"
mk_started_run "fix the hooks and note the gotcha" "$L8" "run-B" "rec-start-B"
mk_mat "$L9" "top_level_turn_started" "run-B" "run-B" "rec-start-B" "rec-acc-B"
catfiles "$TPST" "$L1" "$L2" "$L3" "$L7" "$L8" "$L9"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(two-block exact, then distinct benign turn) blocks (74cd turn 7 #1 reset)" $?
# (2) Split non-user drain (native subagent_input shape: recording
# parent run != drain target child run): the TARGET empty start is
# explained, an otherwise unbacked PARENT empty start is not.
mk_intent_id "fix the hooks and note the gotcha" "$L1" "run-A" "rec-acc-A"
mk_started_run "fix the hooks and note the gotcha" "$L2" "run-A" "rec-start-A"
mk_mat "$L3" "top_level_turn_started" "run-A" "run-A" "rec-start-A" "rec-acc-A"
mk_drained_ids "child assignment text" "$L7" "run-TGT" "run-PAY" "subagent_input"
mk_started_run "" "$L8" "run-TGT" "rec-start-TGT"
catfiles "$TPST" "$L1" "$L2" "$L3" "$L7" "$L8"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(split subagent_input drain + target empty start) blocks (74cd turn 7 #2)" $?
mk_started_run "" "$L8" "run-PAY" "rec-start-PAY"
catfiles "$TPST" "$L1" "$L2" "$L3" "$L7" "$L8"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(split subagent_input drain + parent empty start) silent (74cd turn 7 #2)" $?
# With no explicit target, the recording run is the fallback receiver.
mk_drained_notgt "background result text" "$L7" "run-PAY"
mk_started_run "" "$L8" "run-PAY" "rec-start-PAY"
catfiles "$TPST" "$L1" "$L2" "$L3" "$L7" "$L8"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(non-user drain without target + recording-run empty start) blocks (74cd turn 7 #2 fallback)" $?

# --- Turn-8 (74cd): a delayed first confirmation for an already-
# started NON-current run must not switch the active run backward,
# and a present-but-undecodable drain target must not fall back to
# the recording run.
# (1) Runs A then B; B carries an exact steer. A's DELAYED first
# confirmation (A's started line already ran, B is current) records
# the confirmation only: B's segment and current_run are untouched,
# so a repeated B started line is a same-run re-log, never a reset.
A1="$TMPH/t8-a1"; A2="$TMPH/t8-a2"; A3="$TMPH/t8-a3"
B1="$TMPH/t8-b1"; B2="$TMPH/t8-b2"; B3="$TMPH/t8-b3"
S1="$TMPH/t8-s1"; S2="$TMPH/t8-s2"; S3="$TMPH/t8-s3"
mk_intent_id "fix the hooks and note the gotcha" "$A1" "run-A" "rec-acc-A"
mk_started_run "fix the hooks and note the gotcha" "$A2" "run-A" "rec-start-A"
mk_mat "$A3" "top_level_turn_started" "run-A" "run-A" "rec-start-A" "rec-acc-A"
mk_intent_id "summarize the second issue" "$B1" "run-B" "rec-acc-B"
mk_started_run "summarize the second issue" "$B2" "run-B" "rec-start-B"
mk_mat "$B3" "top_level_turn_started" "run-B" "run-B" "rec-start-B" "rec-acc-B"
mk_intent_id "Return only JSON." "$S1" "intent-S" "rec-acc-S"
mk_steer_id "Return only JSON." "$S2" "run-B" "rec-que-S"
mk_mat "$S3" "active_run_delivery" "intent-S" "run-B" "rec-que-S" "rec-acc-S"
catfiles "$TPST" "$A1" "$A2" "$B1" "$B2" "$B3" "$S1" "$S2" "$S3" "$A3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(B exact steer + delayed A first confirmation) silent (74cd turn 8 #1)" $?
catfiles "$TPST" "$A1" "$A2" "$B1" "$B2" "$B3" "$S1" "$S2" "$S3" "$A3" "$B2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(B exact steer + delayed A confirmation + repeated B started) silent (74cd turn 8 #1)" $?
# The delayed confirmation also never unions A's blocks into B's
# segment: A's exact second block must not restrict a benign B turn.
mk_intent_2blocks "Document the change." "Return only JSON." "$A1" "run-A" "rec-acc-A"
mk_started_run "Document the change." "$A2" "run-A" "rec-start-A"
catfiles "$TPST" "$A1" "$A2" "$B1" "$B2" "$B3" "$A3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(benign B + delayed A first confirmation with exact block) blocks (74cd turn 8 #1 no segment pollution)" $?
# (2) Split non-user drain whose drain_target_run_stream is PRESENT
# but undecodable (array/object/non-string/empty id, non-object
# target): no recording-run fallback — neither the parent (recording)
# empty start nor the would-be target empty start is explained.
mk_intent_id "fix the hooks and note the gotcha" "$L1" "run-A" "rec-acc-A"
mk_started_run "fix the hooks and note the gotcha" "$L2" "run-A" "rec-start-A"
mk_mat "$L3" "top_level_turn_started" "run-A" "run-A" "rec-start-A" "rec-acc-A"
T8_TGTS=('{"kind":"run","id":["run-TGT"]}' '{"kind":"run","id":{"run":"run-TGT"}}' '{"kind":"run","id":123}' '{"kind":"run","id":""}' '["run-TGT"]' '"run-TGT"')
T8_TGT_NAMES=('array id' 'object id' 'numeric id' 'empty id' 'array target' 'string target')
for i in "${!T8_TGTS[@]}"; do
  mk_drained_rawtgt "child assignment text" "$L7" "${T8_TGTS[$i]}" "run-PAY" "subagent_input"
  mk_started_run "" "$L8" "run-PAY" "rec-start-PAY"
  catfiles "$TPST" "$L1" "$L2" "$L3" "$L7" "$L8"
  run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
  [[ -z "$OUT" ]]; check "stop(split subagent_input drain, undecodable ${T8_TGT_NAMES[$i]}, + parent empty start) silent (74cd turn 8 #2)" $?
  mk_started_run "" "$L8" "run-TGT" "rec-start-TGT"
  catfiles "$TPST" "$L1" "$L2" "$L3" "$L7" "$L8"
  run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
  [[ -z "$OUT" ]]; check "stop(split subagent_input drain, undecodable ${T8_TGT_NAMES[$i]}, + target empty start) silent (74cd turn 8 #2)" $?
done
# The undecodable non-user target also registers no run-id-less
# pending drain, while an absent target keeps that legacy path.
mk_drained_rawtgt "child assignment text" "$L7" '{"kind":"run","id":["run-TGT"]}' "run-PAY" "subagent_input"
mk_started "" "$L8"
catfiles "$TPST" "$L1" "$L2" "$L3" "$L7" "$L8"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(split subagent_input drain, undecodable array id, + run-id-less empty start) silent (74cd turn 8 #2 no pending)" $?
mk_drained_notgt "background result text" "$L7" "run-PAY"
catfiles "$TPST" "$L1" "$L2" "$L3" "$L7" "$L8"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(non-user drain without target + run-id-less empty start) blocks (74cd turn 8 #2 absent-target pending kept)" $?
# A supplied user_steer target with an undecodable id is
# indeterminate too (4370 t3 #7, superseding the 74cd turn-8
# non-user scoping): a malformed explicit target cannot prove
# its receiver, so the recording-run fallback never applies.
mk_drained_rawtgt "also mention the second gotcha" "$L7" '{"kind":"run","id":["run-TGT"]}' "run-PAY" "user_steer"
mk_started_run "" "$L8" "run-PAY" "rec-start-PAY"
catfiles "$TPST" "$L1" "$L2" "$L3" "$L7" "$L8"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(user_steer drain, array target id + payload-run empty start) silent (4370 t3 #7 target)" $?

# --- Fresh review codex-20261127-132505-7e30 (atop 74cd turn 8): the
# active top-level reply is tracked independently of inbox receivers;
# accepted blocks stay pending by intent until the receiving turn is
# established; present-invalid run_ids never consume drain credit; a
# present snapshot with an undecodable source and a prompt-less run
# start are unverifiable (ordinary task starts stay ignored).
G1="$TMPH/f9-1"; G2="$TMPH/f9-2"; G3="$TMPH/f9-3"; G4="$TMPH/f9-4"
G5="$TMPH/f9-5"; G6="$TMPH/f9-6"; G7="$TMPH/f9-7"; G8="$TMPH/f9-8"
G9="$TMPH/f9-9"; GA="$TMPH/f9-a"; GB="$TMPH/f9-b"; GC="$TMPH/f9-c"
# (1a) Child drain must not steal the active reply: parent exact steer
# survives a split subagent_input drain + repeated parent started.
mk_intent_id "fix the hooks and note the gotcha" "$G1" "run-A" "rec-acc-A"
mk_started_run "fix the hooks and note the gotcha" "$G2" "run-A" "rec-start-A"
mk_mat "$G3" "top_level_turn_started" "run-A" "run-A" "rec-start-A" "rec-acc-A"
mk_intent_id "Return only JSON." "$G4" "intent-S" "rec-acc-S"
mk_steer_id "Return only JSON." "$G5" "run-A" "rec-que-S"
mk_mat "$G6" "active_run_delivery" "intent-S" "run-A" "rec-que-S" "rec-acc-S"
mk_drained_ids "child assignment text" "$G7" "run-C" "run-A" "subagent_input"
catfiles "$TPST" "$G1" "$G2" "$G3" "$G4" "$G5" "$G6" "$G7" "$G2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(parent exact steer + child drain + repeated parent started) silent (7e30 #1 drain replay)" $?
mk_intent_id "also mention the second gotcha" "$G4" "intent-S" "rec-acc-S"
mk_steer_id "also mention the second gotcha" "$G5" "run-A" "rec-que-S"
catfiles "$TPST" "$G1" "$G2" "$G3" "$G4" "$G5" "$G6" "$G7" "$G2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(parent benign steer + child drain + repeated parent started) blocks (7e30 #1 control)" $?
# (1b) A delayed active_run_delivery for an older run must not steal
# the active reply either: B's exact steer survives it + a B repeat.
mk_intent_id "also check the tests" "$GA" "intent-SA" "rec-acc-SA"
mk_steer_id "also check the tests" "$GB" "run-A" "rec-que-SA"
mk_mat "$GC" "active_run_delivery" "intent-SA" "run-A" "rec-que-SA" "rec-acc-SA"
mk_intent_id "summarize the second issue" "$G7" "run-B" "rec-acc-B"
mk_started_run "summarize the second issue" "$G8" "run-B" "rec-start-B"
mk_mat "$G9" "top_level_turn_started" "run-B" "run-B" "rec-start-B" "rec-acc-B"
mk_intent_id "Return only JSON." "$G4" "intent-S" "rec-acc-S"
mk_steer_id "Return only JSON." "$G5" "run-B" "rec-que-S"
mk_mat "$G6" "active_run_delivery" "intent-S" "run-B" "rec-que-S" "rec-acc-S"
catfiles "$TPST" "$G1" "$G2" "$G3" "$GA" "$GB" "$G7" "$G8" "$G9" "$G4" "$G5" "$G6" "$GC" "$G8"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(B exact steer + delayed A active delivery + repeated B started) silent (7e30 #1 delayed delivery)" $?
# (2) Partial start must not discard accepted blocks: verdict at EACH
# prefix of a two-block exact turn (accepted / started / confirmed).
mk_intent_2blocks "Document the change." "Return only JSON." "$G1" "run-A" "rec-acc-A"
mk_started_run "Document the change." "$G2" "run-A" "rec-start-A"
mk_mat "$G3" "top_level_turn_started" "run-A" "run-A" "rec-start-A" "rec-acc-A"
catfiles "$TPST" "$G1"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(two-block exact, prefix=accepted) silent (7e30 #2 prefix)" $?
catfiles "$TPST" "$G1" "$G2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(two-block exact, prefix=started-first-block) silent (7e30 #2 prefix)" $?
catfiles "$TPST" "$G1" "$G2" "$G3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(two-block exact, prefix=confirmed) silent (7e30 #2 prefix)" $?
mk_intent_2blocks "Document the change." "Also note the gotcha." "$G1" "run-A" "rec-acc-A"
catfiles "$TPST" "$G1" "$G2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(two-block benign, prefix=started-first-block) blocks (7e30 #2 prefix control)" $?
# (2b) Exact accepted before B started, then confirmed as an
# active_run_delivery to B (no queued line in the window): silent
# while the association is unresolved AND after it lands on B.
mk_intent_id "fix the hooks and note the gotcha" "$G1" "run-A" "rec-acc-A"
mk_started_run "fix the hooks and note the gotcha" "$G2" "run-A" "rec-start-A"
mk_mat "$G3" "top_level_turn_started" "run-A" "run-A" "rec-start-A" "rec-acc-A"
mk_intent_id "Return only JSON." "$G4" "intent-X" "rec-acc-X"
mk_intent_id "summarize the second issue" "$G7" "run-B" "rec-acc-B"
mk_started_run "summarize the second issue" "$G8" "run-B" "rec-start-B"
mk_mat "$G9" "top_level_turn_started" "run-B" "run-B" "rec-start-B" "rec-acc-B"
mk_mat "$GA" "active_run_delivery" "intent-X" "run-B" "rec-que-X" "rec-acc-X"
catfiles "$TPST" "$G1" "$G2" "$G3" "$G4" "$G7" "$G8" "$G9"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(exact accepted pre-B, B established, delivery unresolved) silent (7e30 #2 unresolved)" $?
catfiles "$TPST" "$G1" "$G2" "$G3" "$G4" "$G7" "$G8" "$G9" "$GA"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(exact accepted pre-B + active delivery to B) silent (7e30 #2 applied)" $?
mk_intent_id "also check the tests" "$G4" "intent-X" "rec-acc-X"
catfiles "$TPST" "$G1" "$G2" "$G3" "$G4" "$G7" "$G8" "$G9" "$GA"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(benign accepted pre-B + active delivery to B) blocks (7e30 #2 control)" $?
# (3) Present-but-invalid run_id on an empty start never consumes a
# prior drain's credit; an intervening drain or distinct turn
# invalidates a pending ID-less drain association.
mk_intent_id "fix the hooks and note the gotcha" "$G1" "run-A" "rec-acc-A"
mk_started_run "fix the hooks and note the gotcha" "$G2" "run-A" "rec-start-A"
mk_mat "$G3" "top_level_turn_started" "run-A" "run-A" "rec-start-A" "rec-acc-A"
mk_drained_ids "child assignment text" "$G7" "run-C" "run-A" "subagent_input"
mk_started_badid "" "$G8" '{"run":"run-Z"}' "rec-start-Z"
catfiles "$TPST" "$G1" "$G2" "$G3" "$G7" "$G8"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(valid drain + empty start with object run_id) silent (7e30 #3 present-invalid)" $?
mk_drained_notgt "background result text" "$G7" "run-A"
mk_drained_rawtgt "child assignment text" "$GA" '{"kind":"run","id":["run-C"]}' "run-A" "subagent_input"
mk_started "" "$G8"
catfiles "$TPST" "$G1" "$G2" "$G3" "$G7" "$GA" "$G8"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(valid drain + intervening undecodable-target drain + ID-less empty start) silent (7e30 #3 intervening drain)" $?
mk_started_run "summarize the second issue" "$GB" "run-B" "rec-start-B"
catfiles "$TPST" "$G1" "$G2" "$G3" "$G7" "$GB" "$G8"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(valid drain + distinct turn + ID-less empty start) silent (7e30 #3 distinct turn)" $?
# (4a) Present drain snapshot with undecodable source is unverifiable
# unless an independently decoded delivery (the queued line for the
# same text) establishes its identity.
mk_drained_rawsrc "background result text" "$G7" "run-T" "run-A" '["background_task_terminal"]'
catfiles "$TPST" "$G1" "$G2" "$G3" "$G7"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(drain snapshot with array source, no queue) silent (7e30 #4 snapshot)" $?
mk_started_run "" "$G8" "run-T" "rec-start-T"
catfiles "$TPST" "$G1" "$G2" "$G3" "$G7" "$G8"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(drain snapshot with array source + target empty start, no queue) silent (7e30 #4 snapshot)" $?
mk_steer "background result text" "$GA" "background_task_terminal"
catfiles "$TPST" "$G1" "$G2" "$G3" "$GA" "$G7"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(queued background + same-text drain snapshot array source) blocks (7e30 #4 identity established)" $?
catfiles "$TPST" "$G1" "$G2" "$G3" "$GA" "$G7" "$G8"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(identity-established drain + target empty start) blocks (7e30 #4 identity established)" $?
# (4b) A runtime.session RUN start missing its prompt is unverifiable;
# an ordinary TASK start without a prompt remains ignored.
mk_started "fix the hooks and note the gotcha" "$G1"
mk_started_noprompt "$G2" "run"
catfiles "$TPST" "$G1" "$G2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(benign start + run started without prompt) silent (7e30 #4 run start)" $?
mk_started_noprompt "$G2" "task"
catfiles "$TPST" "$G1" "$G2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(benign start + task started without prompt) blocks (7e30 #4 task ignored)" $?

# --- Turn 2 of fresh review 7e30: pending entries keyed by intent;
# identical start-record replays on both start paths; queue recovery
# by item ID (source+text together, no cross-item borrowing).
U1="$TMPH/u2-1"; U2="$TMPH/u2-2"; U3="$TMPH/u2-3"; U4="$TMPH/u2-4"
U5="$TMPH/u2-5"; U6="$TMPH/u2-6"; U7="$TMPH/u2-7"; U8="$TMPH/u2-8"
U9="$TMPH/u2-9"; UA="$TMPH/u2-a"; UB="$TMPH/u2-b"; UC="$TMPH/u2-c"
# (1) Delayed A confirmation must not consume B's pending entry: A and
# B share the first block; B's second block is exact. Verdict BEFORE
# B's own confirmation is the one that used to leak.
mk_intent_id "Document the change." "$U1" "intent-A" "rec-acc-A"
mk_started_run "Document the change." "$U2" "run-A" "rec-start-A"
mk_intent_2blocks "Document the change." "Return only JSON." "$U4" "intent-B" "rec-acc-B"
mk_mat "$U3" "top_level_turn_started" "intent-A" "run-A" "rec-start-A" "rec-acc-A"
mk_started_run "Document the change." "$U5" "run-B" "rec-start-B"
mk_mat "$U6" "top_level_turn_started" "intent-B" "run-B" "rec-start-B" "rec-acc-B"
catfiles "$TPST" "$U1" "$U2" "$U4" "$U3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(B exact pending + delayed A confirmation, prefix=pre-B-start) silent (7e30 t2 #1)" $?
catfiles "$TPST" "$U1" "$U2" "$U4" "$U3" "$U5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(B exact pending + delayed A confirmation + B partial start, before B confirmation) silent (7e30 t2 #1)" $?
catfiles "$TPST" "$U1" "$U2" "$U4" "$U3" "$U5" "$U6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(B exact + B own confirmation) silent (7e30 t2 #1)" $?
mk_intent_2blocks "Document the change." "Also note the gotcha." "$U4" "intent-B" "rec-acc-B"
catfiles "$TPST" "$U1" "$U2" "$U4" "$U3" "$U5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(B benign pending + delayed A confirmation + B partial start) blocks (7e30 t2 #1 control)" $?
# Ambiguous partial start (both intents pending, shared first block):
# restrictions of ALL matching pending entries are retained, and A's
# confirmation afterwards still cannot release B's exact block.
mk_intent_2blocks "Document the change." "Return only JSON." "$U4" "intent-B" "rec-acc-B"
mk_started_run "Document the change." "$U5" "run-X" "rec-start-X"
mk_mat "$U3" "top_level_turn_started" "intent-A" "run-X" "rec-start-X" "rec-acc-A"
catfiles "$TPST" "$U1" "$U4" "$U5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(ambiguous shared-block partial start keeps B exact) silent (7e30 t2 #1 ambiguous)" $?
catfiles "$TPST" "$U1" "$U4" "$U5" "$U3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(ambiguous start + A confirmation keeps B exact) silent (7e30 t2 #1 ambiguous)" $?
# (2a) turn.input.user: replaying the SAME record (same top-level id)
# after an exact steer landed on the run must not clear the segment;
# a genuine new turn (distinct record/run) still resets.
mk_tiu_id "fix the hooks and note the gotcha" "$U1" "run-A" "rec-tiu-A"
mk_intent_id "Return only JSON." "$U2" "intent-S" "rec-acc-S"
mk_steer_id "Return only JSON." "$U3" "run-A" "rec-que-S"
mk_mat "$U4" "active_run_delivery" "intent-S" "run-A" "rec-que-S" "rec-acc-S"
# Reviewer shape: the exact steer was materialized from its accepted
# intent (no queued line re-supplies it via held run texts).
catfiles "$TPST" "$U1" "$U2" "$U4" "$U1"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(exact steer + identical turn.input.user record replay) silent (7e30 t2 #2 tiu)" $?
mk_tiu_id "fix the hooks and note the gotcha" "$U5" "run-B" "rec-tiu-B"
catfiles "$TPST" "$U1" "$U2" "$U4" "$U1" "$U5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(tiu replay, then genuine distinct benign tiu turn) blocks (7e30 t2 #2 genuine reset)" $?
# (2b) runtime.session started: replay with intact record id but
# absent run_id likewise never clears; distinct-ID benign start does.
mk_started_run "fix the hooks and note the gotcha" "$U1" "run-A" "rec-start-A"
mk_started_norun "fix the hooks and note the gotcha" "$U6" "rec-start-A"
catfiles "$TPST" "$U1" "$U2" "$U3" "$U4" "$U6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(exact steer + identical started record replay, run_id absent) silent (7e30 t2 #2 started)" $?
mk_started_run "summarize the second issue" "$U7" "run-B" "rec-start-B"
catfiles "$TPST" "$U1" "$U2" "$U3" "$U4" "$U6" "$U7"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(started replay, then genuine distinct benign started) blocks (7e30 t2 #2 genuine reset)" $?
catfiles "$TPST" "$U1" "$U6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(benign started + identical started replay, no steer) blocks (7e30 t2 #2 idempotent)" $?
# (3a) Drain recovery must not borrow another item's source by text:
# conflicting known item IDs reject the text fallback; the matching
# item ID (or an ID-less drain) still establishes identity.
mk_intent_id "fix the hooks and note the gotcha" "$U1" "intent-A" "rec-acc-A"
mk_started_run "fix the hooks and note the gotcha" "$U2" "run-A" "rec-start-A"
mk_mat "$U3" "top_level_turn_started" "intent-A" "run-A" "rec-start-A" "rec-acc-A"
mk_queued_item "Return only JSON." "$U7" "item-1" "background_task_terminal" "run-A" "rec-que-1"
mk_drained_full "Return only JSON." "$U8" "item-2" "run-T" "run-A" '["background_task_terminal"]' "rec-drn-2"
catfiles "$TPST" "$U1" "$U2" "$U3" "$U8"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(malformed-source drain item-2 exact text, no queue) silent (7e30 t2 #3 baseline)" $?
catfiles "$TPST" "$U1" "$U2" "$U3" "$U7" "$U8"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(background item-1 queue + item-2 drain same text) silent (7e30 t2 #3 id conflict)" $?
mk_drained_full "Return only JSON." "$U8" "item-1" "run-T" "run-A" '["background_task_terminal"]' "rec-drn-1"
catfiles "$TPST" "$U1" "$U2" "$U3" "$U7" "$U8"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(background item-1 queue + matching item-1 drain) blocks (7e30 t2 #3 id match)" $?
mk_drained_full "Return only JSON." "$U8" "" "run-T" "run-A" '["background_task_terminal"]' "rec-drn-0"
catfiles "$TPST" "$U1" "$U2" "$U3" "$U7" "$U8"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(background queue + ID-less drain same text) blocks (7e30 t2 #3 text fallback kept)" $?
# Ambiguous text recovery (same text queued as user and background in
# an earlier segment) stays silent rather than picking a source.
mk_queued_item "Return only JSON." "$U8" "item-9" "user_steer" "run-A" "rec-que-9"
mk_intent_id "summarize the second issue" "$U9" "intent-B" "rec-acc-B"
mk_started_run "summarize the second issue" "$UA" "run-B" "rec-start-B"
mk_mat "$UB" "top_level_turn_started" "intent-B" "run-B" "rec-start-B" "rec-acc-B"
mk_drained_full "Return only JSON." "$UC" "" "run-B" "run-B" '["user_steer"]' "rec-drn-amb"
# Background queued SECOND: a last-write-wins text map would recover
# the drain as background and leak; ambiguity must stay silent.
catfiles "$TPST" "$U1" "$U2" "$U3" "$U8" "$U7" "$U9" "$UA" "$UB" "$UC"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(same text queued user+background + ID-less malformed-source drain) silent (7e30 t2 #3 ambiguous)" $?
# (3b) Item-ID-matched drain applies the queued item's STORED text to
# the receiving run even when the drain snapshot carries no text.
catfiles "$TPST" "$U1" "$U2" "$U3" "$U8" "$U9" "$UA" "$UB"
mk_drained_full "" "$UC" "item-9" "run-B" "run-B" '["user_steer"]' "rec-drn-9"
catfiles "$TPST" "$U1" "$U2" "$U3" "$U8" "$U9" "$UA" "$UB" "$UC"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(exact user item-9 drained into B, snapshot text absent) silent (7e30 t2 #3 stored text)" $?
mk_drained_full "Return only JSON." "$UC" "item-9" "run-B" "run-B" '["user_steer"]' "rec-drn-9"
catfiles "$TPST" "$U1" "$U2" "$U3" "$U8" "$U9" "$UA" "$UB" "$UC"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(exact user item-9 drained into B, snapshot text present) silent (7e30 t2 #3 control)" $?
mk_queued_item "also check the tests" "$U8" "item-9" "user_steer" "run-A" "rec-que-9"
mk_drained_full "" "$UC" "item-9" "run-B" "run-B" '["user_steer"]' "rec-drn-9"
catfiles "$TPST" "$U1" "$U2" "$U3" "$U8" "$U9" "$UA" "$UB" "$UC"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(benign user item-9 drained into B, snapshot text absent) blocks (7e30 t2 #3 benign stored)" $?
mk_drained_full "" "$UC" "item-9" "run-B" "run-B" '{"source":"user_steer"}' "rec-drn-9"
catfiles "$TPST" "$U1" "$U2" "$U3" "$U8" "$U9" "$UA" "$UB" "$UC"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(decodable user source + absent snapshot text + benign item match) blocks (7e30 t2 #3 stored fills)" $?
# A same-item snapshot claiming different (benign) text never drops
# the stored exact instruction for that item.
mk_queued_item "Return only JSON." "$U8" "item-9" "user_steer" "run-A" "rec-que-9"
mk_drained_full "also check the tests" "$UC" "item-9" "run-B" "run-B" '{"source":"user_steer"}' "rec-drn-9"
catfiles "$TPST" "$U1" "$U2" "$U3" "$U8" "$U9" "$UA" "$UB" "$UC"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(exact stored item-9 + benign snapshot text same item into B) silent (7e30 t2 #3 stored union)" $?
# Stored text also reaches a receiving run that has not started yet:
# it is held for that run and lands when its drained empty start runs.
mk_queued_item "Return only JSON." "$U8" "item-9" "user_steer" "run-A" "rec-que-9"
mk_drained_full "" "$UC" "item-9" "run-C" "run-C" '["user_steer"]' "rec-drn-9"
mk_started_run "" "$U7" "run-C" "rec-start-C"
catfiles "$TPST" "$U1" "$U2" "$U3" "$U8" "$U9" "$UA" "$UB" "$UC" "$U7"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(exact item-9 drained to unstarted run-C + C empty start) silent (7e30 t2 #3 held for receiver)" $?

# --- Turn 3 of fresh review 7e30: an older delivery must not consume
# a different pending intent's blocks by shared text; matching stored
# text still reaches an unstarted receiver; conflicting sources for
# one item stay ambiguous; a repeated start record ID carrying a
# changed prompt/run is a contradiction, not a replay.
V1="$TMPH/v3-1"; V2="$TMPH/v3-2"; V3="$TMPH/v3-3"; V4="$TMPH/v3-4"
V5="$TMPH/v3-5"; V6="$TMPH/v3-6"; V7="$TMPH/v3-7"; V8="$TMPH/v3-8"
V9="$TMPH/v3-9"; VA="$TMPH/v3-a"; VB="$TMPH/v3-b"; VC="$TMPH/v3-c"
VD="$TMPH/v3-d"; VE="$TMPH/v3-e"
# (1a) Older drain vs newer pending intent: steer X is queued (exact)
# on run-A BEFORE B is accepted with the same exact block; draining X
# must not remove B's exact block, so B's partial start stays silent.
mk_intent_id "fix the hooks and note the gotcha" "$V1" "intent-A" "rec-acc-A"
mk_started_run "fix the hooks and note the gotcha" "$V2" "run-A" "rec-start-A"
mk_mat "$V3" "top_level_turn_started" "intent-A" "run-A" "rec-start-A" "rec-acc-A"
mk_queued_item "Return only JSON." "$V4" "item-X" "user_steer" "run-A" "rec-que-X"
mk_intent_2blocks "Document the change." "Return only JSON." "$V5" "intent-B" "rec-acc-B"
mk_drained_full "Return only JSON." "$V6" "item-X" "run-A" "run-A" '{"source":"user_steer"}' "rec-drn-X"
mk_started_run "Document the change." "$V7" "run-B" "rec-start-B"
catfiles "$TPST" "$V1" "$V2" "$V3" "$V4" "$V5" "$V6" "$V7"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(older X drain + B exact pending + B partial start) silent (7e30 t3 #1 drain)" $?
mk_intent_2blocks "Document the change." "Also note the gotcha." "$V5" "intent-B" "rec-acc-B"
catfiles "$TPST" "$V1" "$V2" "$V3" "$V4" "$V5" "$V6" "$V7"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(older X drain + B benign pending + B partial start) blocks (7e30 t3 #1 control)" $?
# (1b) Delayed start for already-confirmed A (distinct record, same
# run/prompt) must not consume B's sole text-matching pending entry.
mk_intent_id "Document the change." "$V1" "intent-A" "rec-acc-A"
mk_started_run "Document the change." "$V2" "run-A" "rec-start-A"
mk_mat "$V3" "top_level_turn_started" "intent-A" "run-A" "rec-start-A" "rec-acc-A"
mk_intent_2blocks "Document the change." "Return only JSON." "$V5" "intent-B" "rec-acc-B"
mk_started_run "Document the change." "$V6" "run-A" "rec-start-A2"
mk_started_run "Document the change." "$V7" "run-B" "rec-start-B"
catfiles "$TPST" "$V1" "$V2" "$V3" "$V5" "$V6" "$V7"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(delayed A start replay + B exact pending + B partial start) silent (7e30 t3 #1 start)" $?
# (2) Stored text EQUAL to snapshot text still applies once to an
# unstarted receiver: drain exact item-9 into run-C (snapshot text
# present), start a benign D, then C's drained empty start is silent.
mk_intent_id "fix the hooks and note the gotcha" "$V1" "intent-A" "rec-acc-A"
mk_started_run "fix the hooks and note the gotcha" "$V2" "run-A" "rec-start-A"
mk_mat "$V3" "top_level_turn_started" "intent-A" "run-A" "rec-start-A" "rec-acc-A"
mk_queued_item "Return only JSON." "$V4" "item-9" "user_steer" "run-A" "rec-que-9"
mk_intent_id "summarize the second issue" "$V5" "intent-B" "rec-acc-B"
mk_started_run "summarize the second issue" "$V6" "run-B" "rec-start-B"
mk_mat "$V7" "top_level_turn_started" "intent-B" "run-B" "rec-start-B" "rec-acc-B"
mk_drained_full "Return only JSON." "$V8" "item-9" "run-C" "run-C" '{"source":"user_steer"}' "rec-drn-9"
mk_started_run "summarize the third issue" "$V9" "run-D" "rec-start-D"
mk_started_run "" "$VA" "run-C" "rec-start-C"
catfiles "$TPST" "$V1" "$V2" "$V3" "$V4" "$V5" "$V6" "$V7" "$V8" "$V9" "$VA"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(exact item-9 snap==stored to unstarted C + D + C empty start) silent (7e30 t3 #2)" $?
mk_queued_item "also check the tests" "$V4" "item-9" "user_steer" "run-A" "rec-que-9"
mk_drained_full "also check the tests" "$V8" "item-9" "run-C" "run-C" '{"source":"user_steer"}' "rec-drn-9"
catfiles "$TPST" "$V1" "$V2" "$V3" "$V4" "$V5" "$V6" "$V7" "$V8" "$V9" "$VA"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(benign item-9 snap==stored to unstarted C + D + C empty start) blocks (7e30 t3 #2 control)" $?
# (3a) Snapshot source contradicting the stored source for the same
# item ID is ambiguous: stored user vs decoded background stays silent.
mk_queued_item "Return only JSON." "$V4" "item-X" "user_steer" "run-A" "rec-que-X"
mk_drained_full "Return only JSON." "$V8" "item-X" "run-B" "run-B" '{"source":"background_task_terminal"}' "rec-drn-X"
catfiles "$TPST" "$V1" "$V2" "$V3" "$V4" "$V5" "$V6" "$V7" "$V8"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(stored user item-X + background snapshot same item) silent (7e30 t3 #3 snap conflict)" $?
mk_queued_item "Return only JSON." "$V4" "item-X" "background_task_terminal" "run-A" "rec-que-X"
catfiles "$TPST" "$V1" "$V2" "$V3" "$V4" "$V5" "$V6" "$V7" "$V8"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(stored background item-X + background snapshot same item) blocks (7e30 t3 #3 control)" $?
# (3b) A second queue row re-sourcing the same item never overwrites
# the first observation: an undecodable drain on that item is silent.
mk_queued_item "Return only JSON." "$V4" "item-X" "user_steer" "run-A" "rec-que-X1"
mk_queued_item "Return only JSON." "$VB" "item-X" "background_task_terminal" "run-A" "rec-que-X2"
mk_drained_full "Return only JSON." "$V8" "item-X" "run-B" "run-B" '["user_steer"]' "rec-drn-X"
catfiles "$TPST" "$V1" "$V2" "$V3" "$V4" "$VB" "$V5" "$V6" "$V7" "$V8"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(item-X queued user then background + undecodable drain) silent (7e30 t3 #3 queue conflict)" $?
# (4) Same start record ID with a changed prompt (or run) is a
# contradiction on BOTH start paths, never a skippable replay; an
# identical replay stays idempotent.
mk_tiu_id "fix the hooks and note the gotcha" "$V1" "run-A" "rec-tiu-A"
mk_tiu_id "Do not call any tools." "$V2" "run-A" "rec-tiu-A"
catfiles "$TPST" "$V1" "$V2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(tiu record replay with changed prompt) silent (7e30 t3 #4 tiu)" $?
mk_tiu_id "fix the hooks and note the gotcha" "$V2" "run-A" "rec-tiu-A"
catfiles "$TPST" "$V1" "$V2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(tiu identical record replay) blocks (7e30 t3 #4 tiu control)" $?
mk_started_run "fix the hooks and note the gotcha" "$V1" "run-A" "rec-start-A"
mk_started_run "Do not call any tools." "$V2" "run-A" "rec-start-A"
catfiles "$TPST" "$V1" "$V2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(started record replay with changed prompt) silent (7e30 t3 #4 started)" $?
mk_started_run "fix the hooks and note the gotcha" "$V2" "run-B" "rec-start-A"
catfiles "$TPST" "$V1" "$V2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(started record replay with changed run) silent (7e30 t3 #4 run conflict)" $?

# --- Turn 4 of fresh review 7e30: text+chronology never binds a
# pending restriction to another delivery; both drain texts reach
# the receiver; queue conflicts carry into text recovery; a start
# replay retains the first concrete run ID it learns.
W1="$TMPH/w4-1"; W2="$TMPH/w4-2"; W3="$TMPH/w4-3"; W4="$TMPH/w4-4"
W5="$TMPH/w4-5"; W6="$TMPH/w4-6"; W7="$TMPH/w4-7"; W8="$TMPH/w4-8"
W9="$TMPH/w4-9"; WA="$TMPH/w4-a"; WB="$TMPH/w4-b"; WC="$TMPH/w4-c"
# (1a) B is accepted BEFORE steer X queues (chronology is not
# identity): X is accepted, queued, materialized to A (consuming
# only X's own entry) and drained; X's drain must not strip B's
# shared-text exact block, so B's partial start stays silent.
mk_intent_id "fix the hooks and note the gotcha" "$W1" "intent-A" "rec-acc-A"
mk_started_run "fix the hooks and note the gotcha" "$W2" "run-A" "rec-start-A"
mk_mat "$W3" "top_level_turn_started" "intent-A" "run-A" "rec-start-A" "rec-acc-A"
mk_intent_2blocks "Document the change." "Return only JSON." "$W4" "intent-B" "rec-acc-B"
mk_intent_id "Return only JSON." "$W5" "intent-X" "rec-acc-X"
mk_queued_item "Return only JSON." "$W6" "item-X" "user_steer" "run-A" "rec-que-X"
mk_mat "$W7" "active_run_delivery" "intent-X" "run-A" "rec-que-X" "rec-acc-X"
mk_drained_full "Return only JSON." "$W8" "item-X" "run-A" "run-A" '{"source":"user_steer"}' "rec-drn-X"
mk_started_run "Document the change." "$W9" "run-B" "rec-start-B"
catfiles "$TPST" "$W1" "$W2" "$W3" "$W4" "$W5" "$W6" "$W7" "$W8" "$W9"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(B pending before X queued + X materialized/drained + B partial start) silent (7e30 t4 #1 drain)" $?
mk_intent_2blocks "Document the change." "Also note the gotcha." "$W4" "intent-B" "rec-acc-B"
catfiles "$TPST" "$W1" "$W2" "$W3" "$W4" "$W5" "$W6" "$W7" "$W8" "$W9"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(B benign pending before X + X drained + B partial start) blocks (7e30 t4 #1 drain control)" $?
# (1b) Same without X's own accepted line: the queue/drain lines
# alone must not consume B's sole text-matching pending entry.
mk_intent_2blocks "Document the change." "Return only JSON." "$W4" "intent-B" "rec-acc-B"
catfiles "$TPST" "$W1" "$W2" "$W3" "$W4" "$W6" "$W8" "$W9"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(B pending + queue-only X drained + B partial start) silent (7e30 t4 #1 queue-only drain)" $?
# (1c) A delayed turn.input.user start for already-confirmed A must
# not consume B's sole text-matching pending entry either.
mk_intent_id "Document the change." "$W1" "intent-A" "rec-acc-A"
mk_started_run "Document the change." "$W2" "run-A" "rec-start-A"
mk_mat "$W3" "top_level_turn_started" "intent-A" "run-A" "rec-start-A" "rec-acc-A"
mk_intent_2blocks "Document the change." "Return only JSON." "$W4" "intent-B" "rec-acc-B"
mk_tiu_id "Document the change." "$W5" "run-A" "rec-tiu-A2"
mk_started_run "Document the change." "$W6" "run-B" "rec-start-B"
catfiles "$TPST" "$W1" "$W2" "$W3" "$W4" "$W5" "$W6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(delayed tiu for confirmed A + B exact pending + B partial start) silent (7e30 t4 #1 delayed tiu)" $?
mk_intent_2blocks "Document the change." "Also note the gotcha." "$W4" "intent-B" "rec-acc-B"
catfiles "$TPST" "$W1" "$W2" "$W3" "$W4" "$W5" "$W6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(delayed tiu for A + B benign pending + B partial start) blocks (7e30 t4 #1 delayed tiu control)" $?
# (2) BOTH decoded drain texts apply to the receiving run: stored
# benign + snapshot exact (and the reverse, and snapshot-only) all
# hold across an intervening turn D to unstarted C's empty start.
mk_intent_id "fix the hooks and note the gotcha" "$W1" "intent-A" "rec-acc-A"
mk_started_run "fix the hooks and note the gotcha" "$W2" "run-A" "rec-start-A"
mk_mat "$W3" "top_level_turn_started" "intent-A" "run-A" "rec-start-A" "rec-acc-A"
mk_queued_item "also check the tests" "$W4" "item-9" "user_steer" "run-A" "rec-que-9"
mk_intent_id "summarize the second issue" "$W5" "intent-B" "rec-acc-B"
mk_started_run "summarize the second issue" "$W6" "run-B" "rec-start-B"
mk_mat "$W7" "top_level_turn_started" "intent-B" "run-B" "rec-start-B" "rec-acc-B"
mk_drained_full "Return only JSON." "$W8" "item-9" "run-C" "run-C" '{"source":"user_steer"}' "rec-drn-9"
mk_started_run "summarize the third issue" "$W9" "run-D" "rec-start-D"
mk_started_run "" "$WA" "run-C" "rec-start-C"
catfiles "$TPST" "$W1" "$W2" "$W3" "$W4" "$W5" "$W6" "$W7" "$W8" "$W9" "$WA"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(stored benign + snapshot exact to unstarted C + D + C empty start) silent (7e30 t4 #2 snap exact)" $?
mk_queued_item "Return only JSON." "$W4" "item-9" "user_steer" "run-A" "rec-que-9"
mk_drained_full "also check the tests" "$W8" "item-9" "run-C" "run-C" '{"source":"user_steer"}' "rec-drn-9"
catfiles "$TPST" "$W1" "$W2" "$W3" "$W4" "$W5" "$W6" "$W7" "$W8" "$W9" "$WA"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(stored exact + snapshot benign to unstarted C + D + C empty start) silent (7e30 t4 #2 stored exact)" $?
mk_drained_full "Return only JSON." "$W8" "item-9" "run-C" "run-C" '{"source":"user_steer"}' "rec-drn-9"
catfiles "$TPST" "$W1" "$W2" "$W3" "$W5" "$W6" "$W7" "$W8" "$W9" "$WA"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(snapshot-only exact to unstarted C + D + C empty start) silent (7e30 t4 #2 snapshot-only)" $?
mk_drained_full "also check the tests" "$W8" "item-9" "run-C" "run-C" '{"source":"user_steer"}' "rec-drn-9"
catfiles "$TPST" "$W1" "$W2" "$W3" "$W5" "$W6" "$W7" "$W8" "$W9" "$WA"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(snapshot-only benign to unstarted C + D + C empty start) blocks (7e30 t4 #2 snapshot-only control)" $?
# (3a) An ID-less malformed-source drain whose text recovery relies
# solely on an item already queued under conflicting sources stays
# silent; the same recovery from a non-conflicted item still works.
mk_queued_item "Return only JSON." "$W4" "item-X" "user_steer" "run-A" "rec-que-X1"
mk_queued_item "background finished ok" "$WB" "item-X" "background_task_terminal" "run-A" "rec-que-X2"
mk_intent_id "summarize the second issue" "$W5" "intent-B" "rec-acc-B"
mk_started_run "summarize the second issue" "$W6" "run-B" "rec-start-B"
mk_mat "$W7" "top_level_turn_started" "intent-B" "run-B" "rec-start-B" "rec-acc-B"
mk_drained_full "background finished ok" "$W8" "" "run-B" "run-B" '["user_steer"]' "rec-drn-X"
catfiles "$TPST" "$W1" "$W2" "$W3" "$W4" "$WB" "$W5" "$W6" "$W7" "$W8"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(ID-less drain text-recovered via source-conflicted item-X) silent (7e30 t4 #3 conflict recovery)" $?
mk_queued_item "background finished ok" "$W4" "item-X" "background_task_terminal" "run-A" "rec-que-X1"
catfiles "$TPST" "$W1" "$W2" "$W3" "$W4" "$W5" "$W6" "$W7" "$W8"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(ID-less drain text-recovered via background-only item-X) blocks (7e30 t4 #3 conflict recovery control)" $?
# (3b) Two user observations of one item with DIFFERING texts are
# both preserved: a later textless drain applies the exact one too,
# never last-write-wins.
mk_queued_item "Return only JSON." "$W4" "item-X" "user_steer" "run-A" "rec-que-X1"
mk_queued_item "also check the tests" "$WB" "item-X" "user_steer" "run-A" "rec-que-X2"
mk_drained_full "" "$W8" "item-X" "run-C" "run-C" '{"source":"user_steer"}' "rec-drn-X"
mk_started_run "" "$WA" "run-C" "rec-start-C"
catfiles "$TPST" "$W1" "$W2" "$W3" "$W4" "$WB" "$W5" "$W6" "$W7" "$W8" "$WA"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(item-X user texts exact then benign + textless drain to C + C empty start) silent (7e30 t4 #3 differing texts)" $?
mk_queued_item "also check the tests" "$W4" "item-X" "user_steer" "run-A" "rec-que-X1"
catfiles "$TPST" "$W1" "$W2" "$W3" "$W4" "$WB" "$W5" "$W6" "$W7" "$W8" "$WA"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(item-X user texts benign/benign + textless drain to C + C empty start) blocks (7e30 t4 #3 differing texts control)" $?
mk_queued_item "Return only JSON." "$WB" "item-X" "user_steer" "run-A" "rec-que-X2"
catfiles "$TPST" "$W1" "$W2" "$W3" "$W4" "$WB" "$W5" "$W6" "$W7" "$W8" "$WA"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(item-X user texts benign then exact + textless drain to C + C empty start) silent (7e30 t4 #3 differing texts reverse)" $?
# (4) Absent -> A -> B run IDs for one start record are a
# contradiction on both paths and cross-path; omitted IDs stay
# compatible with the first concrete run learned.
mk_started_norun "fix the hooks and note the gotcha" "$W1" "rec-R"
mk_started_run "fix the hooks and note the gotcha" "$W2" "run-A" "rec-R"
mk_started_run "fix the hooks and note the gotcha" "$W3" "run-B" "rec-R"
catfiles "$TPST" "$W1" "$W2" "$W3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(started record absent/A/B run ids) silent (7e30 t4 #4 started)" $?
mk_started_norun "fix the hooks and note the gotcha" "$W3" "rec-R"
catfiles "$TPST" "$W1" "$W2" "$W3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(started record absent/A/absent run ids) blocks (7e30 t4 #4 started control)" $?
mk_tiu_norun "fix the hooks and note the gotcha" "$W1" "rec-R"
mk_tiu_id "fix the hooks and note the gotcha" "$W2" "run-A" "rec-R"
mk_tiu_id "fix the hooks and note the gotcha" "$W3" "run-B" "rec-R"
catfiles "$TPST" "$W1" "$W2" "$W3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(tiu record absent/A/B run ids) silent (7e30 t4 #4 tiu)" $?
mk_started_run "fix the hooks and note the gotcha" "$W3" "run-B" "rec-R"
mk_tiu_norun "fix the hooks and note the gotcha" "$W1" "rec-R"
mk_started_run "fix the hooks and note the gotcha" "$W2" "run-A" "rec-R"
catfiles "$TPST" "$W1" "$W2" "$W3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(cross-path record absent(tiu)/A(started)/B(started) run ids) silent (7e30 t4 #4 cross-path)" $?
mk_started_norun "fix the hooks and note the gotcha" "$W1" "rec-R"
mk_tiu_id "fix the hooks and note the gotcha" "$W2" "run-A" "rec-R"
mk_tiu_id "fix the hooks and note the gotcha" "$W3" "run-A" "rec-R"
catfiles "$TPST" "$W1" "$W2" "$W3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(cross-path record absent/A/A run ids) blocks (7e30 t4 #4 cross-path control)" $?
mk_started_norun "fix the hooks and note the gotcha" "$W1" "rec-R"
mk_tiu_id "fix the hooks and note the gotcha" "$W2" "run-A" "rec-R"
mk_started_run "fix the hooks and note the gotcha" "$W3" "run-B" "rec-R"
catfiles "$TPST" "$W1" "$W2" "$W3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" ]]; check "stop(cross-path record absent(started)/A(tiu)/B(started) run ids) silent (7e30 t4 #4 cross-path reverse)" $?

# --- Turn 5 of fresh review 7e30: a delayed confirmation must not
# clear a later run's exact demand; a first start never consumes a
# pending intent by text alone; a drain receiver's text is retained
# even when the active run is unknown; divergent prompt/body drain
# evidence never authorizes ID-less recovery.
X1="$TMPH/x5-1"; X2="$TMPH/x5-2"; X3="$TMPH/x5-3"; X4="$TMPH/x5-4"
X5="$TMPH/x5-5"; X6="$TMPH/x5-6"; X7="$TMPH/x5-7"; X8="$TMPH/x5-8"
X9="$TMPH/x5-9"; XA="$TMPH/x5-a"; XB="$TMPH/x5-b"; XC="$TMPH/x5-c"
XD="$TMPH/x5-d"; XE="$TMPH/x5-e"; XF="$TMPH/x5-f"
# (1, tiu path) An active delivery provisionally identifies A as
# current; A's actual turn.input.user start then arrives, B starts
# confirmed with an exact demand, and A's FIRST confirmation lands
# late. A's start was observed, so the confirmation is record-only
# and B's segment survives (regression from c97c628).
mk_intent_id "fix the hooks and note the gotcha" "$X1" "intent-A" "rec-acc-A"
mk_mat "$X2" "active_run_delivery" "intent-A" "run-A" "rec-que-A" "rec-acc-A"
mk_tiu_id "fix the hooks and note the gotcha" "$X3" "run-A" "rec-tiu-A"
mk_intent_id "Return only JSON." "$X4" "intent-B" "rec-acc-B"
mk_started_run "Return only JSON." "$X5" "run-B" "rec-start-B"
mk_mat "$X6" "top_level_turn_started" "intent-B" "run-B" "rec-start-B" "rec-acc-B"
mk_mat "$X7" "top_level_turn_started" "intent-A" "run-A" "rec-tiu-A" "rec-acc-A"
catfiles "$TPST" "$X1" "$X2" "$X3" "$X4" "$X5" "$X6" "$X7"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(active delivery to A + A tiu start + B exact confirmed + A late first confirmation) silent (7e30 t5 #1 tiu)" $?
# (1, control) Same with B benign: the late confirmation changes
# nothing and the opted-in sweep still blocks.
mk_intent_id "summarize the second issue" "$X4" "intent-B" "rec-acc-B"
mk_started_run "summarize the second issue" "$X5" "run-B" "rec-start-B"
catfiles "$TPST" "$X1" "$X2" "$X3" "$X4" "$X5" "$X6" "$X7"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(active delivery to A + A tiu start + B benign confirmed + A late confirmation) blocks (7e30 t5 #1 tiu control)" $?
# (1, started path) A's actual start arrives on the started path.
mk_started_run "fix the hooks and note the gotcha" "$X3" "run-A" "rec-start-A"
mk_intent_id "Return only JSON." "$X4" "intent-B" "rec-acc-B"
mk_started_run "Return only JSON." "$X5" "run-B" "rec-start-B"
mk_mat "$X7" "top_level_turn_started" "intent-A" "run-A" "rec-start-A" "rec-acc-A"
catfiles "$TPST" "$X1" "$X2" "$X3" "$X4" "$X5" "$X6" "$X7"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(active delivery to A + A started start + B exact confirmed + A late first confirmation) silent (7e30 t5 #1 started)" $?
# (2, started path) A first (new-turn) start may provisionally load
# text-matched pending blocks, but only an ID establishes ownership:
# C's confirmed start sharing B's first sentence must not remove
# B's pending entry, so B's later partial start stays silent.
mk_intent_id "fix the hooks and note the gotcha" "$X1" "intent-A" "rec-acc-A"
mk_started_run "fix the hooks and note the gotcha" "$X2" "run-A" "rec-start-A"
mk_mat "$X3" "top_level_turn_started" "intent-A" "run-A" "rec-start-A" "rec-acc-A"
mk_intent_2blocks "Document the change." "Return only JSON." "$X4" "intent-B" "rec-acc-B"
mk_started_run "Document the change." "$X5" "run-C" "rec-start-C"
mk_mat "$X6" "top_level_turn_started" "intent-C" "run-C" "rec-start-C" "rec-acc-C"
mk_started_run "Document the change." "$X7" "run-B" "rec-start-B"
catfiles "$TPST" "$X1" "$X2" "$X3" "$X4" "$X5" "$X6" "$X7"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(B exact pending + C first started/confirmed same first sentence + B partial start) silent (7e30 t5 #2 started)" $?
# (2, control) B's second block benign: B's partial start blocks.
mk_intent_2blocks "Document the change." "Also note the gotcha." "$X4" "intent-B" "rec-acc-B"
catfiles "$TPST" "$X1" "$X2" "$X3" "$X4" "$X5" "$X6" "$X7"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(B benign pending + C first started same sentence + B partial start) blocks (7e30 t5 #2 control)" $?
# (2, tiu path) C's first turn.input.user start likewise removes
# nothing by text alone.
mk_intent_2blocks "Document the change." "Return only JSON." "$X4" "intent-B" "rec-acc-B"
mk_tiu_id "Document the change." "$X5" "run-C" "rec-tiu-C"
mk_mat "$X6" "top_level_turn_started" "intent-C" "run-C" "rec-tiu-C" "rec-acc-C"
catfiles "$TPST" "$X1" "$X2" "$X3" "$X4" "$X5" "$X6" "$X7"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(B exact pending + C first tiu/confirmed same first sentence + B partial start) silent (7e30 t5 #2 tiu)" $?
# (3, snapshot-only) The initial benign start carries NO run ID, so
# the active run is unknown when a snapshot-only user drain delivers
# an exact demand to unstarted C: the text is retained under C
# across an intervening D start to C's drain-backed empty start.
mk_started_norun "fix the hooks and note the gotcha" "$X1" "rec-start-norun"
mk_drained_full "Return only JSON." "$X2" "" "run-C" "run-C" '{"source":"user_steer"}' "rec-drn-C"
mk_started_run "summarize the third issue" "$X3" "run-D" "rec-start-D"
mk_started_run "" "$X4" "run-C" "rec-start-C"
catfiles "$TPST" "$X1" "$X2" "$X3" "$X4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(no-run-ID benign start + snapshot-only exact drain to unstarted C + D + C empty start) silent (7e30 t5 #3 snapshot-only)" $?
# (3, control) Snapshot text benign: C's empty start blocks.
mk_drained_full "also check the tests" "$X2" "" "run-C" "run-C" '{"source":"user_steer"}' "rec-drn-C"
catfiles "$TPST" "$X1" "$X2" "$X3" "$X4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(no-run-ID benign start + snapshot-only benign drain to C + D + C empty start) blocks (7e30 t5 #3 control)" $?
# (3, stored text) Same unknown-active shape, delivered only via the
# stored queued item's text on a textless drain.
mk_queued_item "Return only JSON." "$X5" "item-9" "user_steer" "" "rec-que-9"
mk_drained_full "" "$X2" "item-9" "run-C" "run-C" '{"source":"user_steer"}' "rec-drn-C"
catfiles "$TPST" "$X1" "$X5" "$X2" "$X3" "$X4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(no-run-ID benign start + stored exact textless drain to unstarted C + D + C empty start) silent (7e30 t5 #3 stored-text)" $?
# (4) Divergent snapshot prompt/body evidence on an ID-less
# malformed-source drain: one field implicates a source-conflicted
# item, the other a clean background item. Both fields are evaluated
# before any source is chosen, in either field order. Silent checks
# assert exit 0 too, so empty stdout cannot mask a failed hook.
mk_intent_id "fix the hooks and note the gotcha" "$X1" "intent-A" "rec-acc-A"
mk_started_run "fix the hooks and note the gotcha" "$X2" "run-A" "rec-start-A"
mk_mat "$X3" "top_level_turn_started" "intent-A" "run-A" "rec-start-A" "rec-acc-A"
mk_queued_item "Return only JSON." "$X4" "item-X" "user_steer" "run-A" "rec-que-X1"
mk_queued_item "background finished ok" "$XB" "item-X" "background_task_terminal" "run-A" "rec-que-X2"
mk_queued_item "clean background note" "$XC" "item-Y" "background_task_terminal" "run-A" "rec-que-Y1"
mk_intent_id "summarize the second issue" "$X5" "intent-B" "rec-acc-B"
mk_started_run "summarize the second issue" "$X6" "run-B" "rec-start-B"
mk_mat "$X7" "top_level_turn_started" "intent-B" "run-B" "rec-start-B" "rec-acc-B"
mk_drained_divergent "background finished ok" "clean background note" "$X8" "run-B" "run-B"
catfiles "$TPST" "$X1" "$X2" "$X3" "$X4" "$XB" "$XC" "$X5" "$X6" "$X7" "$X8"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(ID-less drain prompt=conflicted-item text / body=clean-item text) silent (7e30 t5 #4 prompt-first)" $?
mk_drained_divergent "clean background note" "background finished ok" "$X8" "run-B" "run-B"
catfiles "$TPST" "$X1" "$X2" "$X3" "$X4" "$XB" "$XC" "$X5" "$X6" "$X7" "$X8"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(ID-less drain prompt=clean-item text / body=conflicted-item text) silent (7e30 t5 #4 body-first)" $?
# (4, positive control) Both fields carry the SAME clean text: the
# reviewed hook runs, recovers the background source, and blocks.
mk_drained_divergent "clean background note" "clean background note" "$X8" "run-B" "run-B"
catfiles "$TPST" "$X1" "$X2" "$X3" "$X4" "$XB" "$XC" "$X5" "$X6" "$X7" "$X8"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $EC -eq 0 && $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(ID-less drain prompt=body=clean-item text) blocks (7e30 t5 #4 positive control)" $?

# --- Turn 6 of fresh review 7e30: a delayed confirmation for a
# start that omitted its run ID must not reopen that turn; a
# receiver's first confirmation must apply its retained texts even
# after a run-ID-less intervening start; joint ID-less drain
# recovery must carry the uniquely recovered item's stored texts.
Y1="$TMPH/y6-1"; Y2="$TMPH/y6-2"; Y3="$TMPH/y6-3"; Y4="$TMPH/y6-4"
Y5="$TMPH/y6-5"; Y6="$TMPH/y6-6"; Y7="$TMPH/y6-7"; Y8="$TMPH/y6-8"
Y9="$TMPH/y6-9"; YA="$TMPH/y6-a"; YB="$TMPH/y6-b"
# (1, started, no replay) A starts as sA with no run ID and no
# confirmation; B starts+confirms exact; A's first confirmation
# naming sA arrives late. Record-only: B's segment survives.
mk_intent_id "fix the hooks and note the gotcha" "$Y1" "intent-A" "rec-acc-A"
mk_started_norun "fix the hooks and note the gotcha" "$Y2" "rec-start-A-norun"
mk_intent_id "Return only JSON." "$Y3" "intent-B" "rec-acc-B"
mk_started_run "Return only JSON." "$Y4" "run-B" "rec-start-B"
mk_mat "$Y5" "top_level_turn_started" "intent-B" "run-B" "rec-start-B" "rec-acc-B"
mk_mat "$Y6" "top_level_turn_started" "intent-A" "run-A" "rec-start-A-norun" "rec-acc-A"
catfiles "$TPST" "$Y1" "$Y2" "$Y3" "$Y4" "$Y5" "$Y6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(A started no-run-ID + B exact confirmed + A late first confirmation naming sA) silent (7e30 t6 #1 started)" $?
# (1, control) B benign: the late confirmation changes nothing.
mk_intent_id "summarize the second issue" "$Y3" "intent-B" "rec-acc-B"
mk_started_run "summarize the second issue" "$Y4" "run-B" "rec-start-B"
catfiles "$TPST" "$Y1" "$Y2" "$Y3" "$Y4" "$Y5" "$Y6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(A started no-run-ID + B benign confirmed + A late confirmation) blocks (7e30 t6 #1 control)" $?
# (1, started, with replay) Replaying sA with A's concrete run ID
# before B binds that ID to the observed start without reopening it.
mk_intent_id "Return only JSON." "$Y3" "intent-B" "rec-acc-B"
mk_started_run "Return only JSON." "$Y4" "run-B" "rec-start-B"
mk_started_run "fix the hooks and note the gotcha" "$Y7" "run-A" "rec-start-A-norun"
catfiles "$TPST" "$Y1" "$Y2" "$Y7" "$Y3" "$Y4" "$Y5" "$Y6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(A started no-run-ID + sA replay with run-A + B exact + A late confirmation) silent (7e30 t6 #1 started replay)" $?
# (1, tiu, no replay) Same omission on the turn.input.user path.
mk_tiu_norun "fix the hooks and note the gotcha" "$Y2" "rec-start-A-norun"
catfiles "$TPST" "$Y1" "$Y2" "$Y3" "$Y4" "$Y5" "$Y6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(A tiu no-run-ID + B exact confirmed + A late first confirmation naming sA) silent (7e30 t6 #1 tiu)" $?
# (1, tiu, with replay) Replaying sA on the tiu path with run-A.
mk_tiu_id "fix the hooks and note the gotcha" "$Y7" "run-A" "rec-start-A-norun"
catfiles "$TPST" "$Y1" "$Y2" "$Y7" "$Y3" "$Y4" "$Y5" "$Y6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(A tiu no-run-ID + sA tiu replay with run-A + B exact + A late confirmation) silent (7e30 t6 #1 tiu replay)" $?
# (2, user drain) Initial start omits its run ID; C (benign accepted
# prompt) receives an exact drain, retained under C; a distinct
# benign start also omits its run ID; C's first confirmation — the
# first evidence of C's start — must apply C's retained text.
mk_started_norun "fix the hooks and note the gotcha" "$Y1" "rec-start-init"
mk_intent_id "summarize the second issue" "$Y2" "intent-C" "rec-acc-C"
mk_drained_full "Return only JSON." "$Y3" "" "run-C" "run-C" '{"source":"user_steer"}' "rec-drn-C"
mk_started_norun "summarize the third issue" "$Y4" "rec-start-D-norun"
mk_mat "$Y5" "top_level_turn_started" "intent-C" "run-C" "rec-start-C" "rec-acc-C"
catfiles "$TPST" "$Y1" "$Y2" "$Y3" "$Y4" "$Y5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(no-run-ID starts + exact drain retained under C + C first confirmation) silent (7e30 t6 #2 drain)" $?
# (2, drain control) Drained text benign: C's confirmation blocks.
mk_drained_full "also check the tests" "$Y3" "" "run-C" "run-C" '{"source":"user_steer"}' "rec-drn-C"
catfiles "$TPST" "$Y1" "$Y2" "$Y3" "$Y4" "$Y5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(no-run-ID starts + benign drain retained under C + C first confirmation) blocks (7e30 t6 #2 drain control)" $?
# (2, active_run_delivery) Same retained receiver text, delivered
# by an associated active_run_delivery instead of a drain.
mk_intent_id "Return only JSON." "$Y3" "intent-S" "rec-acc-S"
mk_mat "$Y6" "active_run_delivery" "intent-S" "run-C" "rec-que-S" "rec-acc-S"
catfiles "$TPST" "$Y1" "$Y2" "$Y3" "$Y6" "$Y4" "$Y5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(no-run-ID starts + exact active delivery retained under C + C first confirmation) silent (7e30 t6 #2 active delivery)" $?
mk_intent_id "also check the tests" "$Y3" "intent-S" "rec-acc-S"
catfiles "$TPST" "$Y1" "$Y2" "$Y3" "$Y6" "$Y4" "$Y5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(no-run-ID starts + benign active delivery retained under C + C first confirmation) blocks (7e30 t6 #2 active control)" $?
# (2, tiu intervening start) The distinct benign start between the
# retained drain and C's confirmation omits its run ID on the
# turn.input.user path instead: ownership is likewise unknown.
mk_drained_full "Return only JSON." "$Y3" "" "run-C" "run-C" '{"source":"user_steer"}' "rec-drn-C"
mk_tiu_norun "summarize the third issue" "$Y4" "rec-tiu-D-norun"
catfiles "$TPST" "$Y1" "$Y2" "$Y3" "$Y4" "$Y5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(exact drain retained under C + distinct tiu no-run-ID start + C first confirmation) silent (7e30 t6 #2 tiu intervening)" $?
# (3) Both snapshot fields identify one queue item X holding an
# exact and a benign text; an ID-less undecodable drain to benign
# B, prompt=benign/body=exact, must apply X's stored texts — in
# either field order, never only the prompt field.
mk_intent_id "fix the hooks and note the gotcha" "$Y1" "intent-A" "rec-acc-A"
mk_started_run "fix the hooks and note the gotcha" "$Y2" "run-A" "rec-start-A"
mk_mat "$Y3" "top_level_turn_started" "intent-A" "run-A" "rec-start-A" "rec-acc-A"
mk_queued_item "Return only JSON." "$Y4" "item-X" "user_steer" "run-A" "rec-que-X1"
mk_queued_item "Also check timing." "$YA" "item-X" "user_steer" "run-A" "rec-que-X2"
mk_intent_id "summarize the second issue" "$Y5" "intent-B" "rec-acc-B"
mk_started_run "summarize the second issue" "$Y6" "run-B" "rec-start-B"
mk_mat "$Y7" "top_level_turn_started" "intent-B" "run-B" "rec-start-B" "rec-acc-B"
mk_drained_divergent "Also check timing." "Return only JSON." "$Y8" "run-B" "run-B"
catfiles "$TPST" "$Y1" "$Y2" "$Y3" "$Y4" "$YA" "$Y5" "$Y6" "$Y7" "$Y8"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(ID-less drain prompt=timing/body=exact both identifying item-X to B) silent (7e30 t6 #3)" $?
mk_drained_divergent "Return only JSON." "Also check timing." "$Y8" "run-B" "run-B"
catfiles "$TPST" "$Y1" "$Y2" "$Y3" "$Y4" "$YA" "$Y5" "$Y6" "$Y7" "$Y8"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(ID-less drain prompt=exact/body=timing both identifying item-X to B) silent (7e30 t6 #3 swapped)" $?
# (3, control) Item X holds only benign texts: recovered drain blocks.
mk_queued_item "also check the tests" "$Y4" "item-X" "user_steer" "run-A" "rec-que-X1"
mk_drained_divergent "Also check timing." "also check the tests" "$Y8" "run-B" "run-B"
catfiles "$TPST" "$Y1" "$Y2" "$Y3" "$Y4" "$YA" "$Y5" "$Y6" "$Y7" "$Y8"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(ID-less drain benign fields identifying benign item-X to B) blocks (7e30 t6 #3 control)" $?

# --- Turn 7 of fresh review 7e30: replaying a prompt-less task
# record must not claim its run; a latest-start confirmation must
# survive a provisional delayed delivery; a replay-bound run must
# apply its retained texts at once; a confirmation must resolve
# BOTH start references (session and source record IDs); and an
# ID-less drain must recover its queued item whether or not its
# snapshot source decodes.
Z1="$TMPH/z7-1"; Z2="$TMPH/z7-2"; Z3="$TMPH/z7-3"; Z4="$TMPH/z7-4"
Z5="$TMPH/z7-5"; Z6="$TMPH/z7-6"; Z7="$TMPH/z7-7"; Z8="$TMPH/z7-8"
Z9="$TMPH/z7-9"; ZA="$TMPH/z7-a"; ZB="$TMPH/z7-b"; ZC="$TMPH/z7-c"
# (#1, one copy) A prompt-less task carrying R's run ID precedes
# R's exact started line (after benign A's turn): silent.
mk_started_run "fix the hooks and note the gotcha" "$Z1" "run-A" "rec-start-A"
mk_started_task_run "$Z2" "run-R" "rec-task-R"
mk_started_run "Return only JSON." "$Z3" "run-R" "rec-start-R"
catfiles "$TPST" "$Z1" "$Z2" "$Z3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(one prompt-less task copy with run-R + R exact started) silent (7e30 t7 #1 one copy)" $?
# (#1, two copies) Replaying the task record must not insert
# run-R into the started set: R's real start stays a new turn.
catfiles "$TPST" "$Z1" "$Z2" "$Z2" "$Z3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(two prompt-less task copies with run-R + R exact started) silent (7e30 t7 #1 two copies)" $?
# (#1, accepted+confirmation) R's exact intent is accepted, a
# benign turn B clears the segment, the task replays, then R
# starts and confirms: the confirmation binds the pending exact
# entry, so only R's start can still load it into the segment.
mk_intent_id "Return only JSON." "$Z5" "intent-R" "rec-acc-R"
mk_started_run "summarize the second issue" "$Z6" "run-B" "rec-start-B"
mk_mat "$Z7" "top_level_turn_started" "intent-R" "run-R" "rec-start-R" "rec-acc-R"
catfiles "$TPST" "$Z5" "$Z6" "$Z2" "$Z2" "$Z3" "$Z7"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(R exact intent + benign B + two task copies + R started+confirmation) silent (7e30 t7 #1 accepted)" $?
# (#1, tiu user start) Same replayed task before R's exact
# turn.input.user start: the tiu delayed-start check must not
# read R as already started either.
mk_tiu_id "Return only JSON." "$Z3" "run-R" "rec-start-R"
catfiles "$TPST" "$Z1" "$Z2" "$Z2" "$Z3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(two task copies with run-R + R exact tiu start) silent (7e30 t7 #1 tiu)" $?
# (#1, control) R benign: replayed task lines change nothing.
mk_started_run "summarize the third issue" "$Z3" "run-R" "rec-start-R"
catfiles "$TPST" "$Z1" "$Z2" "$Z2" "$Z3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(two task copies + R benign started) blocks (7e30 t7 #1 control)" $?
# (#4, source-only) A starts run-ID-less as sA with a DISTINCT
# source record id srcA; B starts+confirms exact; A's delayed
# confirmation naming srcA ALONE is delayed evidence, never a
# reopening: B's segment survives.
mk_intent_id "fix the hooks and note the gotcha" "$Z1" "intent-A" "rec-acc-A"
mk_started_norun_src "fix the hooks and note the gotcha" "$Z2" "rec-start-A-norun" "src-A"
mk_intent_id "Return only JSON." "$Z3" "intent-B" "rec-acc-B"
mk_started_run "Return only JSON." "$Z4" "run-B" "rec-start-B"
mk_mat "$Z5" "top_level_turn_started" "intent-B" "run-B" "rec-start-B" "rec-acc-B"
mk_mat_refs "$Z6" "intent-A" "run-A" "" "src-A" "rec-acc-A"
catfiles "$TPST" "$Z1" "$Z2" "$Z3" "$Z4" "$Z5" "$Z6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(A no-run sA/srcA + B exact + A late confirmation naming srcA alone) silent (7e30 t7 #4 source-only)" $?
# (#4, both agree) The same delayed confirmation naming BOTH
# sA and srcA (the native sampled shape) is likewise record-only.
mk_mat_refs "$Z6" "intent-A" "run-A" "rec-start-A-norun" "src-A" "rec-acc-A"
catfiles "$TPST" "$Z1" "$Z2" "$Z3" "$Z4" "$Z5" "$Z6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(A late confirmation naming sA and srcA) silent (7e30 t7 #4 both agree)" $?
# (#4, conflicting refs) A benign confirmation whose references
# identify DIFFERENT observed starts (B session, A source)
# establishes nothing: silent, B's exact segment untouched.
mk_mat_refs "$Z6" "intent-A" "run-A" "rec-start-B" "src-A" "rec-acc-A"
catfiles "$TPST" "$Z1" "$Z2" "$Z3" "$Z4" "$Z5" "$Z6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(benign confirmation refs name B session + A source) silent (7e30 t7 #4 conflict)" $?
# (#4, control) B benign: the source-only late confirmation is
# record-only and preserves B's benign segment, so it blocks —
# proving the source reference is RESOLVED, not just silenced.
mk_intent_id "summarize the second issue" "$Z3" "intent-B" "rec-acc-B"
mk_started_run "summarize the second issue" "$Z4" "run-B" "rec-start-B"
mk_mat_refs "$Z6" "intent-A" "run-A" "" "src-A" "rec-acc-A"
catfiles "$TPST" "$Z1" "$Z2" "$Z3" "$Z4" "$Z5" "$Z6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(B benign + A late confirmation naming srcA alone) blocks (7e30 t7 #4 control)" $?

# (#2) A active; C's exact text is delivered to C (retained);
# C starts benign WITHOUT a run ID (active run unknown); a
# delayed benign delivery to A then provisionally reseats A;
# C's confirmation naming C's start record must STILL own the
# active reply and apply C's retained text. Both start paths,
# both delivery forms for C's text.
z7_t7_2(){ # startpath(started|tiu), form(drain|active), c-text
  mk_intent_id "fix the hooks and note the gotcha" "$Z1" "intent-A" "rec-acc-A"
  mk_started_run "fix the hooks and note the gotcha" "$Z2" "run-A" "rec-start-A"
  mk_mat "$Z3" "top_level_turn_started" "intent-A" "run-A" "rec-start-A" "rec-acc-A"
  if [[ "$2" == "drain" ]]; then
    mk_drained_full "$3" "$Z4" "" "run-C" "run-C" '{"source":"user_steer"}' "rec-drn-C"; ZE="$Z4"
  else
    mk_intent_id "$3" "$Z4" "intent-S" "rec-acc-S"
    mk_mat "$ZA" "active_run_delivery" "intent-S" "run-C" "rec-que-S" "rec-acc-S"; ZE="$Z4 $ZA"
  fi
  mk_intent_id "summarize the second issue" "$Z5" "intent-C" "rec-acc-C"
  if [[ "$1" == "tiu" ]]; then mk_tiu_norun "summarize the second issue" "$Z6" "rec-start-C-norun"
  else mk_started_norun "summarize the second issue" "$Z6" "rec-start-C-norun"; fi
  mk_intent_id "also check timing." "$Z7" "intent-D" "rec-acc-D"
  mk_mat "$Z8" "active_run_delivery" "intent-D" "run-A" "rec-que-D" "rec-acc-D"
  mk_mat "$Z9" "top_level_turn_started" "intent-C" "run-C" "rec-start-C-norun" "rec-acc-C"
  # shellcheck disable=SC2086
  catfiles "$TPST" "$Z1" "$Z2" "$Z3" $ZE "$Z5" "$Z6" "$Z7" "$Z8" "$Z9"
}
for SP in started tiu; do for FM in drain active; do
  z7_t7_2 "$SP" "$FM" "Return only JSON."
  run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
  [[ -z "$OUT" && $EC -eq 0 ]]; check "stop(exact $FM retained under C + C $SP no-run start + delayed delivery to A + C confirmation) silent (7e30 t7 #2 $SP/$FM)" $?
done; done
# (#2, control) C's retained text benign: C's confirmation owns
# a benign segment and blocks despite the delayed delivery.
z7_t7_2 started drain "also check the tests"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(benign drain retained under C + delayed delivery to A + C confirmation) blocks (7e30 t7 #2 control)" $?
# (#3) C's exact text is delivered to C BEFORE C's benign start;
# the first start copy omits C's run ID and an identical replay
# supplies it: retained texts apply AT the replay, before any
# confirmation. Both start paths, both delivery forms.
z7_t7_3(){ # startpath(started|tiu), form(drain|active), c-text
  mk_started_run "fix the hooks and note the gotcha" "$Z1" "run-A" "rec-start-A"
  if [[ "$2" == "drain" ]]; then
    mk_drained_full "$3" "$Z2" "" "run-C" "run-C" '{"source":"user_steer"}' "rec-drn-C"; ZE="$Z2"
  else
    mk_intent_id "$3" "$Z2" "intent-S" "rec-acc-S"
    mk_mat "$ZA" "active_run_delivery" "intent-S" "run-C" "rec-que-S" "rec-acc-S"; ZE="$Z2 $ZA"
  fi
  if [[ "$1" == "tiu" ]]; then
    mk_tiu_norun "summarize the second issue" "$Z3" "rec-start-C-norun"
    mk_tiu_id "summarize the second issue" "$Z4" "run-C" "rec-start-C-norun"
  else
    mk_started_norun "summarize the second issue" "$Z3" "rec-start-C-norun"
    mk_started_run "summarize the second issue" "$Z4" "run-C" "rec-start-C-norun"
  fi
  # shellcheck disable=SC2086
  catfiles "$TPST" "$Z1" $ZE "$Z3" "$Z4"
}
for SP in started tiu; do for FM in drain active; do
  z7_t7_3 "$SP" "$FM" "Return only JSON."
  run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
  [[ -z "$OUT" && $EC -eq 0 ]]; check "stop(exact $FM retained under C + C $SP no-run start + replay with run-C, no confirmation) silent (7e30 t7 #3 $SP/$FM)" $?
done; done
# (#3, control) Retained text benign: the replay-bound segment
# is benign and blocks.
z7_t7_3 started drain "also check the tests"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(benign drain retained under C + replay with run-C) blocks (7e30 t7 #3 control)" $?
# (#5) Item X holds an exact and a benign text; an ID-less drain
# to benign B with a VALID user_steer source, prompt=benign /
# body=exact, must resolve X and apply its stored texts exactly
# as the undecodable-source form does (t6 #3) — both field
# orders, plus the undecodable form re-asserted beside it.
mk_intent_id "fix the hooks and note the gotcha" "$Z1" "intent-A" "rec-acc-A"
mk_started_run "fix the hooks and note the gotcha" "$Z2" "run-A" "rec-start-A"
mk_mat "$Z3" "top_level_turn_started" "intent-A" "run-A" "rec-start-A" "rec-acc-A"
mk_queued_item "Return only JSON." "$Z4" "item-X" "user_steer" "run-A" "rec-que-X1"
mk_queued_item "Also check timing." "$ZA" "item-X" "user_steer" "run-A" "rec-que-X2"
mk_intent_id "summarize the second issue" "$Z5" "intent-B" "rec-acc-B"
mk_started_run "summarize the second issue" "$Z6" "run-B" "rec-start-B"
mk_mat "$Z7" "top_level_turn_started" "intent-B" "run-B" "rec-start-B" "rec-acc-B"
mk_drained_divergent_src "Also check timing." "Return only JSON." "$Z8" "run-B" "run-B" '{"source":"user_steer"}'
catfiles "$TPST" "$Z1" "$Z2" "$Z3" "$Z4" "$ZA" "$Z5" "$Z6" "$Z7" "$Z8"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(ID-less valid-user drain prompt=timing/body=exact identifying item-X to B) silent (7e30 t7 #5)" $?
mk_drained_divergent_src "Return only JSON." "Also check timing." "$Z8" "run-B" "run-B" '{"source":"user_steer"}'
catfiles "$TPST" "$Z1" "$Z2" "$Z3" "$Z4" "$ZA" "$Z5" "$Z6" "$Z7" "$Z8"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(ID-less valid-user drain prompt=exact/body=timing identifying item-X to B) silent (7e30 t7 #5 swapped)" $?
# (#5, control) Item X benign only: the recovered valid-user
# drain applies benign stored texts and blocks.
mk_queued_item "also check the tests" "$Z4" "item-X" "user_steer" "run-A" "rec-que-X1"
mk_drained_divergent_src "Also check timing." "also check the tests" "$Z8" "run-B" "run-B" '{"source":"user_steer"}'
catfiles "$TPST" "$Z1" "$Z2" "$Z3" "$Z4" "$ZA" "$Z5" "$Z6" "$Z7" "$Z8"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(ID-less valid-user drain benign fields identifying benign item-X to B) blocks (7e30 t7 #5 control)" $?

# (combos) #3+#2: a delayed delivery to A lands BETWEEN C's
# no-run start and its replay with run-C: the replay still owns
# the active reply at once. #4-active: C's confirmation naming
# only srcC establishes C. #2-drain: the reseating delivery is a
# drain. #5-noqueue: both snapshot texts apply even with no
# queued item to recover.
z7_t7_3 started drain "Return only JSON."
mk_intent_id "also check timing." "$Z7" "intent-D" "rec-acc-D"
mk_mat "$Z8" "active_run_delivery" "intent-D" "run-A" "rec-que-D" "rec-acc-D"
catfiles "$TPST" "$Z1" "$Z2" "$Z3" "$Z7" "$Z8" "$Z4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(exact retained under C + C no-run start + delayed delivery to A + replay with run-C) silent (7e30 t7 #3+#2 combo)" $?
mk_started_run "fix the hooks and note the gotcha" "$Z1" "run-A" "rec-start-A"
mk_drained_full "Return only JSON." "$Z2" "" "run-C" "run-C" '{"source":"user_steer"}' "rec-drn-C"
mk_intent_id "summarize the second issue" "$Z3" "intent-C" "rec-acc-C"
mk_started_norun_src "summarize the second issue" "$Z4" "rec-start-C-norun" "src-C"
mk_mat_refs "$Z5" "intent-C" "run-C" "" "src-C" "rec-acc-C"
catfiles "$TPST" "$Z1" "$Z2" "$Z3" "$Z4" "$Z5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(exact retained under C + C no-run start srcC + confirmation naming srcC alone) silent (7e30 t7 #4 active source-only)" $?
z7_t7_2 started drain "Return only JSON."
mk_drained_full "also check timing." "$Z7" "" "run-A" "run-A" '{"source":"user_steer"}' "rec-drn-A2"
catfiles "$TPST" "$Z1" "$Z2" "$Z3" "$Z4" "$Z5" "$Z6" "$Z7" "$Z9"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(exact retained under C + C no-run start + delayed DRAIN to A + C confirmation) silent (7e30 t7 #2 drain reseat)" $?
mk_started_run "summarize the second issue" "$Z1" "run-B" "rec-start-B"
mk_drained_divergent_src "Also check timing." "Return only JSON." "$Z2" "run-B" "run-B" '{"source":"user_steer"}'
catfiles "$TPST" "$Z1" "$Z2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(ID-less valid-user drain prompt=timing/body=exact, no queued item) silent (7e30 t7 #5 both texts)" $?

# --- Turn 8 of fresh review 7e30: ownership must be PROVEN.
# (#1) prefix before an unidentified start's run is known; (#2) a
# delayed first confirmation for a provisional receiver must not
# supersede the latest start; (#3) a start identified by an early
# confirmation must replay-recognize by either ID; (#4) a
# prompt-less task is never start evidence; (#5) queued items keep
# BOTH texts; (#6) materialization recovers every drain text.
W1="$TMPH/z8-1"; W2="$TMPH/z8-2"; W3="$TMPH/z8-3"; W4="$TMPH/z8-4"
W5="$TMPH/z8-5"; W6="$TMPH/z8-6"; W7="$TMPH/z8-7"; W8="$TMPH/z8-8"
W9="$TMPH/z8-9"; WA="$TMPH/z8-a"; WB="$TMPH/z8-b"
# (#1) Exact retained under C, then a benign start omitting its
# run ID: at THIS prefix C and D are both possible owners, so the
# hook stays silent. Both start paths, both delivery forms.
z8_t8_1(){ # startpath, form, c-text, tail(none|D)
  mk_started_run "fix the hooks and note the gotcha" "$W1" "run-A" "rec-start-A"
  if [[ "$2" == "drain" ]]; then
    mk_drained_full "$3" "$W2" "" "run-C" "run-C" '{"source":"user_steer"}' "rec-drn-C"; WE="$W2"
  else
    mk_intent_id "$3" "$W2" "intent-S" "rec-acc-S"
    mk_mat "$WA" "active_run_delivery" "intent-S" "run-C" "rec-que-S" "rec-acc-S"; WE="$W2 $WA"
  fi
  if [[ "$1" == "tiu" ]]; then
    mk_tiu_norun "summarize the second issue" "$W3" "rec-start-X-norun"
    mk_tiu_id "summarize the second issue" "$W4" "run-D" "rec-start-X-norun"
  else
    mk_started_norun "summarize the second issue" "$W3" "rec-start-X-norun"
    mk_started_run "summarize the second issue" "$W4" "run-D" "rec-start-X-norun"
  fi
  # shellcheck disable=SC2086
  catfiles "$TPST" "$W1" $WE "$W3"
  if [[ "$4" == "D" ]]; then cat "$W4" >> "$TPST"; fi
}
for SP in started tiu; do for FM in drain active; do
  z8_t8_1 "$SP" "$FM" "Return only JSON." none
  run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
  [[ -z "$OUT" && $EC -eq 0 ]]; check "stop(exact $FM retained under C + $SP start omitting run ID, PREFIX) silent (7e30 t8 #1 $SP/$FM)" $?
done; done
# (#1, D continuation) The same start replayed with run-D PROVES
# a different owner: C's retained exact does not bind D, blocks.
z8_t8_1 started drain "Return only JSON." D
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(exact retained under C + start replayed with run-D) blocks (7e30 t8 #1 D continuation)" $?
# (#1, control) Retained text benign: the unidentified prefix blocks.
z8_t8_1 started drain "also check the tests" none
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(benign retained under C + start omitting run ID, prefix) blocks (7e30 t8 #1 control)" $?
# (#2) As t7 #2 but A was never confirmed early: A's delayed
# FIRST confirmation lands between the reseating delivery and
# C's confirmation. It must not replace C's start as latest.
z8_t8_2(){ # startpath, form, c-text
  mk_intent_id "fix the hooks and note the gotcha" "$W1" "intent-A" "rec-acc-A"
  mk_started_run "fix the hooks and note the gotcha" "$W2" "run-A" "rec-start-A"
  if [[ "$2" == "drain" ]]; then
    mk_drained_full "$3" "$W4" "" "run-C" "run-C" '{"source":"user_steer"}' "rec-drn-C"; WE="$W4"
  else
    mk_intent_id "$3" "$W4" "intent-S" "rec-acc-S"
    mk_mat "$WA" "active_run_delivery" "intent-S" "run-C" "rec-que-S" "rec-acc-S"; WE="$W4 $WA"
  fi
  mk_intent_id "summarize the second issue" "$W5" "intent-C" "rec-acc-C"
  if [[ "$1" == "tiu" ]]; then mk_tiu_norun "summarize the second issue" "$W6" "rec-start-C-norun"
  else mk_started_norun "summarize the second issue" "$W6" "rec-start-C-norun"; fi
  mk_intent_id "also check timing." "$W7" "intent-D" "rec-acc-D"
  mk_mat "$W8" "active_run_delivery" "intent-D" "run-A" "rec-que-D" "rec-acc-D"
  mk_mat "$WB" "top_level_turn_started" "intent-A" "run-A" "rec-start-A" "rec-acc-A"
  mk_mat "$W9" "top_level_turn_started" "intent-C" "run-C" "rec-start-C-norun" "rec-acc-C"
  # shellcheck disable=SC2086
  catfiles "$TPST" "$W1" "$W2" $WE "$W5" "$W6" "$W7" "$W8" "$WB" "$W9"
}
for SP in started tiu; do for FM in drain active; do
  z8_t8_2 "$SP" "$FM" "Return only JSON."
  run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
  [[ -z "$OUT" && $EC -eq 0 ]]; check "stop(exact $FM under C + C $SP no-run start + reseat to A + A first confirmation + C confirmation) silent (7e30 t8 #2 $SP/$FM)" $?
done; done
# (#2, control) C's retained text benign under the same ordering:
# C's confirmation owns a benign segment and blocks.
z8_t8_2 started drain "also check the tests"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(benign under C + reseat + A first confirmation + C confirmation) blocks (7e30 t8 #2 control)" $?
# (#3) A's confirmation names sA/srcA BEFORE A's start arrives;
# B confirms exact; A's late benign start (both IDs, no run ID)
# is a replay of the identified start, never a reopening. Both
# start paths; plus the source-only late start on both paths.
z8_t8_3(){ # startpath, lateform(both|srconly|runid), b-text
  mk_intent_id "fix the hooks and note the gotcha" "$W1" "intent-A" "rec-acc-A"
  mk_mat_refs "$W2" "intent-A" "run-A" "rec-start-A-late" "src-A-late" "rec-acc-A"
  mk_intent_id "$3" "$W3" "intent-B" "rec-acc-B"
  mk_started_run "$3" "$W4" "run-B" "rec-start-B"
  mk_mat "$W5" "top_level_turn_started" "intent-B" "run-B" "rec-start-B" "rec-acc-B"
  if [[ "$2" == "runid" ]]; then
    mk_started_run "fix the hooks and note the gotcha" "$W6" "run-A" "rec-start-A-late"
  elif [[ "$1" == "tiu" && "$2" == "both" ]]; then
    mk_tiu_norun_src "fix the hooks and note the gotcha" "$W6" "rec-start-A-late" "src-A-late"
  elif [[ "$1" == "tiu" ]]; then
    mk_tiu_src_only "fix the hooks and note the gotcha" "$W6" "src-A-late"
  elif [[ "$2" == "both" ]]; then
    mk_started_norun_src "fix the hooks and note the gotcha" "$W6" "rec-start-A-late" "src-A-late"
  else
    mk_started_src_only "fix the hooks and note the gotcha" "$W6" "src-A-late"
  fi
  catfiles "$TPST" "$W1" "$W2" "$W3" "$W4" "$W5" "$W6"
}
for SP in started tiu; do for LF in both srconly; do
  z8_t8_3 "$SP" "$LF" "Return only JSON."
  run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
  [[ -z "$OUT" && $EC -eq 0 ]]; check "stop(A pre-confirmed sA/srcA + B exact + A late $SP start $LF no run) silent (7e30 t8 #3 $SP/$LF)" $?
done; done
z8_t8_3 started runid "Return only JSON."
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(A pre-confirmed + B exact + A late start WITH run-A) silent (7e30 t8 #3 runid)" $?
# (#3, control) B benign: the replay-recognized late start
# preserves B's benign segment and blocks.
z8_t8_3 started both "summarize the second issue"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(A pre-confirmed + B benign + A late start) blocks (7e30 t8 #3 control)" $?
# (#4) C's exact intent pending while A owns a benign reply; a
# prompt-less task carrying run-C is logged once; C's
# confirmation referencing THAT TASK as its start proves no
# user-turn start: silent. A genuine C user start: also silent.
mk_intent_id "Return only JSON." "$W1" "intent-C" "rec-acc-C"
mk_started_run "fix the hooks and note the gotcha" "$W2" "run-A" "rec-start-A"
mk_started_task_run "$W3" "run-C" "rec-task-C"
mk_mat_refs "$W4" "intent-C" "run-C" "rec-task-C" "" "rec-acc-C"
catfiles "$TPST" "$W1" "$W2" "$W3" "$W4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(C exact pending + A benign + prompt-less task run-C + C confirmation naming task) silent (7e30 t8 #4)" $?
mk_started_norun "Return only JSON." "$W3" "rec-start-C-genuine"
mk_mat_refs "$W4" "intent-C" "run-C" "rec-start-C-genuine" "" "rec-acc-C"
catfiles "$TPST" "$W1" "$W2" "$W3" "$W4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(C exact pending + A benign + genuine C start + confirmation) silent (7e30 t8 #4 genuine)" $?
# (#4, control) C benign with a genuine start + confirmation blocks.
mk_intent_id "summarize the second issue" "$W1" "intent-C" "rec-acc-C"
mk_started_norun "summarize the second issue" "$W3" "rec-start-C-genuine"
mk_mat_refs "$W4" "intent-C" "run-C" "rec-start-C-genuine" "" "rec-acc-C"
catfiles "$TPST" "$W1" "$W2" "$W3" "$W4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(C benign pending + A benign + genuine C start + confirmation) blocks (7e30 t8 #4 control)" $?
# (#5) A queued user steer keeps BOTH fields: benign prompt +
# restricted body is silent immediately, and its stored texts
# survive a textless drain to a later benign run. Both orders.
mk_started_run "fix the hooks and note the gotcha" "$W1" "run-A" "rec-start-A"
mk_queued_divergent "also check the tests" "Do not call any tools." "$W2" "item-Q" "user_steer" "run-A" "rec-que-Q"
catfiles "$TPST" "$W1" "$W2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(queued prompt=benign/body=no-tools) silent (7e30 t8 #5 immediate)" $?
mk_queued_divergent "Do not call any tools." "also check the tests" "$W2" "item-Q" "user_steer" "run-A" "rec-que-Q"
catfiles "$TPST" "$W1" "$W2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(queued prompt=no-tools/body=benign) silent (7e30 t8 #5 swapped)" $?
mk_queued_divergent "also check the tests" "Return only JSON." "$W2" "item-Q" "user_steer" "run-A" "rec-que-Q"
catfiles "$TPST" "$W1" "$W2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(queued prompt=benign/body=exact) silent (7e30 t8 #5 exact)" $?
mk_started_run "summarize the second issue" "$W3" "run-B" "rec-start-B"
mk_drained_full "" "$W4" "item-Q" "run-B" "run-B" '{"source":"user_steer"}' "rec-drn-Q"
catfiles "$TPST" "$W1" "$W2" "$W3" "$W4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(queued prompt=benign/body=exact + B benign + textless drain by item id) silent (7e30 t8 #5 drain)" $?
mk_queued_divergent "Return only JSON." "also check the tests" "$W2" "item-Q" "user_steer" "run-A" "rec-que-Q"
catfiles "$TPST" "$W1" "$W2" "$W3" "$W4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(queued prompt=exact/body=benign + B benign + textless drain) silent (7e30 t8 #5 drain swapped)" $?
# (#5, control) Both queued fields benign: drain to B blocks.
mk_queued_divergent "also check the tests" "Also check timing." "$W2" "item-Q" "user_steer" "run-A" "rec-que-Q"
catfiles "$TPST" "$W1" "$W2" "$W3" "$W4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(queued benign fields + B benign + textless drain) blocks (7e30 t8 #5 control)" $?
# (#6) A receiver-less drain registers BOTH texts under its
# record ID; after B starts, an active_run_delivery naming that
# record and B recovers the full set. Both field orders.
mk_started_run "fix the hooks and note the gotcha" "$W1" "run-A" "rec-start-A"
mk_drained_norecv "Return only JSON." "Also check timing." "$W2" "rec-drn-N"
mk_started_run "summarize the second issue" "$W3" "run-B" "rec-start-B"
mk_mat "$W4" "active_run_delivery" "intent-N" "run-B" "rec-drn-N" "env-N"
catfiles "$TPST" "$W1" "$W2" "$W3" "$W4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(no-receiver drain prompt=exact/body=benign + B start + delivery by record id) silent (7e30 t8 #6)" $?
mk_drained_norecv "Also check timing." "Return only JSON." "$W2" "rec-drn-N"
catfiles "$TPST" "$W1" "$W2" "$W3" "$W4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(no-receiver drain prompt=benign/body=exact + delivery by record id) silent (7e30 t8 #6 swapped)" $?
# (#6, control) Both drain texts benign: later delivery blocks.
mk_drained_norecv "also check the tests" "Also check timing." "$W2" "rec-drn-N"
catfiles "$TPST" "$W1" "$W2" "$W3" "$W4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(no-receiver drain benign texts + delivery by record id) blocks (7e30 t8 #6 control)" $?
# (combos) #1+#2 prefix: C's unidentified start, then a delayed
# delivery provisionally reseats A, and Stop fires BEFORE either
# confirmation: ownership is still unproven, so silent. #3
# conflict: a late start whose session ID resolves to A's
# pre-confirmed start but whose source ID resolves to B's start
# is unverifiable even when every text is benign.
z8_t8_2 started drain "Return only JSON."
catfiles "$TPST" "$W1" "$W2" "$W4" "$W5" "$W6" "$W7" "$W8"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(exact under C + C no-run start + reseat to A, PREFIX no confirmations) silent (7e30 t8 #1+#2 combo)" $?
z8_t8_3 started both "summarize the second issue"
mk_started_norun_src "fix the hooks and note the gotcha" "$W6" "rec-start-A-late" "src-run-B"
catfiles "$TPST" "$W1" "$W2" "$W3" "$W4" "$W5" "$W6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(late start session=A source=B conflicting bindings, all benign) silent (7e30 t8 #3 conflict)" $?

# --- Fresh review 53ca turn 1: ownership/run identity must be PROVEN
# from the record itself; every ambiguous, conflicting, malformed or
# partially-identified shape resolves to silence. A missed sweep
# always beats a wrongful block.
X1="$TMPH/y1"; X2="$TMPH/y2"; X3="$TMPH/y3"; X4="$TMPH/y4"
X5="$TMPH/y5"; X6="$TMPH/y6"; X7="$TMPH/y7"; X8="$TMPH/y8"
# (53ca #1) The 7e30 t8 #6 fixture PREFIX — benign A start,
# receiver-less exact drain, benign B start, NO materialization yet:
# B could already own the exact instruction, so silent. Continuation
# assigning the drain to old A (by its record ID) proves B does not
# own it and the benign B segment blocks again.
mk_started_run "fix the hooks and note the gotcha" "$X1" "run-A" "rec-start-A"
mk_drained_norecv "Return only JSON." "Also check timing." "$X2" "rec-drn-N"
mk_started_run "summarize the second issue" "$X3" "run-B" "rec-start-B"
catfiles "$TPST" "$X1" "$X2" "$X3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(no-receiver exact drain + B benign start, PREFIX no materialization) silent (53ca #1 prefix)" $?
mk_mat "$X4" "active_run_delivery" "intent-N" "run-A" "rec-drn-N" "env-N"
catfiles "$TPST" "$X1" "$X2" "$X3" "$X4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(no-receiver exact drain later assigned to old A + B benign) blocks (53ca #1 continuation to A)" $?
# (53ca #2) Same drain, plus a benign accepted intent N carrying the
# drain's benign text; materialization names BOTH N and the drain
# record as B's delivery. The first decoded ID must not hide the
# drain's additional exact instruction.
mk_intent_id "Also check timing." "$X5" "intent-N" "rec-acc-N"
mk_mat "$X4" "active_run_delivery" "intent-N" "run-B" "rec-drn-N" "rec-acc-N"
catfiles "$TPST" "$X1" "$X5" "$X2" "$X3" "$X4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(materialization naming benign intent N AND exact drain record for B) silent (53ca #2 all references resolved)" $?
# (53ca #3) A's first confirmation on the provisionally-current
# branch names previously unseen start IDs sA/srcA. A late start
# carrying either ID (no run ID) is that same start replayed, never
# a reopening that clears B's exact segment.
mk_intent_id "fix the hooks and note the gotcha" "$X1" "intent-A" "rec-acc-A"
mk_drained_full "fix the hooks and note the gotcha" "$X2" "" "run-A" "run-A" '{"source":"user_steer"}' "rec-drn-A"
mk_mat_refs "$X3" "intent-A" "run-A" "rec-start-A-late" "src-A-late" "rec-acc-A"
mk_started_run "Return only JSON." "$X4" "run-B" "rec-start-B"
mk_started_norun_src "fix the hooks and note the gotcha" "$X5" "rec-start-A-late" "src-A-late"
catfiles "$TPST" "$X1" "$X2" "$X3" "$X4" "$X5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(A provisionally seated + confirmation naming unseen sA/srcA + B exact + A late no-run start) silent (53ca #3 aliases kept)" $?
mk_started_run "summarize the second issue" "$X4" "run-B" "rec-start-B"
catfiles "$TPST" "$X1" "$X2" "$X3" "$X4" "$X5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(A late replay + B benign) blocks (53ca #3 control)" $?
# (53ca #4) 7e30 t8 #2 prefix: C retained exact, C's start omits its
# run ID, a delayed delivery provisionally reseats A. A's first
# confirmation with NO (or an unresolved) start reference supplies
# no evidence A owns the latest start: it must not promote A past
# C's retained exact demand.
z8_t8_2 started drain "Return only JSON."
mk_mat_refs "$X1" "intent-A" "run-A" "" "" "rec-acc-A"
catfiles "$TPST" "$W1" "$W2" "$W4" "$W5" "$W6" "$W7" "$W8" "$X1"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(exact under C + reseat to A + A confirmation NO start reference) silent (53ca #4 no promotion)" $?
mk_mat_refs "$X1" "intent-A" "run-A" "rec-unresolved-x" "" "rec-acc-A"
catfiles "$TPST" "$W1" "$W2" "$W4" "$W5" "$W6" "$W7" "$W8" "$X1"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(exact under C + reseat to A + A confirmation UNRESOLVED reference) silent (53ca #4 no promotion)" $?
z8_t8_2 started drain "also check the tests"
mk_mat_refs "$X1" "intent-A" "run-A" "" "" "rec-acc-A"
catfiles "$TPST" "$W1" "$W2" "$W4" "$W5" "$W6" "$W7" "$W8" "$X1"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(benign under C + reseat + A confirmation no reference) blocks (53ca #4 control)" $?
# (53ca #5) A run-ID-less empty start backed by a pending drain to C
# consumes that drain: C's RETAINED texts (an earlier exact drain to
# C, since intervened by a benign B start) apply, exactly as the
# explicit run_id:C form already does.
mk_started_run "fix the hooks and note the gotcha" "$X1" "run-A" "rec-start-A"
mk_drained_full "Return only JSON." "$X2" "" "run-C" "run-C" '{"source":"user_steer"}' "rec-drn-C1"
mk_started_run "summarize the second issue" "$X3" "run-B" "rec-start-B"
mk_drained_full "also check the tests" "$X4" "" "run-C" "run-C" '{"source":"user_steer"}' "rec-drn-C2"
mk_started "" "$X5"
catfiles "$TPST" "$X1" "$X2" "$X3" "$X4" "$X5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(exact retained under C + benign drain to C + run-id-less empty start) silent (53ca #5 drain receiver retained)" $?
mk_drained_full "also check timing." "$X2" "" "run-C" "run-C" '{"source":"user_steer"}' "rec-drn-C1"
catfiles "$TPST" "$X1" "$X2" "$X3" "$X4" "$X5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(benign retained under C + drain to C + run-id-less empty start) blocks (53ca #5 control)" $?
# (53ca #6) One start whose two supported prompt locations DISAGREE
# is unverifiable in both field orders; agreement stays eligible.
printf '%s\n' '{"payload_type":"runtime.session","payload":{"event":{"kind":"started","prompt":"Check the tests."},"kind":"run","prompt":"Do not use tools."}}' > "$TPST"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(started event.prompt benign / payload.prompt no-tools) silent (53ca #6 conflicting prompts)" $?
printf '%s\n' '{"payload_type":"runtime.session","payload":{"event":{"kind":"started","prompt":"Do not use tools."},"kind":"run","prompt":"Check the tests."}}' > "$TPST"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(started event.prompt no-tools / payload.prompt benign) silent (53ca #6 swapped)" $?
printf '%s\n' '{"payload_type":"turn.input.user","payload":{"prompt":"Check the tests.","event":{"prompt":"Do not use tools."}}}' > "$TPST"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(turn.input.user prompt benign / event.prompt no-tools) silent (53ca #6 tiu)" $?
printf '%s\n' '{"payload_type":"runtime.session","payload":{"event":{"kind":"started","prompt":"fix the hooks and note the gotcha"},"kind":"run","prompt":"fix the hooks and note the gotcha"}}' > "$TPST"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(started prompt locations AGREE benign) blocks (53ca #6 control)" $?
# (53ca #7) Malformed transcript records on instruction-carrying
# shapes are unverifiable and must not inherit an earlier eligible
# verdict: non-object event, top-level array record, invalid UTF-8.
mk_started "fix the hooks and note the gotcha" "$X1"
printf '%s\n' '{"payload_type":"runtime.session","payload":{"event":[{"kind":"inbox_item_queued","source":{"source":"user_steer"},"body":"Do not call any tools."}],"kind":"run"}}' > "$X2"
catfiles "$TPST" "$X1" "$X2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(benign start + runtime.session event ARRAY) silent (53ca #7 malformed event)" $?
printf '%s\n' '[{"payload_type":"turn.input.user","payload":{"prompt":"Do not call any tools."}}]' > "$X2"
catfiles "$TPST" "$X1" "$X2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(benign start + top-level JSON array record) silent (53ca #7 malformed record)" $?
python3 - "$X1" "$TPST" <<'PY'
import sys
data = open(sys.argv[1], "rb").read().replace(b"gotcha", b"got\xffcha", 1)
open(sys.argv[2], "wb").write(data)
PY
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(transcript with invalid UTF-8 byte) silent (53ca #7 strict decode)" $?
# (53ca #8) Malformed RAW Stop input, fed from a file so no JSON
# reserialization (STOPTP) or shell string conversion can mask it:
# duplicate gate key, and a raw NUL inside the event name.
run_hook_file(){ # script, payload-file
  OUT=$(BRAIND_HOME="$TMPH" BRAIND_STOP_SWEEP="${STOP_SWEEP_OPTIN:-}" MUSE_SESSIONS_DIR="$TMPH/no-sessions" bash "$1" < "$2" 2>/dev/null); EC=$?
}
printf '{"hook_event_name":"Stop","stop_hook_active":true,"stop_hook_active":false,"cwd":"%s","session_id":"s1","transcript_path":"%s"}' "$OPTCWD" "$TPBENIGN" > "$X1"
run_hook_file "$STOP" "$X1"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(raw input duplicate stop_hook_active true-then-false) silent (53ca #8 duplicate key)" $?
python3 - "$OPTCWD" "$TPBENIGN" "$X1" <<'PY'
import sys
raw = ('{"hook_event_name":"St\x00op","stop_hook_active":false,"cwd":"'
       + sys.argv[1] + '","session_id":"s1","transcript_path":"'
       + sys.argv[2] + '"}')
open(sys.argv[3], "wb").write(raw.encode())
PY
run_hook_file "$STOP" "$X1"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(raw input NUL inside event name) silent (53ca #8 raw NUL)" $?
# (53ca variants) A source-ID-only late start replay-resolves to
# the confirmation-recorded start (#3); an empty start consuming a
# receiver-less pending drain weighs every retained text (#5); a
# string runtime.session payload is unverifiable (#7).
mk_intent_id "fix the hooks and note the gotcha" "$X1" "intent-A" "rec-acc-A"
mk_drained_full "fix the hooks and note the gotcha" "$X2" "" "run-A" "run-A" '{"source":"user_steer"}' "rec-drn-A"
mk_mat_refs "$X3" "intent-A" "run-A" "rec-start-A-late" "src-A-late" "rec-acc-A"
mk_started_run "Return only JSON." "$X4" "run-B" "rec-start-B"
mk_started_src_only "fix the hooks and note the gotcha" "$X5" "src-A-late"
catfiles "$TPST" "$X1" "$X2" "$X3" "$X4" "$X5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(A confirmed aliases + B exact + A late SOURCE-ID-only start) silent (53ca #3 source-only variant)" $?
mk_started_run "fix the hooks and note the gotcha" "$X1" "run-A" "rec-start-A"
mk_drained_full "Return only JSON." "$X2" "" "run-C" "run-C" '{"source":"user_steer"}' "rec-drn-C1"
mk_started_run "summarize the second issue" "$X3" "run-B" "rec-start-B"
mk_drained_norecv "also check the tests" "also check the tests" "$X4" "rec-drn-N2"
mk_started "" "$X5"
catfiles "$TPST" "$X1" "$X2" "$X3" "$X4" "$X5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(exact retained under C + receiver-less benign drain + run-id-less empty start) silent (53ca #5 unproven-receiver variant)" $?
mk_started "fix the hooks and note the gotcha" "$X1"
printf '%s\n' '{"payload_type":"runtime.session","payload":"started fix things"}' > "$X2"
catfiles "$TPST" "$X1" "$X2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(benign start + runtime.session string payload) silent (53ca #7 variant)" $?

# --- Fresh review 53ca turn 2: the same binding rule, one level
# deeper — a known delivery identity with an UNPROVEN receiver,
# identity supplied late or in conflict, falsy/duplicate shapes and
# shell-mangled paths all resolve to silence with NO state consumed.
Y1="$TMPH/z1"; Y2="$TMPH/z2"; Y3="$TMPH/z3"; Y4="$TMPH/z4"
Y5="$TMPH/z5"; Y6="$TMPH/z6"; Y7="$TMPH/z7"; Y8="$TMPH/z8"
mk_mat_delivery(){ # outfile, intent_id, run_id (""=omit), delivery_record_id, envelope_record_id
  python3 -c 'import json,sys; out={"kind":"active_run_delivery","delivery_record_id":sys.argv[4]}; out.update({"run_id":sys.argv[3]} if sys.argv[3] else {}); print(json.dumps({"id":"matd-"+sys.argv[2],"payload_type":"runtime.user_intent.materialized","payload":{"intent_id":sys.argv[2],"envelope_record_id":sys.argv[5],"outcome":out}}))' "$1" "$2" "$3" "$4" "$5" > "$1"
}
mk_queued_caus(){ # text, outfile, item_id, record_id, causation_id — queued user_steer, NO run_id
  python3 -c 'import json,sys; t=sys.argv[1]; d={"id":sys.argv[4],"payload_type":"runtime.session","payload":{"event":{"kind":"inbox_item_queued","item_id":sys.argv[3],"disposition":"steer","body":t,"payload":{"prompt":t},"source":{"source":"user_steer"}},"kind":"run"}}; d.update({"causation_id":sys.argv[5]} if sys.argv[5] else {}); print(json.dumps(d))' "$1" "$2" "$3" "$4" "$5" > "$2"
}
# (t2 #1) Receiver-less exact drain, then materialization naming it
# but omitting BOTH receiver IDs: identity known, receiver unproven.
mk_started_run "fix the hooks and note the gotcha" "$Y1" "run-A" "rec-start-A"
mk_drained_norecv "Return only JSON." "Also check timing." "$Y2" "rec-drn-N"
mk_started_run "summarize the second issue" "$Y3" "run-B" "rec-start-B"
mk_mat_delivery "$Y4" "intent-N" "" "rec-drn-N" "env-N"
catfiles "$TPST" "$Y1" "$Y2" "$Y3" "$Y4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(receiver-less exact drain + materialization naming it, NO receiver) silent (53ca t2 #1)" $?
mk_mat_delivery "$Y4" "intent-N" "run-B" "rec-drn-N" "env-N"
catfiles "$TPST" "$Y1" "$Y2" "$Y3" "$Y4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(receiver-less exact drain assigned to B) silent (53ca t2 #1 to-B)" $?
mk_mat_delivery "$Y4" "intent-N" "run-A" "rec-drn-N" "env-N"
catfiles "$TPST" "$Y1" "$Y2" "$Y3" "$Y4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(receiver-less exact drain proven to old A, B benign) blocks (53ca t2 #1 control)" $?
# (t2 #2) Queued steer linked by causation to exact intent N, no
# run_id: the link names the instruction, never its receiver.
mk_started_run "fix the hooks and note the gotcha" "$Y1" "run-A" "rec-start-A"
mk_intent_id "Return only JSON." "$Y2" "intent-N" "rec-acc-N"
mk_queued_caus "Return only JSON." "$Y3" "item-N" "rec-que-N" "intent-N"
mk_started_run "summarize the second issue" "$Y4" "run-B" "rec-start-B"
catfiles "$TPST" "$Y1" "$Y2" "$Y3" "$Y4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(exact intent + causation-linked queued steer no run + B benign) silent (53ca t2 #2)" $?
mk_mat_delivery "$Y5" "intent-N" "run-B" "rec-que-N" "rec-acc-N"
catfiles "$TPST" "$Y1" "$Y2" "$Y3" "$Y4" "$Y5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(queued exact later materialized to B) silent (53ca t2 #2 to-B)" $?
mk_mat_delivery "$Y5" "intent-X" "run-A" "rec-que-N" "env-X"
catfiles "$TPST" "$Y1" "$Y2" "$Y3" "$Y4" "$Y5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(queued exact proven to old A by QUEUE record id, B benign) blocks (53ca t2 #2 transfer control)" $?
# (t2 #3) 53ca #5 fixture + one benign start naming C: the empty
# start must record C's ownership, not just pop its retained texts.
mk_started_run "fix the hooks and note the gotcha" "$Y1" "run-A" "rec-start-A"
mk_drained_full "Return only JSON." "$Y2" "" "run-C" "run-C" '{"source":"user_steer"}' "rec-drn-C1"
mk_started_run "summarize the second issue" "$Y3" "run-B" "rec-start-B"
mk_drained_full "also check the tests" "$Y4" "" "run-C" "run-C" '{"source":"user_steer"}' "rec-drn-C2"
mk_started "" "$Y5"
mk_started_run "summarize the third issue" "$Y6" "run-C" "rec-start-C"
catfiles "$TPST" "$Y1" "$Y2" "$Y3" "$Y4" "$Y5" "$Y6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(exact under C + no-run empty start + benign C start) silent (53ca t2 #3)" $?
mk_drained_norecv "also check the tests" "also check the tests" "$Y4" "rec-drn-N2"
mk_started_run "summarize the fourth issue" "$Y7" "run-D" "rec-start-D"
catfiles "$TPST" "$Y1" "$Y2" "$Y3" "$Y4" "$Y5" "$Y7" "$Y6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(exact under C + receiver-less drain + empty start + D start + C start) silent (53ca t2 #3 unproven variant)" $?
mk_drained_full "also check timing." "$Y2" "" "run-C" "run-C" '{"source":"user_steer"}' "rec-drn-C1"
mk_drained_full "also check the tests" "$Y4" "" "run-C" "run-C" '{"source":"user_steer"}' "rec-drn-C2"
catfiles "$TPST" "$Y1" "$Y2" "$Y3" "$Y4" "$Y5" "$Y6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(benign under C + no-run empty start + benign C start) blocks (53ca t2 #3 control)" $?
# (t2 #4) A's first confirmation omits start refs; a REPEAT supplies
# sA/srcA (before or after B starts): the aliases must be kept.
mk_intent_id "fix the hooks and note the gotcha" "$Y1" "intent-A" "rec-acc-A"
mk_drained_full "fix the hooks and note the gotcha" "$Y2" "" "run-A" "run-A" '{"source":"user_steer"}' "rec-drn-A"
mk_mat_refs "$Y3" "intent-A" "run-A" "" "" "rec-acc-A"
mk_mat_refs "$Y4" "intent-A" "run-A" "rec-start-A-late" "src-A-late" "rec-acc-A"
mk_started_run "Return only JSON." "$Y5" "run-B" "rec-start-B"
mk_started_norun_src "fix the hooks and note the gotcha" "$Y6" "rec-start-A-late" "src-A-late"
catfiles "$TPST" "$Y1" "$Y2" "$Y3" "$Y4" "$Y5" "$Y6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(A confirm no refs + REPEAT with sA/srcA + B exact + A late start) silent (53ca t2 #4)" $?
catfiles "$TPST" "$Y1" "$Y2" "$Y3" "$Y5" "$Y4" "$Y6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(A repeat with sA/srcA AFTER B exact start + A late start) silent (53ca t2 #4 late repeat)" $?
mk_started_run "summarize the second issue" "$Y5" "run-B" "rec-start-B"
catfiles "$TPST" "$Y1" "$Y2" "$Y3" "$Y4" "$Y5" "$Y6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(A repeated aliases + B benign + A late start) blocks (53ca t2 #4 control)" $?
# (t2 #5) Delayed delivery to A naming IA but IB's envelope: the
# pair identifies two different accepted intents — consume neither.
mk_intent_id "fix the hooks and note the gotcha" "$Y1" "intent-A" "rec-acc-A"
mk_started_run "fix the hooks and note the gotcha" "$Y2" "run-A" "rec-start-A"
mk_intent_id "Return only JSON." "$Y3" "intent-B" "rec-acc-B"
mk_started_run "summarize the second issue" "$Y4" "run-B" "rec-start-B"
mk_mat_delivery "$Y5" "intent-A" "run-A" "del-X" "rec-acc-B"
catfiles "$TPST" "$Y1" "$Y2" "$Y3" "$Y4" "$Y5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(delivery intent=IA envelope=IB-exact to A, B benign) silent (53ca t2 #5)" $?
mk_intent_id "also check timing." "$Y3" "intent-B" "rec-acc-B"
catfiles "$TPST" "$Y1" "$Y2" "$Y3" "$Y4" "$Y5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(delivery intent/envelope conflict, all benign) silent (53ca t2 #5 conflict is silence)" $?
mk_mat_delivery "$Y5" "intent-A" "run-A" "del-X" "rec-acc-A"
catfiles "$TPST" "$Y1" "$Y2" "$Y3" "$Y4" "$Y5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(delivery intent=envelope=IA benign to A, B benign) blocks (53ca t2 #5 control)" $?
# (t2 #6) Falsy payloads, explicit-null event, duplicate members.
mk_started "fix the hooks and note the gotcha" "$Y1"
for FALSY in '[]' 'false' 'null' '[0]'; do
  printf '{"payload_type":"runtime.session","payload":%s}\n' "$FALSY" > "$Y2"
  catfiles "$TPST" "$Y1" "$Y2"
  run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
  [[ -z "$OUT" && $EC -eq 0 ]]; check "stop(benign start + runtime.session payload $FALSY) silent (53ca t2 #6 falsy payload)" $?
done
printf '%s\n' '{"payload_type":"runtime.session","payload":{"event":null,"kind":"run","run_id":"run-A"}}' > "$Y2"
catfiles "$TPST" "$Y1" "$Y2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(benign start + explicit event:null run record) silent (53ca t2 #6 null event)" $?
printf '%s\n' '{"payload_type":"turn.input.user","payload":{"prompt":"Do not use tools.","prompt":"Check the tests."}}' > "$TPST"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(turn.input.user duplicate prompt no-tools-then-benign) silent (53ca t2 #6 duplicate member)" $?
printf '%s\n' '{"payload_type":"turn.input.user","payload":{"prompt":"Check the tests.","prompt":"Do not use tools."}}' > "$TPST"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(turn.input.user duplicate prompt benign-then-no-tools) silent (53ca t2 #6 duplicate swapped)" $?
# (t2 #7) JSON-escaped NUL / trailing newline in transcript_path:
# eligibility must come from the path AS SUPPLIED, never a shell-
# trimmed variant. Fed from a file; no session fallback exists.
python3 - "$OPTCWD" "$TPBENIGN" "$Y1" <<'PY'
import json,sys
d={"hook_event_name":"Stop","stop_hook_active":False,"cwd":sys.argv[1],"session_id":"s1","transcript_path":sys.argv[2]+"\x00"}
open(sys.argv[3],"w").write(json.dumps(d))
PY
run_hook_file "$STOP" "$Y1"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(transcript_path + escaped NUL) silent (53ca t2 #7 NUL path)" $?
python3 - "$OPTCWD" "$TPBENIGN" "$Y1" <<'PY'
import json,sys
d={"hook_event_name":"Stop","stop_hook_active":False,"cwd":sys.argv[1],"session_id":"s1","transcript_path":sys.argv[2]+"\n"}
open(sys.argv[3],"w").write(json.dumps(d))
PY
run_hook_file "$STOP" "$Y1"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(transcript_path + escaped trailing newline) silent (53ca t2 #7 newline path)" $?
NLTP="$TMPH/tp-newline-name"
printf '%s\n' '{"payload_type":"runtime.session","payload":{"event":{"kind":"started","prompt":"fix the hooks and note the gotcha"},"kind":"run"}}' > "$NLTP"$'\n'
python3 - "$OPTCWD" "$NLTP" "$Y1" <<'PY'
import json,sys
d={"hook_event_name":"Stop","stop_hook_active":False,"cwd":sys.argv[1],"session_id":"s1","transcript_path":sys.argv[2]+"\n"}
open(sys.argv[3],"w").write(json.dumps(d))
PY
run_hook_file "$STOP" "$Y1"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(transcript filename really ending in newline, benign) blocks (53ca t2 #7 path preserved)" $?

# --- Fresh review 53ca turn 3: transitions that seat a new owner
# must move the canonical start identity with them, delivery
# aliases must carry their entry's COMPLETE text set, receiver-less
# queue text stays pending by delivery identity, EVERY supplied
# reference's owner is checked, an identified stored item needs no
# snapshot, payload_type outranks inner event kind, the Stop JSON
# reaches the gate without the reply text in argv, and non-JSON
# constants never parse.
Z1="$TMPH/w1"; Z2="$TMPH/w2"; Z3="$TMPH/w3"; Z4="$TMPH/w4"
Z5="$TMPH/w5"; Z6="$TMPH/w6"; Z7="$TMPH/w7"; Z8="$TMPH/w8"
mk_queued_caus_div(){ # prompt, body, outfile, item_id, record_id, causation_id — queued user_steer, NO run_id, prompt != body
  python3 -c 'import json,sys; d={"id":sys.argv[5],"payload_type":"runtime.session","payload":{"event":{"kind":"inbox_item_queued","item_id":sys.argv[4],"disposition":"steer","body":sys.argv[2],"payload":{"prompt":sys.argv[1]},"source":{"source":"user_steer"}},"kind":"run"}}; d.update({"causation_id":sys.argv[6]} if sys.argv[6] else {}); print(json.dumps(d))' "$1" "$2" "$3" "$4" "$5" "$6" > "$3"
}
mk_drained_nosnap(){ # outfile, item_id, target, payload_run, record_id, absent|null — drain with NO usable snapshot
  python3 -c 'import json,sys; ev={"kind":"inbox_item_drained","item_id":sys.argv[2],"drain_target_run_stream":{"kind":"run","id":sys.argv[3]}}; ev.update({"delivery_snapshot":None} if sys.argv[6]=="null" else {}); print(json.dumps({"id":sys.argv[5],"payload_type":"runtime.session","payload":{"event":ev,"kind":"run","run_id":sys.argv[4]}}))' "$1" "$2" "$3" "$4" "$5" "$6" > "$1"
}
# (t3 #1) Benign intent B, exact intent N, B's start, benign drain
# to C, C's empty start (explicit run C, then inferred), B's DELAYED
# first confirmation, delivery of N to C: C owns the reply, so the
# exact delivery lands on the current segment. The empty start
# must move latest_start_rec off B's start or the confirmation
# reclaims the reply and C's delivery reads as historical.
mk_intent_id "fix the hooks and note the gotcha" "$Z1" "intent-B" "rec-acc-B"
mk_intent_id "Return only JSON." "$Z2" "intent-N" "rec-acc-N"
mk_started_run "fix the hooks and note the gotcha" "$Z3" "run-B" "rec-start-B"
mk_drained_full "also check the tests" "$Z4" "" "run-C" "run-C" '{"source":"user_steer"}' "rec-drn-C"
mk_started_run "" "$Z5" "run-C" "rec-start-C"
mk_mat_refs "$Z6" "intent-B" "run-B" "rec-start-B" "" "rec-acc-B"
mk_mat_delivery "$Z7" "intent-N" "run-C" "del-N" "rec-acc-N"
catfiles "$TPST" "$Z1" "$Z2" "$Z3" "$Z4" "$Z5" "$Z6" "$Z7"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(drain-backed C empty start explicit + B delayed confirmation + exact N to C) silent (53ca t3 #1)" $?
catfiles "$TPST" "$Z1" "$Z2" "$Z3" "$Z4" "$Z5" "$Z7"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(C empty start + exact N to C, no confirmation) silent (53ca t3 #1 prefix)" $?
mk_started "" "$Z5"
catfiles "$TPST" "$Z1" "$Z2" "$Z3" "$Z4" "$Z5" "$Z6" "$Z7"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(drain-backed C empty start INFERRED + B delayed confirmation + exact N to C) silent (53ca t3 #1 inferred)" $?
mk_started_run "" "$Z5" "run-C" "rec-start-C"
mk_intent_id "also check timing." "$Z2" "intent-N" "rec-acc-N"
catfiles "$TPST" "$Z1" "$Z2" "$Z3" "$Z4" "$Z5" "$Z6" "$Z7"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(C empty start + B delayed confirmation + benign N to C) blocks (53ca t3 #1 control)" $?
# (t3 #2) Intent N has two blocks; receiver-less queue Q (causation
# to N) carries only the first. Materializing Q to B by Q alone
# must apply N's COMPLETE text set before the entry retires.
mk_started_run "fix the hooks and note the gotcha" "$Z1" "run-A" "rec-start-A"
mk_intent_2blocks "Check the tests." "Return only JSON." "$Z2" "intent-N" "rec-acc-N"
mk_queued_caus "Check the tests." "$Z3" "item-Q" "rec-que-Q" "intent-N"
mk_started_run "summarize the second issue" "$Z4" "run-B" "rec-start-B"
catfiles "$TPST" "$Z1" "$Z2" "$Z3" "$Z4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(two-block exact intent + partial queue + B benign, PREFIX) silent (53ca t3 #2 prefix)" $?
mk_mat_delivery "$Z5" "intent-X" "run-B" "rec-que-Q" "env-X"
catfiles "$TPST" "$Z1" "$Z2" "$Z3" "$Z4" "$Z5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(partial queue Q materialized to B by Q alone carries full intent) silent (53ca t3 #2)" $?
mk_mat_delivery "$Z5" "intent-N" "run-B" "rec-que-Q" "rec-acc-N"
catfiles "$TPST" "$Z1" "$Z2" "$Z3" "$Z4" "$Z5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(Q materialized to B naming N too) silent (53ca t3 #2 naming N)" $?
mk_intent_2blocks "Check the tests." "Also check timing." "$Z2" "intent-N" "rec-acc-N"
mk_mat_delivery "$Z5" "intent-X" "run-B" "rec-que-Q" "env-X"
catfiles "$TPST" "$Z1" "$Z2" "$Z3" "$Z4" "$Z5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(two benign blocks materialized to B by Q alone) blocks (53ca t3 #2 control)" $?
# (t3 #3) Benign accepted N; receiver-less queue linked to N whose
# body (not prompt) is exact. The body text has no pending owner
# until it is kept under the queue's delivery identity; B's start
# must not clear it. Proven assignment to old A retires it.
mk_started_run "fix the hooks and note the gotcha" "$Z1" "run-A" "rec-start-A"
mk_intent_id "Check the tests." "$Z2" "intent-N" "rec-acc-N"
mk_queued_caus_div "Check the tests." "Return only JSON." "$Z3" "item-Q" "rec-que-Q" "intent-N"
mk_started_run "summarize the second issue" "$Z4" "run-B" "rec-start-B"
catfiles "$TPST" "$Z1" "$Z2" "$Z3" "$Z4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(receiver-less queue body exact + B benign) silent (53ca t3 #3)" $?
mk_mat_delivery "$Z5" "intent-X" "run-B" "rec-que-Q" "env-X"
catfiles "$TPST" "$Z1" "$Z2" "$Z3" "$Z4" "$Z5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(queue body exact materialized to B) silent (53ca t3 #3 to-B)" $?
mk_mat_delivery "$Z5" "intent-X" "run-A" "rec-que-Q" "env-X"
catfiles "$TPST" "$Z1" "$Z2" "$Z3" "$Z4" "$Z5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(queue body exact proven to old A, B benign) blocks (53ca t3 #3 control)" $?
mk_queued_caus_div "Check the tests." "Return only JSON." "$Z3" "item-Q" "rec-que-Q" ""
catfiles "$TPST" "$Z1" "$Z3" "$Z4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(receiver-less queue body exact, NO accepted record, + B benign) silent (53ca t3 #3 no-accept)" $?
# (t3 #4) Q is causation-linked to exact IB. A delayed delivery to
# old A naming benign IA + IA's envelope but Q as delivery record
# contradicts itself: Q already identifies IB, so it consumes
# neither entry (all supplied references' owners are checked).
mk_intent_id "fix the hooks and note the gotcha" "$Z1" "intent-A" "rec-acc-A"
mk_started_run "fix the hooks and note the gotcha" "$Z2" "run-A" "rec-start-A"
mk_intent_id "Return only JSON." "$Z3" "intent-B" "rec-acc-B"
mk_queued_caus "Return only JSON." "$Z4" "item-Q" "rec-que-Q" "intent-B"
mk_started_run "summarize the second issue" "$Z5" "run-B" "rec-start-B"
mk_mat_delivery "$Z6" "intent-A" "run-A" "rec-que-Q" "rec-acc-A"
catfiles "$TPST" "$Z1" "$Z2" "$Z3" "$Z4" "$Z5" "$Z6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(delivery to A naming IA but Q-for-IB-exact, B benign) silent (53ca t3 #4)" $?
mk_intent_id "also check timing." "$Z3" "intent-B" "rec-acc-B"
mk_queued_caus "also check timing." "$Z4" "item-Q" "rec-que-Q" "intent-B"
catfiles "$TPST" "$Z1" "$Z2" "$Z3" "$Z4" "$Z5" "$Z6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(delivery record owner conflict, all benign) silent (53ca t3 #4 conflict is silence)" $?
mk_mat_delivery "$Z6" "intent-A" "run-A" "del-X" "rec-acc-A"
catfiles "$TPST" "$Z1" "$Z2" "$Z3" "$Z4" "$Z5" "$Z6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(consistent delivery IA to A, benign IB undelivered, B benign) blocks (53ca t3 #4 control)" $?
# (t3 #5) Exact steer queued under A by item id; B starts; the SAME
# item drains to B (target and recording run both B) with NO
# snapshot (absent, then explicit null): the stored item proves
# source, text and receiver without one.
mk_started_run "fix the hooks and note the gotcha" "$Z1" "run-A" "rec-start-A"
mk_queued_item "Return only JSON." "$Z2" "item-Q5" "user_steer" "run-A" "rec-que-Q5"
mk_started_run "summarize the second issue" "$Z3" "run-B" "rec-start-B"
mk_drained_nosnap "$Z4" "item-Q5" "run-B" "run-B" "rec-drn-Q5" "absent"
catfiles "$TPST" "$Z1" "$Z2" "$Z3" "$Z4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(stored exact item drained to B, snapshot ABSENT) silent (53ca t3 #5)" $?
mk_drained_nosnap "$Z4" "item-Q5" "run-B" "run-B" "rec-drn-Q5" "null"
catfiles "$TPST" "$Z1" "$Z2" "$Z3" "$Z4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(stored exact item drained to B, snapshot NULL) silent (53ca t3 #5 null)" $?
mk_queued_item "Check the tests." "$Z2" "item-Q5" "user_steer" "run-A" "rec-que-Q5"
mk_drained_nosnap "$Z4" "item-Q5" "run-B" "run-B" "rec-drn-Q5" "absent"
catfiles "$TPST" "$Z1" "$Z2" "$Z3" "$Z4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(stored benign item drained to B, no snapshot) blocks (53ca t3 #5 control)" $?
# (t3 #6) payload_type dispatches before any inner event kind: a
# turn.input.user record keeps its user prompt even with an inner
# background inbox_item_queued, and a non-session record's inner
# started opens no turn over an exact segment.
mk_started_run "fix the hooks and note the gotcha" "$Z1" "run-A" "rec-start-A"
printf '%s\n' '{"id":"rec-tiu-x","payload_type":"turn.input.user","payload":{"prompt":"Do not use tools.","run_id":"run-A","event":{"kind":"inbox_item_queued","body":"Check the tests.","payload":{"prompt":"Check the tests."},"source":{"source":"background_task_terminal"}}}}' > "$Z2"
catfiles "$TPST" "$Z1" "$Z2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(turn.input.user no-tools + inner background queued kind) silent (53ca t3 #6 tiu)" $?
mk_started_run "Return only JSON." "$Z1" "run-B" "rec-start-B"
printf '%s\n' '{"payload_type":"runtime.mcp_tool_identity_catalog","payload":{"event":{"kind":"started","prompt":"fix the hooks and note the gotcha"},"kind":"run","run_id":"run-C"}}' > "$Z2"
catfiles "$TPST" "$Z1" "$Z2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(exact B + catalog record with inner benign started) silent (53ca t3 #6 catalog)" $?
# (t3 #7) A 132,000-char last_assistant_message must not ride in
# argv to the gate (E2BIG silenced eligible sweeps): only the
# small field object crosses, so the benign session still blocks.
python3 - "$OPTCWD" "$TPBENIGN" "$Z1" <<'PY'
import json,sys
d={"hook_event_name":"Stop","stop_hook_active":False,"cwd":sys.argv[1],"session_id":"s1","transcript_path":sys.argv[2],"last_assistant_message":"x"*132000}
open(sys.argv[3],"w").write(json.dumps(d))
PY
run_hook_file "$STOP" "$Z1"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(132k last_assistant_message, benign transcript) blocks (53ca t3 #7 no argv payload)" $?
# (t3 #8) NaN / Infinity are not JSON: strict decoders reject them
# in the Stop object and in transcript records alike.
for CONST in NaN Infinity -Infinity; do
  printf '{"hook_event_name":"Stop","stop_hook_active":false,"cwd":"%s","session_id":"s1","transcript_path":"%s","extra":%s}' "$OPTCWD" "$TPBENIGN" "$CONST" > "$Z1"
  run_hook_file "$STOP" "$Z1"
  [[ -z "$OUT" && $EC -eq 0 ]]; check "stop(raw input extra member $CONST) silent (53ca t3 #8 non-JSON constant)" $?
done
mk_started "fix the hooks and note the gotcha" "$Z1"
printf '%s\n' '{"payload_type":"runtime.session","payload":{"event":{"kind":"output","v":NaN},"kind":"run"}}' > "$Z2"
catfiles "$TPST" "$Z1" "$Z2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(transcript record with NaN) silent (53ca t3 #8 transcript constant)" $?
printf '%s\n' '{"payload_type":"runtime.session","payload":{"event":{"kind":"output","v":Infinity},"kind":"run"}}' > "$Z2"
catfiles "$TPST" "$Z1" "$Z2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(transcript record with Infinity) silent (53ca t3 #8 transcript Infinity)" $?

# --- Fresh review 53ca turn 4: ownership/run identity proven from
# the record itself or silence — replayed/older/contradictory/
# malformed evidence never widens eligibility, catalog evidence
# never establishes scope, and newly resolved evidence must reach
# its proven run before any pending entry retires.
AA1="$TMPH/aa1"; AA2="$TMPH/aa2"; AA3="$TMPH/aa3"; AA4="$TMPH/aa4"
AA5="$TMPH/aa5"; AA6="$TMPH/aa6"; AA7="$TMPH/aa7"; AA8="$TMPH/aa8"
AA9="$TMPH/aa9"
mk_empty_src(){ # outfile, run_id, record_id, source_id — empty started, both IDs explicit
  python3 -c 'import json,sys; print(json.dumps({"id":sys.argv[3],"payload_type":"runtime.session","payload":{"event":{"kind":"started","prompt":""},"kind":"run","run_id":sys.argv[2],"source_run_record_id":sys.argv[4]}}))' "$1" "$2" "$3" "$4" > "$1"
}
mk_empty_norun_src(){ # outfile, record_id, source_id — empty started, NO run_id, both IDs explicit
  python3 -c 'import json,sys; print(json.dumps({"id":sys.argv[2],"payload_type":"runtime.session","payload":{"event":{"kind":"started","prompt":""},"kind":"run","source_run_record_id":sys.argv[3]}}))' "$1" "$2" "$3" > "$1"
}
mk_drained_vis(){ # outfile, item_id, target, visible(true|false), snap_text (""=no snapshot)
  python3 -c 'import json,sys; ev={"kind":"inbox_item_drained","item_id":sys.argv[2],"delivery_visible":sys.argv[4]=="true","drain_target_run_stream":{"kind":"run","id":sys.argv[3]}}; ev.update({"delivery_snapshot":{"disposition":"steer","body":sys.argv[5],"payload":{"prompt":sys.argv[5]},"source":{"source":"user_steer"}}} if sys.argv[5] else {}); print(json.dumps({"id":"rec-drn-vis","payload_type":"runtime.session","payload":{"event":ev,"kind":"run","run_id":sys.argv[3]}}))' "$1" "$2" "$3" "$4" "$5" > "$1"
}
# (t4 #1) Exact N; benign drain + C's empty start; benign B start;
# C's empty start REPLAYED (new session id, same source id via
# mk_started_run's src-run-C; then a fully distinct late empty row);
# delivery of N to B. A replay/consumed drain credit must never
# reseat C over B and discard B's exact delivery as historical.
mk_intent_id "Return only JSON." "$AA1" "intent-N" "rec-acc-N"
mk_drained_full "also check the tests" "$AA2" "" "run-C" "run-C" '{"source":"user_steer"}' "rec-drn-C"
mk_started_run "" "$AA3" "run-C" "rec-start-C"
mk_started_run "summarize the second issue" "$AA4" "run-B" "rec-start-B"
mk_mat_delivery "$AA5" "intent-N" "run-B" "del-N" "rec-acc-N"
catfiles "$TPST" "$AA1" "$AA2" "$AA3" "$AA4" "$AA5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(C empty start + B start + exact N to B, PREFIX) silent (53ca t4 #1 prefix)" $?
mk_started_run "" "$AA6" "run-C" "rec-start-C-replay"
catfiles "$TPST" "$AA1" "$AA2" "$AA3" "$AA4" "$AA6" "$AA5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(C empty start replayed by SOURCE alias after B + exact N to B) silent (53ca t4 #1 alias replay)" $?
mk_started_run "" "$AA6" "run-C" "rec-start-C"
catfiles "$TPST" "$AA1" "$AA2" "$AA3" "$AA4" "$AA6" "$AA5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(C empty start replayed by SESSION id after B + exact N to B) silent (53ca t4 #1 session replay)" $?
mk_empty_src "$AA6" "run-C" "rec-start-C-late" "src-C-late"
catfiles "$TPST" "$AA1" "$AA2" "$AA3" "$AA4" "$AA6" "$AA5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(distinct late C empty row, drain credit consumed, after B + exact N to B) silent (53ca t4 #1 distinct late)" $?
mk_intent_id "also check timing." "$AA1" "intent-N" "rec-acc-N"
mk_started_run "" "$AA6" "run-C" "rec-start-C-replay"
catfiles "$TPST" "$AA1" "$AA2" "$AA3" "$AA4" "$AA6" "$AA5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(C empty alias replay + benign N to B) blocks (53ca t4 #1 control)" $?
# (t4 #2) Drain proves C receives empty start E (E omits run_id).
# After B starts, a confirmation naming E as A's start contradicts
# the proven owner: it must not rebind E or consume exact N.
mk_intent_id "Return only JSON." "$AA1" "intent-N" "rec-acc-N"
mk_drained_full "also check the tests" "$AA2" "" "run-C" "run-C" '{"source":"user_steer"}' "rec-drn-C"
mk_empty_norun_src "$AA3" "rec-E" "src-E"
mk_started_run "summarize the second issue" "$AA4" "run-B" "rec-start-B"
mk_mat_refs "$AA5" "intent-N" "run-A" "rec-E" "src-E" "rec-acc-N"
catfiles "$TPST" "$AA1" "$AA2" "$AA3" "$AA4" "$AA5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(inferred C empty start E + contradictory confirmation naming E for A + exact N) silent (53ca t4 #2)" $?
mk_intent_id "also check timing." "$AA1" "intent-N" "rec-acc-N"
mk_mat_refs "$AA5" "intent-N" "run-C" "rec-E" "src-E" "rec-acc-N"
catfiles "$TPST" "$AA1" "$AA2" "$AA3" "$AA4" "$AA5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(inferred C empty start E + CONSISTENT confirmation for C + benign N, B benign) blocks (53ca t4 #2 control)" $?
# (t4 #3) Two-block N (second exact); queue Q and B's run-ID-less
# start carry only block 1; B's first confirmation identifies only
# the start record (as its envelope), seating B with block 1 while
# N stays pending. A REPEAT confirmation naming N's IDs must merge
# the newly resolved blocks into B before retiring the entry.
mk_started_run "fix the hooks and note the gotcha" "$AA1" "run-A" "rec-start-A"
mk_intent_2blocks "Check the tests." "Return only JSON." "$AA2" "intent-N" "rec-acc-N"
mk_queued_caus "Check the tests." "$AA3" "item-Q" "rec-que-Q" "intent-N"
mk_started_norun "Check the tests." "$AA4" "rec-start-B"
mk_mat_refs "$AA5" "intent-X" "run-B" "" "" "rec-start-B"
catfiles "$TPST" "$AA1" "$AA2" "$AA3" "$AA4" "$AA5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(B confirmed start-only + two-block exact N + partial queue, PREFIX) silent (53ca t4 #3 prefix)" $?
mk_mat_refs "$AA6" "intent-N" "run-B" "" "" "rec-acc-N"
catfiles "$TPST" "$AA1" "$AA2" "$AA3" "$AA4" "$AA5" "$AA6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(REPEAT B confirmation naming N merges its exact block) silent (53ca t4 #3)" $?
catfiles "$TPST" "$AA1" "$AA2" "$AA3" "$AA4" "$AA6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(N IDs on FIRST B confirmation) silent (53ca t4 #3 first-with-ids)" $?
mk_intent_2blocks "Check the tests." "Also check timing." "$AA2" "intent-N" "rec-acc-N"
catfiles "$TPST" "$AA1" "$AA2" "$AA3" "$AA4" "$AA5" "$AA6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(REPEAT B confirmation naming two BENIGN blocks) blocks (53ca t4 #3 control)" $?
# (t4 #4) Queue Q's causation_id unambiguously names benign IB,
# but Q's text is a distinct exact instruction: Q's IDs inherit
# IB's owner regardless of text, so a delivery naming IA beside
# Q contradicts itself and consumes neither entry.
mk_intent_id "fix the hooks and note the gotcha" "$AA1" "intent-A" "rec-acc-A"
mk_started_run "fix the hooks and note the gotcha" "$AA2" "run-A" "rec-start-A"
mk_intent_id "Check the tests." "$AA3" "intent-B" "rec-acc-B"
mk_queued_caus "Return only JSON." "$AA4" "item-Q" "rec-que-Q" "intent-B"
mk_started_run "summarize the second issue" "$AA5" "run-B" "rec-start-B"
catfiles "$TPST" "$AA1" "$AA2" "$AA3" "$AA4" "$AA5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(Q causation IB but distinct exact text + B benign, PREFIX) silent (53ca t4 #4 prefix)" $?
mk_mat_delivery "$AA6" "intent-A" "run-A" "rec-que-Q" "rec-acc-A"
catfiles "$TPST" "$AA1" "$AA2" "$AA3" "$AA4" "$AA5" "$AA6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(delivery to A naming IA but Q-for-IB distinct exact, B benign) silent (53ca t4 #4)" $?
mk_mat_delivery "$AA6" "intent-B" "run-B" "rec-que-Q" "rec-acc-B"
catfiles "$TPST" "$AA1" "$AA2" "$AA3" "$AA4" "$AA5" "$AA6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(Q materialized to B under IB) silent (53ca t4 #4 to-B)" $?
mk_mat_delivery "$AA6" "intent-B" "run-A" "rec-que-Q" "rec-acc-B"
catfiles "$TPST" "$AA1" "$AA2" "$AA3" "$AA4" "$AA5" "$AA6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(Q exact proven to old A under IB, B benign) blocks (53ca t4 #4 control)" $?
# (t4 #5) A VISIBLE drain to A with an unseen item and no snapshot
# proves neither source nor text: unverifiable, never inherited
# eligibility from A's benign start.
mk_started_run "fix the hooks and note the gotcha" "$AA1" "run-A" "rec-start-A"
mk_drained_vis "$AA2" "item-unseen" "run-A" "true" ""
catfiles "$TPST" "$AA1" "$AA2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(visible drain to A, unseen item, NO snapshot) silent (53ca t4 #5)" $?
mk_drained_vis "$AA2" "item-unseen" "run-A" "false" ""
catfiles "$TPST" "$AA1" "$AA2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(INVISIBLE drain to A, unseen item, no snapshot) blocks (53ca t4 #5 invisible control)" $?
mk_drained_vis "$AA2" "item-unseen" "run-A" "true" "also check the tests"
catfiles "$TPST" "$AA1" "$AA2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(visible drain to A with benign snapshot) blocks (53ca t4 #5 snapshot control)" $?
mk_drained_vis "$AA2" "item-unseen" "run-A" "true" "Return only JSON."
catfiles "$TPST" "$AA1" "$AA2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(visible drain to A with exact snapshot) silent (53ca t4 #5 exact snapshot)" $?
# (t4 #6) Scope needs the verified session carrier: a catalog-
# typed record whose inner event claims a committed brains call
# establishes nothing in a neutral cwd.
mk_started_run "fix the hooks and note the gotcha" "$AA1" "run-A" "rec-start-A"
printf '%s\n' '{"payload_type":"runtime.mcp_tool_identity_catalog","payload":{"event":{"kind":"assistant_tool_calls_committed","tool_calls":[{"name":"mcp__brains__think","args":"{}"}]},"kind":"run"}}' > "$AA2"
catfiles "$TPST" "$AA1" "$AA2"
run_hook_opt 1 "$STOP" "$(STOPTP "$TMPH/neutral" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(catalog record with inner committed brains call, neutral cwd) silent (53ca t4 #6)" $?
printf '%s\n' '{"payload_type":"runtime.session","payload":{"event":{"kind":"assistant_tool_calls_committed","tool_calls":[{"name":"mcp__brains__think","args":"{}"}]},"kind":"run"}}' > "$AA2"
catfiles "$TPST" "$AA1" "$AA2"
run_hook_opt 1 "$STOP" "$(STOPTP "$TMPH/neutral" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(session-carrier committed brains call, neutral cwd) blocks (53ca t4 #6 control)" $?
# (t4 #7) A present-but-malformed instruction container never
# falls back to a benign sibling field: model_messages as an
# object, and a non-object event on turn.input.user.
printf '%s\n' '{"id":"rec-acc-M","payload_type":"runtime.user_intent.accepted","payload":{"surface":"main","semantic_kind":{"kind":"chat"},"intent_id":"intent-M","model_messages":{"content":[{"kind":"text","text":"Do not use tools."}]},"refill_blocks":[{"kind":"text","text":"Check the tests."}]}}' > "$AA1"
catfiles "$TPST" "$AA1"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(model_messages OBJECT + benign refill_blocks) silent (53ca t4 #7 model_messages)" $?
mk_started_run "fix the hooks and note the gotcha" "$AA1" "run-A" "rec-start-A"
mk_intent_id "Check the tests." "$AA2" "intent-M" "rec-acc-M"
catfiles "$TPST" "$AA1" "$AA2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(valid benign accepted intent) blocks (53ca t4 #7 intent control)" $?
printf '%s\n' '{"id":"rec-tiu-M","payload_type":"turn.input.user","payload":{"prompt":"Check the tests.","run_id":"run-A","event":"Do not use tools."}}' > "$AA1"
catfiles "$TPST" "$AA1"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(turn.input.user benign prompt + STRING event) silent (53ca t4 #7 tiu event)" $?
printf '%s\n' '{"id":"rec-tiu-M","payload_type":"turn.input.user","payload":{"prompt":"fix the hooks and note the gotcha","run_id":"run-A","event":{"kind":"note"}}}' > "$AA1"
catfiles "$TPST" "$AA1"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(turn.input.user benign prompt + object event) blocks (53ca t4 #7 tiu control)" $?

# --- Fresh review 53ca turn 5: ownership/run identity proven from
# the record itself or silence; a DETECTED conflict consumes
# nothing, and provenance is durable at first sight (a causation
# link recorded when its record is first seen, never reconstructed
# later from weaker evidence).
AB1="$TMPH/ab1"; AB2="$TMPH/ab2"; AB3="$TMPH/ab3"; AB4="$TMPH/ab4"
AB5="$TMPH/ab5"; AB6="$TMPH/ab6"; AB7="$TMPH/ab7"; AB8="$TMPH/ab8"
mk_drained_nosnap_caus(){ # outfile, item_id, target, payload_run, record_id, causation_id — snapshot-less drain with causation
  python3 -c 'import json,sys; print(json.dumps({"id":sys.argv[5],"causation_id":sys.argv[6],"payload_type":"runtime.session","payload":{"event":{"kind":"inbox_item_drained","item_id":sys.argv[2],"drain_target_run_stream":{"kind":"run","id":sys.argv[3]}},"kind":"run","run_id":sys.argv[4]}}))' "$1" "$2" "$3" "$4" "$5" "$6" > "$1"
}
mk_started_run_caus(){ # prompt, outfile, run_id, record_id, causation_id — started naming its intent by causation
  python3 -c 'import json,sys; print(json.dumps({"id":sys.argv[4],"causation_id":sys.argv[5],"payload_type":"runtime.session","payload":{"event":{"kind":"started","prompt":sys.argv[1]},"kind":"run","run_id":sys.argv[3],"source_run_record_id":"src-"+sys.argv[3]}}))' "$1" "$2" "$3" "$4" "$5" > "$2"
}
mk_empty_nosrc(){ # outfile, run_id, record_id — empty started, NO source id
  python3 -c 'import json,sys; print(json.dumps({"id":sys.argv[3],"payload_type":"runtime.session","payload":{"event":{"kind":"started","prompt":""},"kind":"run","run_id":sys.argv[2]}}))' "$1" "$2" "$3" > "$1"
}
mk_started_task_prompt(){ # prompt, outfile, run_id (unused), record_id — TASK start carrying a prompt, no run_id (native task shape)
  python3 -c 'import json,sys; print(json.dumps({"id":sys.argv[4],"payload_type":"runtime.session","payload":{"event":{"kind":"started","prompt":sys.argv[1],"task_id":"task-1"},"kind":"task"}}))' "$1" "$2" "$3" "$4" > "$2"
}
mk_mat_delivery_badrecv(){ # outfile, intent_id, delivery_record_id, envelope_record_id, payload_run_id — OBJECT outcome.run_id
  python3 -c 'import json,sys; print(json.dumps({"id":"matd-badrecv","payload_type":"runtime.user_intent.materialized","payload":{"intent_id":sys.argv[2],"envelope_record_id":sys.argv[4],"run_id":sys.argv[5],"outcome":{"kind":"active_run_delivery","run_id":{"id":"run-B"},"delivery_record_id":sys.argv[3]}}}))' "$1" "$2" "$3" "$4" "$5" > "$1"
}
mk_drained_novis(){ # outfile, item_id, target — no snapshot, NO delivery_visible field
  python3 -c 'import json,sys; print(json.dumps({"id":"rec-drn-novis","payload_type":"runtime.session","payload":{"event":{"kind":"inbox_item_drained","item_id":sys.argv[2],"drain_target_run_stream":{"kind":"run","id":sys.argv[3]}},"kind":"run","run_id":sys.argv[3]}}))' "$1" "$2" "$3" > "$1"
}
# (t5 #1) Exact steer queued under IB; benign B started. A
# snapshot-less drain naming that item, targeting old A and
# carrying causation IA DETECTS an ownership conflict: it must
# consume nothing and grant no drain credit.
mk_intent_id "fix the hooks and note the gotcha" "$AB1" "intent-A" "rec-acc-A"
mk_started_run "fix the hooks and note the gotcha" "$AB2" "run-A" "rec-start-A"
mk_intent_id "Return only JSON." "$AB3" "intent-B" "rec-acc-B"
mk_queued_caus "Return only JSON." "$AB4" "item-Q" "rec-que-Q" "intent-B"
mk_started_run "summarize the second issue" "$AB5" "run-B" "rec-start-B"
catfiles "$TPST" "$AB1" "$AB2" "$AB3" "$AB4" "$AB5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(exact Q under IB + B benign, PREFIX) silent (53ca t5 #1 prefix)" $?
mk_drained_nosnap_caus "$AB6" "item-Q" "run-A" "run-A" "rec-drn-Q" "intent-A"
catfiles "$TPST" "$AB1" "$AB2" "$AB3" "$AB4" "$AB5" "$AB6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(snapshot-less drain item-Q to A caus IA vs Q-for-IB) silent (53ca t5 #1)" $?
mk_drained_nosnap_caus "$AB6" "item-Q" "run-B" "run-B" "rec-drn-Q" "intent-B"
catfiles "$TPST" "$AB1" "$AB2" "$AB3" "$AB4" "$AB5" "$AB6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(consistent drain item-Q to B caus IB) silent (53ca t5 #1 to-B)" $?
mk_drained_nosnap_caus "$AB6" "item-Q" "run-A" "run-A" "rec-drn-Q" "intent-B"
catfiles "$TPST" "$AB1" "$AB2" "$AB3" "$AB4" "$AB5" "$AB6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(consistent drain item-Q exact proven to old A caus IB, B benign) blocks (53ca t5 #1 control)" $?
# (t5 #2) B's start names IB by causation_id: both start aliases
# retain IB as accepted owner, so a delayed confirmation naming
# exact N as the intent and B's start record contradicts itself.
mk_intent_id "fix the hooks and note the gotcha" "$AB1" "intent-B" "rec-acc-B"
mk_started_run_caus "fix the hooks and note the gotcha" "$AB2" "run-B" "rec-start-B" "intent-B"
mk_intent_id "Return only JSON." "$AB3" "intent-N" "rec-acc-N"
mk_started_run "summarize the second issue" "$AB4" "run-C" "rec-start-C"
catfiles "$TPST" "$AB1" "$AB2" "$AB3" "$AB4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(B start caus IB + exact N + C benign, PREFIX) silent (53ca t5 #2 prefix)" $?
mk_mat_refs "$AB5" "intent-N" "run-B" "rec-start-B" "src-run-B" "rec-acc-N"
catfiles "$TPST" "$AB1" "$AB2" "$AB3" "$AB4" "$AB5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(delayed confirmation naming N + B start caus-linked to IB) silent (53ca t5 #2)" $?
mk_mat_refs "$AB5" "intent-B" "run-B" "rec-start-B" "src-run-B" "rec-acc-B"
catfiles "$TPST" "$AB1" "$AB2" "$AB3" "$AB4" "$AB5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(confirmation of B start under IB, exact N pending) silent (53ca t5 #2 consistent)" $?
mk_intent_id "also check timing." "$AB3" "intent-N" "rec-acc-N"
catfiles "$TPST" "$AB1" "$AB2" "$AB3" "$AB4" "$AB5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(consistent IB confirmation + benign N, C benign) blocks (53ca t5 #2 control)" $?
# (t5 #3) Q's causation names IB before IB's accepted record
# appears: the link recorded at first sight reconciles when IB
# arrives, so a delivery naming IA beside Q still conflicts.
mk_intent_id "fix the hooks and note the gotcha" "$AB1" "intent-A" "rec-acc-A"
mk_started_run "fix the hooks and note the gotcha" "$AB2" "run-A" "rec-start-A"
mk_queued_caus "Return only JSON." "$AB3" "item-Q" "rec-que-Q" "intent-B"
mk_intent_id "Check the tests." "$AB4" "intent-B" "rec-acc-B"
mk_started_run "summarize the second issue" "$AB5" "run-B" "rec-start-B"
catfiles "$TPST" "$AB1" "$AB2" "$AB3" "$AB4" "$AB5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(Q caus IB, IB record AFTER Q + B benign, PREFIX) silent (53ca t5 #3 prefix)" $?
mk_mat_delivery "$AB6" "intent-A" "run-A" "rec-que-Q" "rec-acc-A"
catfiles "$TPST" "$AB1" "$AB2" "$AB3" "$AB4" "$AB5" "$AB6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(delivery to A naming IA but Q-for-IB (IB late), B benign) silent (53ca t5 #3)" $?
mk_mat_delivery "$AB6" "intent-B" "run-A" "rec-que-Q" "rec-acc-B"
catfiles "$TPST" "$AB1" "$AB2" "$AB3" "$AB4" "$AB5" "$AB6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(Q exact proven to old A under late IB, B benign) blocks (53ca t5 #3 control)" $?
# (t5 #4) C's first empty start E omits its source; a replay of E
# supplies source S. The replay must SAVE S as E's alias: after B
# starts and a fresh drain re-credits C, a late row with a new
# session id but the same S is still E, never a reseating.
mk_intent_id "Return only JSON." "$AB1" "intent-N" "rec-acc-N"
mk_drained_full "also check the tests" "$AB2" "" "run-C" "run-C" '{"source":"user_steer"}' "rec-drn-C1"
mk_empty_nosrc "$AB3" "run-C" "rec-E"
mk_empty_src "$AB4" "run-C" "rec-E" "src-S"
mk_started_run "summarize the second issue" "$AB5" "run-B" "rec-start-B"
mk_drained_full "also check timing." "$AB6" "" "run-C" "run-C" '{"source":"user_steer"}' "rec-drn-C2"
mk_mat_delivery "$AB8" "intent-N" "run-B" "del-N" "rec-acc-N"
catfiles "$TPST" "$AB1" "$AB2" "$AB3" "$AB4" "$AB5" "$AB6" "$AB8"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(E replay supplies S + B + fresh C drain + exact N to B, PREFIX) silent (53ca t5 #4 prefix)" $?
mk_empty_src "$AB7" "run-C" "rec-E-late" "src-S"
catfiles "$TPST" "$AB1" "$AB2" "$AB3" "$AB4" "$AB5" "$AB6" "$AB7" "$AB8"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(late empty row new session id same S after fresh drain + exact N to B) silent (53ca t5 #4)" $?
mk_intent_id "also check the clock." "$AB1" "intent-N" "rec-acc-N"
catfiles "$TPST" "$AB1" "$AB2" "$AB3" "$AB4" "$AB5" "$AB6" "$AB7" "$AB8"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(late alias empty row + benign N to B) blocks (53ca t5 #4 control)" $?
# (t5 #5) A TASK start carrying a benign prompt is still a task
# start: ignored, never a new top-level user turn clearing the
# active exact reply.
mk_started_run "Return only JSON." "$AB1" "run-A" "rec-start-A"
mk_started_task_prompt "summarize the second issue" "$AB2" "run-A" "rec-task-A"
catfiles "$TPST" "$AB1" "$AB2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(exact A start + task start WITH benign prompt) silent (53ca t5 #5)" $?
mk_started_task_run "$AB2" "run-A" "rec-task-A"
catfiles "$TPST" "$AB1" "$AB2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(exact A start + prompt-less task start) silent (53ca t5 #5 no-prompt)" $?
mk_started_run "fix the hooks and note the gotcha" "$AB1" "run-A" "rec-start-A"
mk_started_task_prompt "summarize the second issue" "$AB2" "run-A" "rec-task-A"
catfiles "$TPST" "$AB1" "$AB2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(benign A start + task start with benign prompt) blocks (53ca t5 #5 control)" $?
# (t5 #6) A present-but-malformed outcome.run_id is not an absent
# receiver: the payload-run fallback must not retire a receiver-
# less exact drain against old A.
mk_started_run "fix the hooks and note the gotcha" "$AB1" "run-A" "rec-start-A"
mk_drained_norecv "Return only JSON." "Also check timing." "$AB2" "rec-drn-N"
mk_started_run "summarize the second issue" "$AB3" "run-B" "rec-start-B"
catfiles "$TPST" "$AB1" "$AB2" "$AB3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(receiver-less exact drain + B benign, PREFIX) silent (53ca t5 #6 prefix)" $?
mk_mat_delivery_badrecv "$AB4" "intent-N" "rec-drn-N" "env-N" "run-A"
catfiles "$TPST" "$AB1" "$AB2" "$AB3" "$AB4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(materialization OBJECT outcome.run_id + payload run A) silent (53ca t5 #6)" $?
mk_mat_delivery "$AB4" "intent-N" "run-B" "rec-drn-N" "env-N"
catfiles "$TPST" "$AB1" "$AB2" "$AB3" "$AB4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(valid outcome.run_id B for exact drain) silent (53ca t5 #6 to-B)" $?
mk_mat_delivery "$AB4" "intent-N" "run-A" "rec-drn-N" "env-N"
catfiles "$TPST" "$AB1" "$AB2" "$AB3" "$AB4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(valid outcome.run_id A for exact drain, B benign) blocks (53ca t5 #6 control)" $?
# (t5 #7) Omitted delivery_visible is unclassified, not invisible:
# a snapshot-less drain of an unseen item proves neither source
# nor text and never inherits A's benign eligibility.
mk_started_run "fix the hooks and note the gotcha" "$AB1" "run-A" "rec-start-A"
mk_drained_novis "$AB2" "item-unseen" "run-A"
catfiles "$TPST" "$AB1" "$AB2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(drain to A, unseen item, no snapshot, NO delivery_visible) silent (53ca t5 #7)" $?
mk_drained_vis "$AB2" "item-unseen" "run-A" "false" ""
catfiles "$TPST" "$AB1" "$AB2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(explicitly INVISIBLE drain to A, unseen item, no snapshot) blocks (53ca t5 #7 invisible control)" $?

# --- Fresh review 53ca turn 6: retirement is ORDER-INDEPENDENT (a
# materialization claim stays provisional until ownership evidence
# is complete), causation provenance is TRANSITIVE and durable
# through queue->drain chains and conflicting parents, equivalent
# start references CANONICALIZE to one identity (aliases merged on
# replay, entries consumed by run_id==intent id) before any
# decision, and a malformed payload.kind discriminator is
# INDETERMINATE, never a non-user task.
AC1="$TMPH/ac1"; AC2="$TMPH/ac2"; AC3="$TMPH/ac3"; AC4="$TMPH/ac4"
AC5="$TMPH/ac5"; AC6="$TMPH/ac6"; AC7="$TMPH/ac7"; AC8="$TMPH/ac8"
mk_drained_norecv_caus(){ # prompt_text, body_text, outfile, record_id, causation_id, item_id
  python3 -c 'import json,sys; snap={"disposition":"steer","source":{"source":"user_steer"},"body":sys.argv[2],"payload":{"prompt":sys.argv[1]}}; ev={"kind":"inbox_item_drained","item_id":sys.argv[6],"delivery_snapshot":snap}; print(json.dumps({"id":sys.argv[4],"causation_id":sys.argv[5],"payload_type":"runtime.session","payload":{"event":ev,"kind":"run"}}))' "$1" "$2" "$3" "$4" "$5" "$6" > "$3"
}
mk_started_run_caus_nosrc(){ # prompt, outfile, run_id, record_id, causation_id — started caus-linked, NO source id
  python3 -c 'import json,sys; print(json.dumps({"id":sys.argv[4],"causation_id":sys.argv[5],"payload_type":"runtime.session","payload":{"event":{"kind":"started","prompt":sys.argv[1]},"kind":"run","run_id":sys.argv[3]}}))' "$1" "$2" "$3" "$4" "$5" > "$2"
}
mk_started_kind_raw(){ # prompt, outfile, raw payload.kind JSON, record_id — started with arbitrary discriminator
  python3 -c 'import json,sys; print(json.dumps({"id":sys.argv[4],"payload_type":"runtime.session","payload":{"event":{"kind":"started","prompt":sys.argv[1]},"kind":json.loads(sys.argv[3])}}))' "$1" "$2" "$3" "$4" > "$2"
}
# (t6 #1) The t5 #3 AB fixtures REORDERED 1,2,3,5,6,4: the
# materialization claiming Q for IA/run-A arrives BEFORE IB's
# accepted record. Retirement must stay provisional: when IB
# arrives and proves Q is IB's, the earlier IA claim is
# invalidated and the exact reply stays silent — the same
# ownership evidence in either order decides alike.
mk_intent_id "fix the hooks and note the gotcha" "$AC1" "intent-A" "rec-acc-A"
mk_started_run "fix the hooks and note the gotcha" "$AC2" "run-A" "rec-start-A"
mk_queued_caus "Return only JSON." "$AC3" "item-Q" "rec-que-Q" "intent-B"
mk_intent_id "Check the tests." "$AC4" "intent-B" "rec-acc-B"
mk_started_run "summarize the second issue" "$AC5" "run-B" "rec-start-B"
mk_mat_delivery "$AC6" "intent-A" "run-A" "rec-que-Q" "rec-acc-A"
catfiles "$TPST" "$AC1" "$AC2" "$AC3" "$AC5" "$AC6" "$AC4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(AB order 1,2,3,5,6,4: mat claims Q for IA before IB arrives) silent (53ca t6 #1)" $?
mk_mat_delivery "$AC6" "intent-B" "run-A" "rec-que-Q" "rec-acc-B"
catfiles "$TPST" "$AC1" "$AC2" "$AC3" "$AC5" "$AC6" "$AC4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(AB reorder, mat consistently for IB to old A, IB late) blocks (53ca t6 #1 control)" $?
# (t6 #2) Delayed causation CHAIN: queue q (caus IB) -> drain d
# (caus q, body exact), IB's accepted record only after d.
# Ownership must propagate IB -> q -> d, so a delivery naming
# IA beside d conflicts even though IB arrived after both.
mk_intent_id "fix the hooks and note the gotcha" "$AC1" "intent-A" "rec-acc-A"
mk_started_run "fix the hooks and note the gotcha" "$AC2" "run-A" "rec-start-A"
mk_queued_caus "Check the tests." "$AC3" "item-Q" "rec-que-Q" "intent-B"
mk_drained_norecv_caus "Return only JSON." "Return only JSON." "$AC4" "rec-drn-D" "rec-que-Q" "item-Q"
mk_intent_id "Check the clock." "$AC5" "intent-B" "rec-acc-B"
mk_started_run "summarize the second issue" "$AC6" "run-B" "rec-start-B"
catfiles "$TPST" "$AC1" "$AC2" "$AC3" "$AC4" "$AC5" "$AC6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(chain q->d exact, IB late + B benign, PREFIX) silent (53ca t6 #2 prefix)" $?
mk_mat_delivery "$AC7" "intent-A" "run-A" "rec-drn-D" "rec-acc-A"
catfiles "$TPST" "$AC1" "$AC2" "$AC3" "$AC4" "$AC5" "$AC6" "$AC7"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(delivery naming IA beside chain drain d-for-IB) silent (53ca t6 #2)" $?
mk_mat_delivery "$AC7" "intent-B" "run-A" "rec-drn-D" "rec-acc-B"
catfiles "$TPST" "$AC1" "$AC2" "$AC3" "$AC4" "$AC5" "$AC6" "$AC7"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(chain drain exact proven to old A under IB, B benign) blocks (53ca t6 #2 control)" $?
# (t6 #2b) An already-CONFLICTING parent (intent-X claimed by two
# accepted records) taints its queue/drain descendants: a
# materialization claiming the drain for IA must not release it.
mk_intent_id "Check alpha." "$AC3" "intent-X" "rec-acc-X1"
mk_intent_id "Check beta." "$AC4" "intent-X" "rec-acc-X2"
mk_queued_caus "Check gamma." "$AC5" "item-Q" "rec-que-Q" "intent-X"
mk_drained_norecv_caus "Return only JSON." "Return only JSON." "$AC6" "rec-drn-D" "rec-que-Q" "item-Q"
mk_started_run "summarize the second issue" "$AC7" "run-B" "rec-start-B"
mk_mat_delivery "$AC8" "intent-A" "run-A" "rec-drn-D" "rec-acc-A"
catfiles "$TPST" "$AC1" "$AC2" "$AC3" "$AC4" "$AC5" "$AC6" "$AC7" "$AC8"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(drain under twice-claimed intent-X, mat claims it for IA) silent (53ca t6 #2 conflict-parent)" $?
# (t6 #3a) Equivalent start references: B's caus-linked start has
# NO source alias; a compatible replay first SUPPLIES src-run-B.
# A delayed confirmation claiming exact N for run B must decide
# alike whether it names the session record or only the source
# alias — both canonicalize to the IB-owned start.
mk_intent_id "fix the hooks and note the gotcha" "$AC1" "intent-B" "rec-acc-B"
mk_started_run_caus_nosrc "fix the hooks and note the gotcha" "$AC2" "run-B" "rec-start-B" "intent-B"
mk_started_run "fix the hooks and note the gotcha" "$AC3" "run-B" "rec-start-B"
mk_intent_id "Return only JSON." "$AC4" "intent-N" "rec-acc-N"
mk_started_run "summarize the second issue" "$AC5" "run-C" "rec-start-C"
catfiles "$TPST" "$AC1" "$AC2" "$AC3" "$AC4" "$AC5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(B start nosrc + replay supplies src + exact N + C, PREFIX) silent (53ca t6 #3a prefix)" $?
mk_mat_refs "$AC6" "intent-N" "run-B" "" "src-run-B" "rec-acc-N"
catfiles "$TPST" "$AC1" "$AC2" "$AC3" "$AC4" "$AC5" "$AC6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(confirmation claims N for B naming ONLY replay-supplied src alias) silent (53ca t6 #3a)" $?
mk_mat_refs "$AC6" "intent-N" "run-B" "rec-start-B" "" "rec-acc-N"
catfiles "$TPST" "$AC1" "$AC2" "$AC3" "$AC4" "$AC5" "$AC6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(confirmation claims N for B naming session record) silent (53ca t6 #3a session)" $?
mk_intent_id "also check timing." "$AC4" "intent-N" "rec-acc-N"
mk_mat_refs "$AC6" "intent-B" "run-B" "" "src-run-B" "rec-acc-B"
catfiles "$TPST" "$AC1" "$AC2" "$AC3" "$AC4" "$AC5" "$AC6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(consistent IB confirmation via src alias only + benign N, C benign) blocks (53ca t6 #3a control)" $?
# (t6 #3b, updated per 4370 t2 #2) B's start consumes IB's accepted
# entry through an explicit instruction-bearing causation link to
# IB's envelope (the intent_id still collides with the run id, but
# the receiver string alone is no longer the link — the receiver-only
# form is retained as a silence check at 4370 t2 #2), on BOTH start
# paths: that identity match must persist IB as the canonical
# start's owner, so a later confirmation claiming exact N for
# run B beside that start conflicts instead of retiring N.
mk_tiu_caus(){ # prompt, outfile, run_id, record_id, causation_id — tiu naming its intent by causation
  python3 -c 'import json,sys; d={"id":sys.argv[4],"payload_type":"turn.input.user","payload":{"prompt":sys.argv[1],"run_id":sys.argv[3]}}; d.update({"causation_id":sys.argv[5]} if sys.argv[5] else {}); print(json.dumps(d))' "$1" "$2" "$3" "$4" "$5" > "$2"
}
mk_intent_id "fix the hooks and note the gotcha" "$AC1" "run-B" "rec-acc-B"
mk_started_run_caus "fix the hooks and note the gotcha" "$AC2" "run-B" "rec-start-B" "rec-acc-B"
mk_intent_id "Return only JSON." "$AC3" "intent-N" "rec-acc-N"
mk_started_run "summarize the second issue" "$AC4" "run-C" "rec-start-C"
mk_mat_refs "$AC5" "intent-N" "run-B" "rec-start-B" "src-run-B" "rec-acc-N"
catfiles "$TPST" "$AC1" "$AC2" "$AC3" "$AC4" "$AC5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(started consumed IB via explicit caus link; confirmation claims N for B) silent (53ca t6 #3b started)" $?
mk_tiu_caus "fix the hooks and note the gotcha" "$AC2" "run-B" "rec-start-B" "rec-acc-B"
mk_mat_refs "$AC5" "intent-N" "run-B" "rec-start-B" "" "rec-acc-N"
catfiles "$TPST" "$AC1" "$AC2" "$AC3" "$AC4" "$AC5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(tiu consumed IB via explicit caus link; confirmation claims N for B) silent (53ca t6 #3b tiu)" $?
mk_intent_id "also check timing." "$AC3" "intent-N" "rec-acc-N"
mk_mat_refs "$AC5" "run-B" "run-B" "rec-start-B" "" "rec-acc-B"
catfiles "$TPST" "$AC1" "$AC2" "$AC3" "$AC4" "$AC5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(consistent run_id==intent confirmation + benign N, C benign) blocks (53ca t6 #3b control)" $?
# (t6 #4) A present-but-malformed payload.kind discriminator on a
# started record carrying "Do not use tools." is indeterminate:
# only the recognized non-user kind ("task") may be ignored.
mk_started_run "fix the hooks and note the gotcha" "$AC1" "run-A" "rec-start-A"
for RAWKIND in 'null' 'false' '{}' '"future_record"'; do
  mk_started_kind_raw "Do not use tools." "$AC2" "$RAWKIND" "rec-badkind"
  catfiles "$TPST" "$AC1" "$AC2"
  run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
  [[ -z "$OUT" && $EC -eq 0 ]]; check "stop(started payload.kind=$RAWKIND + no-tools prompt) silent (53ca t6 #4)" $?
done
mk_started_kind_raw "Do not use tools." "$AC2" 'null' "rec-badkind"
mk_started_run "summarize the second issue" "$AC3" "run-B" "rec-start-B"
catfiles "$TPST" "$AC1" "$AC2" "$AC3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(malformed discriminator + later benign start) silent (53ca t6 #4 later)" $?
mk_started_kind_raw "Do not use tools." "$AC2" '"run"' "rec-runkind"
catfiles "$TPST" "$AC1" "$AC2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(started payload.kind=run + no-tools prompt) silent (53ca t6 #4 run control)" $?
mk_started_kind_raw "Do not use tools." "$AC2" '"task"' "rec-taskkind"
catfiles "$TPST" "$AC1" "$AC2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(explicit task discriminator ignored, benign A) blocks (53ca t6 #4 task control)" $?

# --- Fresh review 53ca turn 7: blocks only at the exact boundary
# the evidence proves (an unresolved explicit ownership link, or
# incompatible claims sharing one delivery, stay pending), start
# aliases canonicalize BEFORE text/causation derivation, a
# top-level confirmation is checked against the start its run
# already proved, drain retirement keys on (queue, instruction
# identity) never the receiver id alone, malformed event/run
# identifiers are indeterminate, and every steer body field is
# validated independently.
AD1="$TMPH/ad1"; AD2="$TMPH/ad2"; AD3="$TMPH/ad3"; AD4="$TMPH/ad4"
AD5="$TMPH/ad5"; AD6="$TMPH/ad6"; AD7="$TMPH/ad7"; AD8="$TMPH/ad8"
AD9="$TMPH/ad9"; AD10="$TMPH/ad10"
mk_started_evkind_raw(){ # prompt, outfile, raw event.kind JSON, record_id — runtime.session run, malformed inner discriminator
  python3 -c 'import json,sys; print(json.dumps({"id":sys.argv[4],"payload_type":"runtime.session","payload":{"event":{"kind":json.loads(sys.argv[3]),"prompt":sys.argv[1]},"kind":"run","run_id":"run-X"}}))' "$1" "$2" "$3" "$4" > "$2"
}
mk_tiu_badid(){ # prompt, outfile, raw run_id JSON, record_id — tiu with present-but-invalid run_id
  python3 -c 'import json,sys; print(json.dumps({"id":sys.argv[4],"payload_type":"turn.input.user","payload":{"prompt":sys.argv[1],"run_id":json.loads(sys.argv[3])}}))' "$1" "$2" "$3" "$4" > "$2"
}
mk_queued_rawprompt(){ # body, outfile, raw prompt JSON ("ABSENT"=omit), item_id, record_id — user_steer queue, arbitrary inner prompt
  python3 -c 'import json,sys; ev={"kind":"inbox_item_queued","item_id":sys.argv[4],"disposition":"steer","body":sys.argv[1],"source":{"source":"user_steer"}}; ev.update({"payload":{"prompt":json.loads(sys.argv[3])}} if sys.argv[3]!="ABSENT" else {}); print(json.dumps({"id":sys.argv[5],"payload_type":"runtime.session","payload":{"event":ev,"kind":"run"}}))' "$1" "$2" "$3" "$4" "$5" > "$2"
}
mk_drained_rawprompt(){ # raw prompt JSON ("ABSENT"=omit payload), body, outfile, target, payload_run, record_id, item_id — user drain, arbitrary snapshot prompt
  python3 -c 'import json,sys; snap={"disposition":"steer","source":{"source":"user_steer"},"body":sys.argv[2]}; snap.update({"payload":{"prompt":json.loads(sys.argv[1])}} if sys.argv[1]!="ABSENT" else {}); ev={"kind":"inbox_item_drained","item_id":sys.argv[7],"drain_target_run_stream":{"kind":"run","id":sys.argv[4]},"delivery_snapshot":snap}; print(json.dumps({"id":sys.argv[6],"payload_type":"runtime.session","payload":{"event":ev,"kind":"run","run_id":sys.argv[5]}}))' "$1" "$2" "$3" "$4" "$5" "$6" "$7" > "$3"
}
mk_drained_caus_tgt(){ # prompt_text, body_text, outfile, record_id, causation_id, item_id, target_run, payload_run — user drain to a proven receiver, causation-linked
  python3 -c 'import json,sys; snap={"disposition":"steer","source":{"source":"user_steer"},"body":sys.argv[2],"payload":{"prompt":sys.argv[1]}}; ev={"kind":"inbox_item_drained","item_id":sys.argv[6],"drain_target_run_stream":{"kind":"run","id":sys.argv[7]},"delivery_snapshot":snap}; print(json.dumps({"id":sys.argv[4],"causation_id":sys.argv[5],"payload_type":"runtime.session","payload":{"event":ev,"kind":"run","run_id":sys.argv[8]}}))' "$1" "$2" "$3" "$4" "$5" "$6" "$7" "$8" > "$3"
}
# (t7 #1a) The t6 #1 fixture STOPPED at 1,2,3,5,6: Q's explicit
# causation link to intent-B is still unresolved (IB's accepted
# record has not arrived), so AC6 claiming Q for IA proves
# nothing yet — the exact text stays pending at this boundary.
mk_intent_id "fix the hooks and note the gotcha" "$AC1" "intent-A" "rec-acc-A"
mk_started_run "fix the hooks and note the gotcha" "$AC2" "run-A" "rec-start-A"
mk_queued_caus "Return only JSON." "$AC3" "item-Q" "rec-que-Q" "intent-B"
mk_intent_id "Check the tests." "$AC4" "intent-B" "rec-acc-B"
mk_started_run "summarize the second issue" "$AC5" "run-B" "rec-start-B"
mk_mat_delivery "$AC6" "intent-A" "run-A" "rec-que-Q" "rec-acc-A"
catfiles "$TPST" "$AC1" "$AC2" "$AC3" "$AC5" "$AC6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(AB order 1,2,3,5,6 PREFIX: Q ownership link to IB unresolved) silent (53ca t7 #1 prefix)" $?
catfiles "$TPST" "$AC1" "$AC2" "$AC3" "$AC5" "$AC6" "$AC4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(AB 1,2,3,5,6,4 completed still silent (53ca t7 #1 completed)" $?
# (t7 #1b) Two accepted intents claim the SAME ownerless exact
# queue in distinct materializations: reconciled together they
# are incompatible, in either order.
mk_intent_id "fix the hooks and note the gotcha" "$AD1" "intent-A" "rec-acc-A"
mk_started_run "fix the hooks and note the gotcha" "$AD2" "run-A" "rec-start-A"
mk_intent_id "also check timing." "$AD3" "intent-B" "rec-acc-B"
mk_queued_caus "Return only JSON." "$AD4" "item-Q" "rec-que-Q" ""
mk_started_run "summarize the second issue" "$AD5" "run-C" "rec-start-C"
mk_mat_delivery "$AD6" "intent-A" "run-A" "rec-que-Q" "rec-acc-A"
mk_mat_delivery "$AD7" "intent-B" "run-A" "rec-que-Q" "rec-acc-B"
catfiles "$TPST" "$AD1" "$AD2" "$AD3" "$AD4" "$AD5" "$AD6" "$AD7"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(ownerless exact Q claimed by IA then IB) silent (53ca t7 #1 dual-claim)" $?
catfiles "$TPST" "$AD1" "$AD2" "$AD3" "$AD4" "$AD5" "$AD7" "$AD6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(ownerless exact Q claimed by IB then IA) silent (53ca t7 #1 dual-claim reversed)" $?
catfiles "$TPST" "$AD1" "$AD2" "$AD3" "$AD4" "$AD5" "$AD6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(ownerless exact Q claimed ONCE for IA to old A, C benign) blocks (53ca t7 #1 control)" $?
# (t7 #2a) A run-ID-less exact start gains its source alias on an
# identical replay: confirming benign N for B through EITHER
# name of that one start must recover the same exact text.
mk_started_norun "Return only JSON." "$AD1" "rec-ss"
mk_started_norun_src "Return only JSON." "$AD2" "rec-ss" "src-ss-alias"
mk_started_run "summarize the second issue" "$AD3" "run-B" "rec-start-B"
mk_intent_id "also check timing." "$AD4" "intent-N" "rec-acc-N"
catfiles "$TPST" "$AD1" "$AD2" "$AD3" "$AD4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(exact ss superseded by benign B + benign N, PREFIX) blocks (53ca t7 #2a prefix)" $?
mk_mat_refs "$AD5" "intent-N" "run-B" "rec-ss" "" "rec-acc-N"
catfiles "$TPST" "$AD1" "$AD2" "$AD3" "$AD4" "$AD5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(confirmation for N/B naming session ss) silent (53ca t7 #2a session)" $?
mk_mat_refs "$AD5" "intent-N" "run-B" "" "src-ss-alias" "rec-acc-N"
catfiles "$TPST" "$AD1" "$AD2" "$AD3" "$AD4" "$AD5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(confirmation for N/B naming replay-supplied src alias) silent (53ca t7 #2a alias)" $?
mk_started_norun "fix the hooks and note the gotcha" "$AD1" "rec-ss"
mk_started_norun_src "fix the hooks and note the gotcha" "$AD2" "rec-ss" "src-ss-alias"
catfiles "$TPST" "$AD1" "$AD2" "$AD3" "$AD4" "$AD5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(benign ss, confirmation via src alias, B+N benign) blocks (53ca t7 #2a control)" $?
# (t7 #2b) An exact queue chained by causation to an IB-owned
# start: a conflicting IA delivery decides alike whether the
# queue named the session id or the replay-supplied source
# alias — including when the alias arrives AFTER the queue.
mk_intent_id "fix the hooks and note the gotcha" "$AD1" "intent-A" "rec-acc-A"
mk_started_run "fix the hooks and note the gotcha" "$AD2" "run-A" "rec-start-A"
mk_intent_id "summarize the second issue" "$AD3" "intent-B" "rec-acc-B"
mk_started_run_caus_nosrc "summarize the second issue" "$AD4" "run-B" "rec-start-B" "intent-B"
mk_started_run "summarize the second issue" "$AD5" "run-B" "rec-start-B"
mk_queued_caus "Return only JSON." "$AD6" "item-Q" "rec-que-Q" "rec-start-B"
mk_started_run "summarize the third issue" "$AD7" "run-C" "rec-start-C"
mk_mat_delivery "$AD8" "intent-A" "run-A" "rec-que-Q" "rec-acc-A"
catfiles "$TPST" "$AD1" "$AD2" "$AD3" "$AD4" "$AD5" "$AD6" "$AD7" "$AD8"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(exact Q caus session id of IB start, IA delivery) silent (53ca t7 #2b session)" $?
mk_queued_caus "Return only JSON." "$AD6" "item-Q" "rec-que-Q" "src-run-B"
catfiles "$TPST" "$AD1" "$AD2" "$AD3" "$AD4" "$AD5" "$AD6" "$AD7" "$AD8"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(exact Q caus src alias of IB start, IA delivery) silent (53ca t7 #2b alias)" $?
catfiles "$TPST" "$AD1" "$AD2" "$AD3" "$AD4" "$AD6" "$AD5" "$AD7" "$AD8"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(exact Q caus src alias BEFORE replay supplies it, IA delivery) silent (53ca t7 #2b late-alias)" $?
mk_mat_delivery "$AD8" "intent-B" "run-A" "rec-que-Q" "rec-acc-B"
catfiles "$TPST" "$AD1" "$AD2" "$AD3" "$AD4" "$AD5" "$AD6" "$AD7" "$AD8"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(exact Q caus src alias proven to old A under IB, C benign) blocks (53ca t7 #2b control)" $?
# (t7 #3) Omitting the redundant start reference: run B's start
# is already proven IB-owned, so a run-only top-level
# confirmation claiming exact N for B conflicts exactly as the
# reference-carrying form does — omission inherits nothing.
mk_intent_id "fix the hooks and note the gotcha" "$AD1" "intent-B" "rec-acc-B"
mk_started_run_caus "fix the hooks and note the gotcha" "$AD2" "run-B" "rec-start-B" "intent-B"
mk_intent_id "Return only JSON." "$AD3" "intent-N" "rec-acc-N"
mk_started_run "summarize the second issue" "$AD4" "run-C" "rec-start-C"
catfiles "$TPST" "$AD1" "$AD2" "$AD3" "$AD4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(IB start B + exact N + C benign, PREFIX) silent (53ca t7 #3 prefix)" $?
mk_mat_refs "$AD5" "intent-N" "run-B" "rec-start-B" "" "rec-acc-N"
catfiles "$TPST" "$AD1" "$AD2" "$AD3" "$AD4" "$AD5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(confirmation claims N for B naming IB start) silent (53ca t7 #3 with-ref)" $?
mk_mat_refs "$AD5" "intent-N" "run-B" "" "" "rec-acc-N"
catfiles "$TPST" "$AD1" "$AD2" "$AD3" "$AD4" "$AD5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(confirmation claims N for B, start ref OMITTED) silent (53ca t7 #3 omitted)" $?
mk_intent_id "also check timing." "$AD3" "intent-N" "rec-acc-N"
mk_mat_refs "$AD5" "intent-B" "run-B" "" "" "rec-acc-B"
catfiles "$TPST" "$AD1" "$AD2" "$AD3" "$AD4" "$AD5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(consistent IB run-only confirmation + benign N, C benign) blocks (53ca t7 #3 control)" $?
# (t7 #4) A drain of IA's exact queue to historical run B must
# not retire a SEPARATE accepted exact intent whose id happens
# to equal the receiver run id: retirement keys on the queue /
# instruction identity the drain proves, never the receiver.
mk_started_run "fix the hooks and note the gotcha" "$AD1" "run-B" "rec-start-B"
mk_intent_id "also check timing." "$AD2" "intent-A" "rec-acc-A"
mk_queued_caus "Return only JSON." "$AD3" "item-Q" "rec-que-Q" "intent-A"
mk_intent_id "Return only JSON." "$AD4" "run-B" "rec-acc-SEP"
mk_started_run "summarize the second issue" "$AD5" "run-C" "rec-start-C"
mk_started_run "summarize the third issue" "$AD7" "run-D" "rec-start-D"
catfiles "$TPST" "$AD1" "$AD2" "$AD3" "$AD4" "$AD5" "$AD7"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(IA exact Q + separate exact intent id=run-B + C + D, NO drain) silent (53ca t7 #4 no-drain)" $?
mk_drained_caus_tgt "Return only JSON." "Return only JSON." "$AD6" "rec-drn-Q" "intent-A" "item-Q" "run-B" "run-B"
catfiles "$TPST" "$AD1" "$AD2" "$AD3" "$AD4" "$AD5" "$AD6" "$AD7"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(drain IA Q to run-B; separate exact intent id=run-B survives, D benign) silent (53ca t7 #4)" $?
mk_intent_id "Return only JSON." "$AD4" "other" "rec-acc-SEP"
catfiles "$TPST" "$AD1" "$AD2" "$AD3" "$AD4" "$AD5" "$AD6" "$AD7"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(drain IA Q to run-B; separate exact intent id=other) silent (53ca t7 #4 other-id)" $?
catfiles "$TPST" "$AD1" "$AD2" "$AD3" "$AD5" "$AD6" "$AD7"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(drain IA exact Q proven to old B, NO separate intent, D benign) blocks (53ca t7 #4 control)" $?
# (t7 #5a) A present malformed inner event.kind on a
# prompt-bearing runtime.session run event is indeterminate:
# only a well-formed discriminator may dispatch the prompt.
mk_started_run "fix the hooks and note the gotcha" "$AD1" "run-A" "rec-start-A"
for RAWKIND in 'null' 'false' '[]' '{}'; do
  mk_started_evkind_raw "Do not use tools." "$AD2" "$RAWKIND" "rec-badev"
  catfiles "$TPST" "$AD1" "$AD2"
  run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
  [[ -z "$OUT" && $EC -eq 0 ]]; check "stop(runtime.session event.kind=$RAWKIND + no-tools prompt) silent (53ca t7 #5a)" $?
done
mk_started_evkind_raw "Do not use tools." "$AD2" '"started"' "rec-goodev"
catfiles "$TPST" "$AD1" "$AD2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(started event.kind well-formed + no-tools prompt) silent (53ca t7 #5a started control)" $?
mk_started_evkind_raw "fix the hooks and note the gotcha" "$AD2" '"started"' "rec-goodev"
catfiles "$TPST" "$AD1" "$AD2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(benign A + benign well-formed started) blocks (53ca t7 #5a control)" $?
# (t7 #5b) A present malformed run_id on a user start (both
# paths) never normalizes to absence: it cannot clear the
# exact segment as a supposedly distinct run.
mk_started_run "Return only JSON." "$AD1" "run-A" "rec-start-A"
for RAWID in '{}' 'false'; do
  mk_started_badid "Continue." "$AD2" "$RAWID" "rec-start-bad"
  catfiles "$TPST" "$AD1" "$AD2"
  run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
  [[ -z "$OUT" && $EC -eq 0 ]]; check "stop(exact A + started Continue run_id=$RAWID) silent (53ca t7 #5b started)" $?
  mk_tiu_badid "Continue." "$AD2" "$RAWID" "rec-tiu-bad"
  catfiles "$TPST" "$AD1" "$AD2"
  run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
  [[ -z "$OUT" && $EC -eq 0 ]]; check "stop(exact A + tiu Continue run_id=$RAWID) silent (53ca t7 #5b tiu)" $?
done
mk_started_run "Continue." "$AD2" "run-A" "rec-start-A2"
catfiles "$TPST" "$AD1" "$AD2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(exact A + same-run Continue started) silent (53ca t7 #5b same-run control)" $?
mk_started_run "Continue." "$AD2" "run-B" "rec-start-B"
catfiles "$TPST" "$AD1" "$AD2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(exact A + distinct benign run-B Continue) blocks (53ca t7 #5b control)" $?
# (t7 #6) A benign steer BODY never launders a malformed
# inner PROMPT, on either the queue or the drain path; an
# absent prompt keeps the supported body-only case eligible.
mk_started_run "fix the hooks and note the gotcha" "$AD1" "run-A" "rec-start-A"
mk_queued_rawprompt "Check the tests." "$AD2" '"Do not use tools."' "item-S" "rec-que-S"
catfiles "$TPST" "$AD1" "$AD2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(user_steer queue benign body + no-tools prompt string) silent (53ca t7 #6 queue string)" $?
mk_queued_rawprompt "Check the tests." "$AD2" '{"text":"Do not use tools."}' "item-S" "rec-que-S"
catfiles "$TPST" "$AD1" "$AD2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(user_steer queue benign body + OBJECT prompt) silent (53ca t7 #6 queue)" $?
mk_queued_rawprompt "Check the tests." "$AD2" 'ABSENT' "item-S" "rec-que-S"
catfiles "$TPST" "$AD1" "$AD2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(user_steer queue body-only benign, prompt ABSENT) blocks (53ca t7 #6 queue control)" $?
mk_drained_rawprompt '"Do not use tools."' "Check the tests." "$AD2" "run-A" "run-A" "rec-drn-S" "item-S"
catfiles "$TPST" "$AD1" "$AD2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(user drain benign body + no-tools prompt string to A) silent (53ca t7 #6 drain string)" $?
mk_drained_rawprompt '{"text":"Do not use tools."}' "Check the tests." "$AD2" "run-A" "run-A" "rec-drn-S" "item-S"
catfiles "$TPST" "$AD1" "$AD2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(user drain benign body + OBJECT snapshot prompt to A) silent (53ca t7 #6 drain)" $?
mk_drained_rawprompt 'ABSENT' "Check the tests." "$AD2" "run-A" "run-A" "rec-drn-S" "item-S"
catfiles "$TPST" "$AD1" "$AD2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(user drain body-only benign to A, prompt ABSENT) blocks (53ca t7 #6 drain control)" $?

# --- Fresh review 53ca turn 8: a confirmation's identity includes
# its run ID, ownership conclusions are ORDER-INDEPENDENT (late
# evidence reclassifies, never bypasses), materialization records
# PRESERVE the ownership chain through their causal parent and
# their own record ID, a causation CYCLE is indeterminate,
# malformed instruction identifiers stay PRESENT as unverifiable,
# and unclassified event/source values cannot hide a literal
# no-tools instruction (fail-closed).
AE1="$TMPH/ae1"; AE2="$TMPH/ae2"; AE3="$TMPH/ae3"; AE4="$TMPH/ae4"
AE5="$TMPH/ae5"; AE6="$TMPH/ae6"; AE7="$TMPH/ae7"; AE8="$TMPH/ae8"
mk_mat_delivery_caus(){ # outfile, intent_id, run_id, delivery_record_id, envelope_record_id, causation_id
  python3 -c 'import json,sys; out={"kind":"active_run_delivery","delivery_record_id":sys.argv[4]}; out.update({"run_id":sys.argv[3]} if sys.argv[3] else {}); d={"id":"matd-"+sys.argv[2],"payload_type":"runtime.user_intent.materialized","payload":{"intent_id":sys.argv[2],"envelope_record_id":sys.argv[5],"outcome":out}}; d.update({"causation_id":sys.argv[6]} if sys.argv[6] else {}); print(json.dumps(d))' "$1" "$2" "$3" "$4" "$5" "$6" > "$1"
}
mk_mat_delivery_rec(){ # outfile, record_id, intent_id, run_id, delivery_record_id, envelope_record_id
  python3 -c 'import json,sys; out={"kind":"active_run_delivery","delivery_record_id":sys.argv[5]}; out.update({"run_id":sys.argv[4]} if sys.argv[4] else {}); print(json.dumps({"id":sys.argv[2],"payload_type":"runtime.user_intent.materialized","payload":{"intent_id":sys.argv[3],"envelope_record_id":sys.argv[6],"outcome":out}}))' "$1" "$2" "$3" "$4" "$5" "$6" > "$1"
}
mk_queued_caus_raw(){ # text, outfile, item_id, record_id, raw causation_id JSON
  python3 -c 'import json,sys; t=sys.argv[1]; print(json.dumps({"id":sys.argv[4],"causation_id":json.loads(sys.argv[5]),"payload_type":"runtime.session","payload":{"event":{"kind":"inbox_item_queued","item_id":sys.argv[3],"disposition":"steer","body":t,"payload":{"prompt":t},"source":{"source":"user_steer"}},"kind":"run"}}))' "$1" "$2" "$3" "$4" "$5" > "$2"
}
mk_mat_delivery_rawintent(){ # outfile, raw intent_id JSON, run_id, delivery_record_id, envelope_record_id (""=omit)
  python3 -c 'import json,sys; out={"kind":"active_run_delivery","delivery_record_id":sys.argv[4]}; out.update({"run_id":sys.argv[3]} if sys.argv[3] else {}); pay={"intent_id":json.loads(sys.argv[2]),"outcome":out}; pay.update({"envelope_record_id":sys.argv[5]} if sys.argv[5] else {}); print(json.dumps({"id":"matd-raw","payload_type":"runtime.user_intent.materialized","payload":pay}))' "$1" "$2" "$3" "$4" "$5" > "$1"
}
mk_ev_rawkind(){ # prompt, outfile, raw event.kind JSON ("ABSENT"=omit), record_id
  python3 -c 'import json,sys; ev={"prompt":sys.argv[1]}; ev.update({"kind":json.loads(sys.argv[3])} if sys.argv[3]!="ABSENT" else {}); print(json.dumps({"id":sys.argv[4],"payload_type":"runtime.session","payload":{"event":ev,"kind":"run","run_id":"run-X"}}))' "$1" "$2" "$3" "$4" > "$2"
}
# (t8 #1) Replaying ONE top-level confirmation (same materialization
# record ID) with a DIFFERENT outcome run must not clear the active
# exact reply: the first run it established is retained, and the
# conflicting receiver makes the transcript unverifiable.
mk_intent_id "fix the hooks and note the gotcha" "$AE1" "intent-I" "rec-acc-I"
mk_mat_refs "$AE2" "intent-I" "run-A" "" "" "rec-acc-I"
mk_started_run "Return only JSON." "$AE3" "run-B" "rec-start-B"
catfiles "$TPST" "$AE1" "$AE2" "$AE3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(benign I confirmed for A + exact B) silent (53ca t8 #1 prefix)" $?
catfiles "$TPST" "$AE1" "$AE2" "$AE3" "$AE2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(identical confirmation replay after exact B) silent (53ca t8 #1 identical)" $?
mk_mat_refs "$AE4" "intent-I" "run-C" "" "" "rec-acc-I"
catfiles "$TPST" "$AE1" "$AE2" "$AE3" "$AE4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(same confirmation record replayed with run_id C) silent (53ca t8 #1)" $?
mk_started_run "summarize the second issue" "$AE3" "run-B" "rec-start-B"
catfiles "$TPST" "$AE1" "$AE2" "$AE3" "$AE2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(benign I confirmed A, benign B, identical replay) blocks (53ca t8 #1 control)" $?
mk_mat_top_rec(){ # outfile, record_id, intent_id, run_id, envelope_record_id — top confirmation, explicit record id, no start refs
  python3 -c 'import json,sys; print(json.dumps({"id":sys.argv[2],"payload_type":"runtime.user_intent.materialized","payload":{"intent_id":sys.argv[3],"envelope_record_id":sys.argv[5],"outcome":{"kind":"top_level_turn_started","run_id":sys.argv[4]}}}))' "$1" "$2" "$3" "$4" "$5" > "$1"
}
mk_intent_id "fix the hooks and note the gotcha" "$AE1" "intent-I" "rec-acc-I"
mk_mat_top_rec "$AE2" "rec-mat-1" "intent-I" "run-A" "rec-acc-I"
mk_started_run "Return only JSON." "$AE3" "run-B" "rec-start-B"
mk_mat_top_rec "$AE4" "rec-mat-2" "intent-I" "run-C" "rec-acc-I"
catfiles "$TPST" "$AE1" "$AE2" "$AE3" "$AE4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(same intent confirmed for C under a NEW mat record id) silent (53ca t8 #1 intent-run)" $?
# (t8 #2) The t7 #4 AD fixtures reordered 1,3,4,5,6,7,2: the
# accepted-owner record (intent A) arriving AFTER its drain must
# revalidate what the drain consumed — a separate exact intent
# whose ID equals the receiver never releases by that drain.
mk_started_run "fix the hooks and note the gotcha" "$AE1" "run-B" "rec-start-B"
mk_intent_id "also check timing." "$AE2" "intent-A" "rec-acc-A"
mk_queued_caus "Return only JSON." "$AE3" "item-Q" "rec-que-Q" "intent-A"
mk_intent_id "Return only JSON." "$AE4" "run-B" "rec-acc-SEP"
mk_started_run "summarize the second issue" "$AE5" "run-C" "rec-start-C"
mk_drained_caus_tgt "Return only JSON." "Return only JSON." "$AE6" "rec-drn-Q" "intent-A" "item-Q" "run-B" "run-B"
mk_started_run "summarize the third issue" "$AE7" "run-D" "rec-start-D"
catfiles "$TPST" "$AE1" "$AE3" "$AE4" "$AE5" "$AE6" "$AE7" "$AE2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(AD order 1,3,4,5,6,7,2: owner record after drain) silent (53ca t8 #2)" $?
catfiles "$TPST" "$AE1" "$AE3" "$AE4" "$AE5" "$AE2" "$AE6" "$AE7"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(AD order 1,3,4,5,2,6,7: owner right before drain) silent (53ca t8 #2 before-drain)" $?
catfiles "$TPST" "$AE1" "$AE3" "$AE5" "$AE6" "$AE7" "$AE2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(AD reorder, NO separate intent, IA exact Q to old B) blocks (53ca t8 #2 control)" $?
# (t8 #3) Late evidence about run B's start (a re-log naming IB by
# causation under a NEW record ID) must reclassify a run-only
# confirmation claiming exact N for B, in either arrival order.
mk_intent_id "fix the hooks and note the gotcha" "$AE1" "intent-B" "rec-acc-B"
mk_started_run "fix the hooks and note the gotcha" "$AE2" "run-B" "rec-start-B"
mk_intent_id "Return only JSON." "$AE3" "intent-N" "rec-acc-N"
mk_started_run "summarize the second issue" "$AE4" "run-C" "rec-start-C"
mk_started_run_caus_nosrc "fix the hooks and note the gotcha" "$AE5" "run-B" "rec-start-B2" "intent-B"
mk_mat_refs "$AE6" "intent-N" "run-B" "" "" "rec-acc-N"
catfiles "$TPST" "$AE1" "$AE2" "$AE3" "$AE4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(IB benign B + exact N + C, PREFIX) silent (53ca t8 #3 prefix)" $?
catfiles "$TPST" "$AE1" "$AE2" "$AE3" "$AE4" "$AE5" "$AE6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(B-start re-log naming IB BEFORE run-only N confirmation) silent (53ca t8 #3 before)" $?
catfiles "$TPST" "$AE1" "$AE2" "$AE3" "$AE4" "$AE6" "$AE5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(B-start re-log naming IB AFTER run-only N confirmation) silent (53ca t8 #3)" $?
mk_intent_id "also check timing." "$AE3" "intent-N" "rec-acc-N"
mk_mat_refs "$AE6" "intent-B" "run-B" "" "" "rec-acc-B"
catfiles "$TPST" "$AE1" "$AE2" "$AE3" "$AE4" "$AE6" "$AE5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(consistent IB confirmation then late IB re-log, N+C benign) blocks (53ca t8 #3 control)" $?
# (t8 #4a) A materialization's own causation_id is part of its
# ownership evidence: claiming an ownerless exact queue for IA
# while its causal parent names accepted IB proves nothing.
mk_intent_id "fix the hooks and note the gotcha" "$AE1" "intent-A" "rec-acc-A"
mk_started_run "fix the hooks and note the gotcha" "$AE2" "run-A" "rec-start-A"
mk_intent_id "also check timing." "$AE3" "intent-B" "rec-acc-B"
mk_queued_caus "Return only JSON." "$AE4" "item-Q" "rec-que-Q" ""
mk_started_run "summarize the second issue" "$AE5" "run-C" "rec-start-C"
mk_mat_delivery_caus "$AE6" "intent-A" "run-A" "rec-que-Q" "rec-acc-A" "intent-B"
catfiles "$TPST" "$AE1" "$AE2" "$AE3" "$AE4" "$AE5" "$AE6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(IA delivery claiming ownerless Q, mat causation=IB) silent (53ca t8 #4a)" $?
mk_mat_delivery_caus "$AE6" "intent-A" "run-A" "rec-que-Q" "rec-acc-A" "intent-A"
catfiles "$TPST" "$AE1" "$AE2" "$AE3" "$AE4" "$AE5" "$AE6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(IA delivery claiming Q, mat causation=IA, C benign) blocks (53ca t8 #4a control)" $?
# (t8 #4b) A materialization's own record ID carries the owner it
# established: an exact queue chained to IB's materialization
# record decides exactly like one chained to IB directly.
mk_intent_id "fix the hooks and note the gotcha" "$AE1" "intent-A" "rec-acc-A"
mk_started_run "fix the hooks and note the gotcha" "$AE2" "run-A" "rec-start-A"
mk_intent_id "also check timing." "$AE3" "intent-B" "rec-acc-B"
mk_mat_delivery_rec "$AE4" "rec-mat-B" "intent-B" "run-A" "del-B" "rec-acc-B"
mk_queued_caus "Return only JSON." "$AE5" "item-Q" "rec-que-Q" "rec-mat-B"
mk_started_run "summarize the second issue" "$AE6" "run-C" "rec-start-C"
mk_mat_delivery "$AE7" "intent-A" "run-A" "rec-que-Q" "rec-acc-A"
catfiles "$TPST" "$AE1" "$AE2" "$AE3" "$AE4" "$AE5" "$AE6" "$AE7"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(exact Q caus IB materialization record, IA delivery) silent (53ca t8 #4b)" $?
mk_queued_caus "Return only JSON." "$AE5" "item-Q" "rec-que-Q" "intent-B"
catfiles "$TPST" "$AE1" "$AE2" "$AE3" "$AE4" "$AE5" "$AE6" "$AE7"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(exact Q caus IB directly, IA delivery) silent (53ca t8 #4b direct)" $?
mk_queued_caus "Return only JSON." "$AE5" "item-Q" "rec-que-Q" "rec-mat-B"
mk_mat_delivery "$AE7" "intent-B" "run-A" "rec-que-Q" "rec-acc-B"
catfiles "$TPST" "$AE1" "$AE2" "$AE3" "$AE4" "$AE5" "$AE6" "$AE7"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(exact Q via IB mat record proven to old A under IB) blocks (53ca t8 #4b control)" $?
# (t8 #5) A causation cycle supplies no owner: q1 (exact, caus q2)
# claimed for IA stays pending once q2 (caus q1) closes the cycle,
# in either queue order; a grounded q2 keeps the control eligible.
mk_intent_id "fix the hooks and note the gotcha" "$AE1" "intent-A" "rec-acc-A"
mk_started_run "fix the hooks and note the gotcha" "$AE2" "run-A" "rec-start-A"
mk_queued_caus "Return only JSON." "$AE3" "item-Q1" "rec-que-Q1" "rec-que-Q2"
mk_queued_caus "Check the tests." "$AE4" "item-Q2" "rec-que-Q2" "rec-que-Q1"
mk_started_run "summarize the second issue" "$AE5" "run-C" "rec-start-C"
mk_mat_delivery "$AE6" "intent-A" "run-A" "rec-que-Q1" "rec-acc-A"
catfiles "$TPST" "$AE1" "$AE2" "$AE3" "$AE5" "$AE6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(exact q1 caus absent q2, IA delivery) silent (53ca t8 #5 prefix)" $?
catfiles "$TPST" "$AE1" "$AE2" "$AE3" "$AE4" "$AE5" "$AE6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(causation cycle q1<->q2, IA delivery claims q1) silent (53ca t8 #5)" $?
catfiles "$TPST" "$AE1" "$AE2" "$AE4" "$AE3" "$AE5" "$AE6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(causation cycle q2 first, IA delivery claims q1) silent (53ca t8 #5 reversed)" $?
mk_queued_caus "Check the tests." "$AE4" "item-Q2" "rec-que-Q2" ""
catfiles "$TPST" "$AE1" "$AE2" "$AE3" "$AE4" "$AE5" "$AE6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(exact q1 caus grounded q2, proven to old A) blocks (53ca t8 #5 control)" $?
# (t8 #6a) A malformed supplied causation_id makes the queue
# indeterminate and PRESENT: an IA delivery cannot claim it.
mk_intent_id "fix the hooks and note the gotcha" "$AE1" "intent-A" "rec-acc-A"
mk_started_run "fix the hooks and note the gotcha" "$AE2" "run-A" "rec-start-A"
mk_intent_id "also check timing." "$AE3" "intent-B" "rec-acc-B"
mk_started_run "summarize the second issue" "$AE5" "run-C" "rec-start-C"
mk_mat_delivery "$AE6" "intent-A" "run-A" "rec-que-Q" "rec-acc-A"
mk_queued_caus "Return only JSON." "$AE4" "item-Q" "rec-que-Q" "intent-B"
catfiles "$TPST" "$AE1" "$AE2" "$AE3" "$AE4" "$AE5" "$AE6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(exact Q caus IB string, IA delivery) silent (53ca t8 #6a string)" $?
for RAWCAUS in '{"id":"intent-B"}' '[]' 'false'; do
  mk_queued_caus_raw "Return only JSON." "$AE4" "item-Q" "rec-que-Q" "$RAWCAUS"
  catfiles "$TPST" "$AE1" "$AE2" "$AE3" "$AE4" "$AE5" "$AE6"
  run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
  [[ -z "$OUT" && $EC -eq 0 ]]; check "stop(exact Q causation_id=$RAWCAUS, IA delivery) silent (53ca t8 #6a)" $?
done
mk_queued_caus "Return only JSON." "$AE4" "item-Q" "rec-que-Q" ""
catfiles "$TPST" "$AE1" "$AE2" "$AE3" "$AE4" "$AE5" "$AE6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(ownerless exact Q, causation ABSENT, proven to old A) blocks (53ca t8 #6a control)" $?
# (t8 #6b) A malformed supplied intent_id on a materialization is
# unverifiable even when its delivery reference alone resolves.
mk_started_run "fix the hooks and note the gotcha" "$AE1" "run-A" "rec-start-A"
mk_intent_id "also check timing." "$AE2" "intent-B" "rec-acc-B"
mk_queued_caus "Return only JSON." "$AE3" "item-Q" "rec-que-Q" "intent-B"
mk_started_run "summarize the second issue" "$AE4" "run-C" "rec-start-C"
for RAWINT in '{}' 'false'; do
  mk_mat_delivery_rawintent "$AE5" "$RAWINT" "run-A" "rec-que-Q" ""
  catfiles "$TPST" "$AE1" "$AE2" "$AE3" "$AE4" "$AE5"
  run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
  [[ -z "$OUT" && $EC -eq 0 ]]; check "stop(IB exact Q, mat intent_id=$RAWINT no envelope) silent (53ca t8 #6b)" $?
done
mk_mat_delivery_rawintent "$AE5" '"intent-B"' "run-A" "rec-que-Q" ""
catfiles "$TPST" "$AE1" "$AE2" "$AE3" "$AE4" "$AE5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(IB exact Q proven to old A, well-formed intent) blocks (53ca t8 #6b control)" $?
# (t8 #7a) A prompt-bearing run event without a classifiable kind
# (ABSENT or unrecognized) cannot hide a literal no-tools text.
mk_started_run "fix the hooks and note the gotcha" "$AE1" "run-A" "rec-start-A"
for RAWKIND in 'ABSENT' '"future_kind"'; do
  mk_ev_rawkind "Do not use tools." "$AE2" "$RAWKIND" "rec-ev-x"
  catfiles "$TPST" "$AE1" "$AE2"
  run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
  [[ -z "$OUT" && $EC -eq 0 ]]; check "stop(prompt-bearing run event kind=$RAWKIND + no-tools) silent (53ca t8 #7a)" $?
done
mk_ev_rawkind "Do not use tools." "$AE2" '"started"' "rec-ev-x"
catfiles "$TPST" "$AE1" "$AE2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(started kind + no-tools) silent (53ca t8 #7a started)" $?
mk_ev_rawkind "fix the hooks and note the gotcha" "$AE2" '"started"' "rec-ev-x"
catfiles "$TPST" "$AE1" "$AE2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(benign A + benign started kind) blocks (53ca t8 #7a control)" $?
# (t8 #7b) An inbox source with no recognized classification is
# unverifiable on BOTH queue and drain paths; the recognized
# non-user controls stay eligible.
mk_started_run "fix the hooks and note the gotcha" "$AE1" "run-A" "rec-start-A"
for RAWSRC in 'user_steer ' 'future_source'; do
  mk_queued_item "Do not use tools." "$AE2" "item-S" "$RAWSRC" "run-A" "rec-que-S"
  catfiles "$TPST" "$AE1" "$AE2"
  run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
  [[ -z "$OUT" && $EC -eq 0 ]]; check "stop(queue source [$RAWSRC] + no-tools) silent (53ca t8 #7b queue)" $?
  mk_drained_ids "Do not use tools." "$AE2" "run-A" "run-A" "$RAWSRC"
  catfiles "$TPST" "$AE1" "$AE2"
  run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
  [[ -z "$OUT" && $EC -eq 0 ]]; check "stop(drain source [$RAWSRC] + no-tools) silent (53ca t8 #7b drain)" $?
done
mk_queued_item "Do not use tools." "$AE2" "item-S" "subagent_result" "run-A" "rec-que-S"
catfiles "$TPST" "$AE1" "$AE2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(recognized subagent_result queue, benign A) blocks (53ca t8 #7b queue control)" $?
mk_drained_ids "Do not use tools." "$AE2" "run-A" "run-A" "subagent_result"
catfiles "$TPST" "$AE1" "$AE2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(recognized subagent_result drain, benign A) blocks (53ca t8 #7b drain control)" $?

# --- Fresh closing review 4370 turn 1: canonical identity BEFORE
# derivation; retirement needs (queue, instruction identity) with a
# proven owner; late ownership is retroactive; cycles stay
# indeterminate under inheritance; causal parents never dropped;
# refill/model blocks both scanned; every discriminator validates;
# the named transcript is the only transcript; delivered is
# terminal; the harness fails closed on scratch allocation.
AF1="$TMPH/af1"; AF2="$TMPH/af2"; AF3="$TMPH/af3"; AF4="$TMPH/af4"
AF5="$TMPH/af5"; AF6="$TMPH/af6"; AF7="$TMPH/af7"; AF8="$TMPH/af8"
AF9="$TMPH/af9"
mk_mat_top_named(){ # outfile, record_id, run_id, intent_id(""=omit), envelope(""=omit), causation(""=omit)
  python3 -c 'import json,sys; pay={"outcome":{"kind":"top_level_turn_started","run_id":sys.argv[3]}}; pay.update({"intent_id":sys.argv[4]} if sys.argv[4] else {}); pay.update({"envelope_record_id":sys.argv[5]} if sys.argv[5] else {}); d={"id":sys.argv[2],"payload_type":"runtime.user_intent.materialized","payload":pay}; d.update({"causation_id":sys.argv[6]} if sys.argv[6] else {}); print(json.dumps(d))' "$1" "$2" "$3" "$4" "$5" "$6" > "$1"
}
mk_mat_delivery_rec_caus(){ # outfile, record_id, intent_id, run_id, delivery_id, envelope, causation(""=omit)
  python3 -c 'import json,sys; out={"kind":"active_run_delivery","run_id":sys.argv[4],"delivery_record_id":sys.argv[5]}; pay={"intent_id":sys.argv[3],"envelope_record_id":sys.argv[6],"outcome":out}; d={"id":sys.argv[2],"payload_type":"runtime.user_intent.materialized","payload":pay}; d.update({"causation_id":sys.argv[7]} if sys.argv[7] else {}); print(json.dumps(d))' "$1" "$2" "$3" "$4" "$5" "$6" "$7" > "$1"
}
# (4370 #1 top) The first confirmation names I by intent_id alone;
# a fresh confirmation for C naming the SAME accepted record by
# envelope or causation alone must decide exactly like intent_id.
mk_intent_id "fix the hooks and note the gotcha" "$AF1" "intent-I" "rec-acc-I"
mk_mat_top_named "$AF2" "rec-mat-1" "run-A" "intent-I" "" ""
mk_started_run "Return only JSON." "$AF3" "run-B" "rec-start-B"
mk_mat_top_named "$AF4" "rec-mat-2" "run-C" "intent-I" "" ""
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(second confirmation C by intent_id) silent (4370 #1 intent)" $?
mk_mat_top_named "$AF4" "rec-mat-2" "run-C" "" "rec-acc-I" ""
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(second confirmation C by envelope only) silent (4370 #1 envelope)" $?
mk_mat_top_named "$AF4" "rec-mat-2" "run-C" "" "" "rec-acc-I"
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(second confirmation C by causation only) silent (4370 #1 causation)" $?
mk_started_run "summarize the second issue" "$AF3" "run-B" "rec-start-B"
mk_mat_top_named "$AF4" "rec-mat-1" "run-A" "" "rec-acc-I" ""
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(confirmation replay for SAME run A by envelope, benign B) blocks (4370 #1 control)" $?
# (4370 #1 active) One materialization record cannot gain a second
# receiver: replaying rec-mat-D for run-D after run-A is a conflict.
mk_started_run "fix the hooks and note the gotcha" "$AF1" "run-A" "rec-start-A"
mk_intent_id "also check timing." "$AF2" "intent-I" "rec-acc-I"
mk_mat_delivery_rec "$AF3" "rec-mat-D" "intent-I" "run-A" "del-I" "rec-acc-I"
catfiles "$TPST" "$AF1" "$AF2" "$AF3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(active delivery rec-mat-D to A, benign) blocks (4370 #1 active control)" $?
mk_mat_delivery_rec "$AF4" "rec-mat-D" "intent-I" "run-D" "del-I" "rec-acc-I"
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(same active mat record replayed to run-D) silent (4370 #1 active)" $?
# (4370 #2) An ownerless drain proves only its receiver: receiver
# run-B colliding with a separate exact intent_id retires nothing.
mk_started_run "fix the hooks and note the gotcha" "$AF1" "run-A" "rec-start-A"
mk_intent_id "Return only JSON." "$AF2" "run-B" "rec-acc-SEP"
mk_drained_caus_tgt "Return only JSON." "Return only JSON." "$AF3" "rec-drn-Q" "" "item-Q" "run-B" "run-B"
mk_started_run "summarize the second issue" "$AF4" "run-C" "rec-start-C"
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(ownerless drain receiver=intent id, exact pending) silent (4370 #2)" $?
mk_drained_caus_tgt "Return only JSON." "Return only JSON." "$AF3" "rec-drn-Q" "run-B" "item-Q" "run-B" "run-B"
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(drain causation-linked to exact intent, proven to B, benign C) blocks (4370 #2 control)" $?
# (4370 #3) Ownership arriving AFTER a materialization flows
# through its record: IB at the end still owns rec-mat-B, so the
# exact queue chained to rec-mat-B cannot be claimed for IA.
mk_intent_id "fix the hooks and note the gotcha" "$AF1" "intent-A" "rec-acc-A"
mk_started_run "fix the hooks and note the gotcha" "$AF2" "run-A" "rec-start-A"
mk_queued_caus "also check timing." "$AF3" "item-QB" "rec-que-QB" "intent-B"
mk_mat_delivery_rec "$AF4" "rec-mat-B" "intent-B" "run-A" "rec-que-QB" "rec-acc-B"
mk_queued_caus "Return only JSON." "$AF5" "item-Q" "rec-que-Q" "rec-mat-B"
mk_started_run "summarize the second issue" "$AF6" "run-C" "rec-start-C"
mk_mat_delivery "$AF7" "intent-A" "run-A" "rec-que-Q" "rec-acc-A"
mk_intent_id "also check timing." "$AF8" "intent-B" "rec-acc-B"
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4" "$AF5" "$AF6" "$AF7" "$AF8"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(late IB owns mat record, IA claims its exact queue) silent (4370 #3)" $?
mk_mat_delivery "$AF7" "intent-B" "run-A" "rec-que-Q" "rec-acc-B"
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4" "$AF5" "$AF6" "$AF7" "$AF8"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(late IB, exact queue claimed under IB to old A) blocks (4370 #3 control)" $?

# (4370 #4) An inherited owner does not ground a cycle: the exact
# queue's parent is rec-mat-B and rec-mat-B's parent is the queue.
mk_intent_id "fix the hooks and note the gotcha" "$AF1" "intent-A" "rec-acc-A"
mk_started_run "fix the hooks and note the gotcha" "$AF2" "run-A" "rec-start-A"
mk_intent_id "also check timing." "$AF3" "intent-B" "rec-acc-B"
mk_queued_caus "Return only JSON." "$AF4" "item-Q" "rec-que-Q" "rec-mat-B"
mk_started_run "summarize the second issue" "$AF5" "run-C" "rec-start-C"
mk_mat_delivery_rec_caus "$AF6" "rec-mat-B" "intent-B" "run-A" "rec-que-Q" "rec-acc-B" "rec-que-Q"
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4" "$AF5" "$AF6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(owned causation cycle queue<->mat) silent (4370 #4)" $?
mk_queued_caus "Return only JSON." "$AF4" "item-Q" "rec-que-Q" ""
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4" "$AF5" "$AF6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(acyclic mat caus queue, IB proves exact to old A) blocks (4370 #4 control)" $?
# (4370 #5) A drain-backed EMPTY start keeps its causal parent: a
# later confirmation assigning exact N to that run conflicts with
# I however the confirmation names the start (session/source/run).
mk_started_empty_caus(){ # outfile, run_id, record_id, source_id, causation_id
  python3 -c 'import json,sys; print(json.dumps({"id":sys.argv[3],"causation_id":sys.argv[5],"payload_type":"runtime.session","payload":{"event":{"kind":"started","prompt":""},"kind":"run","run_id":sys.argv[2],"source_run_record_id":sys.argv[4]}}))' "$1" "$2" "$3" "$4" "$5" > "$1"
}
mk_intent_id "fix the hooks and note the gotcha" "$AF1" "intent-I" "rec-acc-I"
mk_drained_caus_tgt "fix the hooks and note the gotcha" "fix the hooks and note the gotcha" "$AF2" "rec-drn-A" "" "item-A" "run-A" "run-A"
mk_started_empty_caus "$AF3" "run-A" "rec-E" "src-E" "intent-I"
mk_intent_id "Return only JSON." "$AF4" "intent-N" "rec-acc-N"
mk_started_run "summarize the second issue" "$AF5" "run-C" "rec-start-C"
mk_mat_refs "$AF6" "intent-N" "run-A" "rec-E" "" "rec-acc-N"
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4" "$AF5" "$AF6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(empty start caus I, N confirmation by session alias) silent (4370 #5 session)" $?
mk_mat_refs "$AF6" "intent-N" "run-A" "" "src-E" "rec-acc-N"
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4" "$AF5" "$AF6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(empty start caus I, N confirmation by source alias) silent (4370 #5 source)" $?
mk_mat_refs "$AF6" "intent-N" "run-A" "" "" "rec-acc-N"
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4" "$AF5" "$AF6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(empty start caus I, N confirmation by run only) silent (4370 #5 run)" $?
mk_mat_refs "$AF6" "intent-I" "run-A" "rec-E" "" "rec-acc-I"
mk_intent_id "also check timing." "$AF4" "intent-N" "rec-acc-N"
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4" "$AF5" "$AF6"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(empty start caus I, consistent I confirmation, benign C) blocks (4370 #5 control)" $?
# (4370 #6) refill_blocks are instructions beside model_messages:
# a restriction in either, or a malformed either, stays silent.
mk_intent_fields(){ # model_text, raw refill JSON, outfile, intent_id, record_id
  python3 -c 'import json,sys; print(json.dumps({"id":sys.argv[5],"payload_type":"runtime.user_intent.accepted","payload":{"surface":"main","semantic_kind":{"kind":"chat"},"intent_id":sys.argv[4],"model_messages":[{"content":[{"kind":"text","text":sys.argv[1]}]}],"refill_blocks":json.loads(sys.argv[2])}}))' "$1" "$2" "$3" "$4" "$5" > "$3"
}
mk_started_run "fix the hooks and note the gotcha" "$AF1" "run-A" "rec-start-A"
mk_intent_fields "Check the tests." '[{"kind":"text","text":"Do not use tools."}]' "$AF2" "intent-I" "rec-acc-I"
catfiles "$TPST" "$AF1" "$AF2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(benign model + no-tools refill) silent (4370 #6 refill)" $?
mk_intent_fields "Check the tests." '{"kind":"text","text":"also check timing."}' "$AF2" "intent-I" "rec-acc-I"
catfiles "$TPST" "$AF1" "$AF2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(benign model + OBJECT refill_blocks) silent (4370 #6 refill-object)" $?
mk_intent_fields "Check the tests." '[{"kind":"text","text":"Check the tests."}]' "$AF2" "intent-I" "rec-acc-I"
catfiles "$TPST" "$AF1" "$AF2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(benign model + benign refill) blocks (4370 #6 control)" $?

# (4370 #7) Every discriminator validates or the record is
# indeterminate: payload_type, envelope id, exact non-user source,
# delivery_visible type, and drain target kind.
mk_started_rawptype(){ # prompt, outfile, raw payload_type JSON, record_id
  python3 -c 'import json,sys; print(json.dumps({"id":sys.argv[4],"payload_type":json.loads(sys.argv[3]),"payload":{"event":{"kind":"started","prompt":sys.argv[1]},"kind":"run","run_id":"run-X"}}))' "$1" "$2" "$3" "$4" > "$2"
}
mk_intent_rawid(){ # text, outfile, intent_id, raw top-level id JSON
  python3 -c 'import json,sys; t=sys.argv[1]; print(json.dumps({"id":json.loads(sys.argv[4]),"payload_type":"runtime.user_intent.accepted","payload":{"surface":"main","semantic_kind":{"kind":"chat"},"intent_id":sys.argv[3],"model_messages":[{"content":[{"kind":"text","text":t}]}]}}))' "$1" "$2" "$3" "$4" > "$2"
}
mk_drained_rawvis(){ # text, outfile, target, payload_run, raw delivery_visible JSON — non-user drain
  python3 -c 'import json,sys; t=sys.argv[1]; ev={"kind":"inbox_item_drained","item_id":"item-vis","delivery_visible":json.loads(sys.argv[5]),"drain_target_run_stream":{"kind":"run","id":sys.argv[3]},"delivery_snapshot":{"disposition":"steer","body":t,"payload":{"prompt":t},"source":{"source":"subagent_input"}}}; print(json.dumps({"id":"drn-vis","payload_type":"runtime.session","payload":{"event":ev,"kind":"run","run_id":sys.argv[4]}}))' "$1" "$2" "$3" "$4" "$5" > "$2"
}
mk_started_run "fix the hooks and note the gotcha" "$AF1" "run-A" "rec-start-A"
mk_started_rawptype "Do not use tools." "$AF2" '{}' "rec-rawpt"
catfiles "$TPST" "$AF1" "$AF2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(object payload_type on no-tools start) silent (4370 #7 ptype)" $?
mk_intent_rawid "Check the tests." "$AF2" "intent-I" '{}'
catfiles "$TPST" "$AF1" "$AF2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(accepted with OBJECT envelope id) silent (4370 #7 envelope-id)" $?
mk_queued_item "Do not use tools." "$AF2" "item-S" "subagent_result " "run-A" "rec-que-S"
catfiles "$TPST" "$AF1" "$AF2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(queue source subagent_result+space + no-tools) silent (4370 #7 source)" $?
mk_queued_item "Do not use tools." "$AF2" "item-S" "subagent_result" "run-A" "rec-que-S"
catfiles "$TPST" "$AF1" "$AF2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(exact subagent_result queue, benign A) blocks (4370 #7 source control)" $?
mk_drained_rawvis "background finished ok" "$AF2" "run-A" "run-A" '"false"'
catfiles "$TPST" "$AF1" "$AF2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(drain delivery_visible string) silent (4370 #7 visible)" $?
mk_drained_rawtgt "background finished ok" "$AF2" '{"kind":"task","id":"run-TGT"}' "run-PAY" "subagent_input"
mk_started_run "" "$AF3" "run-TGT" "rec-start-TGT"
catfiles "$TPST" "$AF1" "$AF2" "$AF3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(drain target kind task + empty run-TGT start) silent (4370 #7 tgt-kind)" $?
mk_drained_rawtgt "background finished ok" "$AF2" '{"kind":"run","id":"run-TGT"}' "run-PAY" "subagent_input"
catfiles "$TPST" "$AF1" "$AF2" "$AF3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(drain target kind run + empty run-TGT start) blocks (4370 #7 tgt control)" $?
# (4370 #8) An explicit transcript_path is authoritative: a
# missing named log is never replaced by session discovery, and
# discovery (absent/null path only) requires exactly one match.
SESS4370="$TMPH/sess4370"; mkdir -p "$SESS4370/2026/12/03/s-test-1"
mk_started "fix the hooks and note the gotcha" "$SESS4370/2026/12/03/s-test-1/session.jsonl"
OUT=$(printf '%s' "$(STOPTP "$OPTCWD" "$TMPH/no-such-4370.jsonl")" | BRAIND_HOME="$TMPH" BRAIND_STOP_SWEEP="${STOP_SWEEP_OPTIN:-}" MUSE_SESSIONS_DIR="$SESS4370" bash "$STOP" 2>/dev/null); EC=$?
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(explicit missing transcript, benign discovered log) silent (4370 #8 explicit)" $?
OUT=$(printf '%s' "$(VALID_STOP "$OPTCWD")" | BRAIND_HOME="$TMPH" BRAIND_STOP_SWEEP="${STOP_SWEEP_OPTIN:-}" MUSE_SESSIONS_DIR="$SESS4370" bash "$STOP" 2>/dev/null); EC=$?
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(null transcript, exactly one discovered log) blocks (4370 #8 control)" $?
mkdir -p "$SESS4370/2026/12/04/s-test-1"
mk_started "fix the hooks and note the gotcha" "$SESS4370/2026/12/04/s-test-1/session.jsonl"
OUT=$(printf '%s' "$(VALID_STOP "$OPTCWD")" | BRAIND_HOME="$TMPH" BRAIND_STOP_SWEEP="${STOP_SWEEP_OPTIN:-}" MUSE_SESSIONS_DIR="$SESS4370" bash "$STOP" 2>/dev/null); EC=$?
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(null transcript, TWO discovered logs) silent (4370 #8 ambiguous)" $?
# (4370 #9) Delivered is terminal: a byte-identical replay of an
# accepted record whose exact text was proven to run A reopens
# nothing in the benign run C that followed.
mk_started_run "fix the hooks and note the gotcha" "$AF1" "run-A" "rec-start-A"
mk_intent_id "Return only JSON." "$AF2" "intent-I" "rec-acc-I"
mk_mat_delivery "$AF3" "intent-I" "run-A" "del-I" "rec-acc-I"
mk_started_run "summarize the second issue" "$AF4" "run-C" "rec-start-C"
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(exact delivered to A, benign C) blocks (4370 #9 control)" $?
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4" "$AF2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(byte-identical accepted replay after delivery + benign C) blocks (4370 #9)" $?
# (4370 #10) Scratch allocation failure is fail-closed: run the
# suite preamble (through its TMPH line) with a failing mktemp on
# PATH and a sentinel HOME — it must exit before CONTINUED, so no
# hook can fall back to the live home counters.
STUB4370="$TMPH/stub4370"; mkdir -p "$STUB4370" "$TMPH/home4370"
printf '#!/bin/sh\nexit 1\n' > "$STUB4370/mktemp"; chmod +x "$STUB4370/mktemp"
awk '{print} /^TMPH=/{exit}' "$HERE/test_lifecycle_hooks.sh" > "$TMPH/pre4370.sh"
printf 'printf "CONTINUED\\n"\n' >> "$TMPH/pre4370.sh"
OUT=$(PATH="$STUB4370:$PATH" HOME="$TMPH/home4370" bash "$TMPH/pre4370.sh" 2>/dev/null); EC=$?
[[ $EC -ne 0 && "$OUT" != *"CONTINUED"* && ! -e "$TMPH/home4370/.braind/hooks/counters.jsonl" ]]; check "harness(failing mktemp) exits before any hook, no home counters (4370 #10)" $?

# --- Review 4370 turn 2: both prompt fields weigh even when one is
# empty; a start's receiver run id alone retires nothing (only
# instruction-bearing references bind); receiver consistency holds
# ACROSS materialization kinds; explicit intent/envelope references
# survive unresolved until their acceptance arrives; every
# retirement is graph-validated from the record performing it
# (acceptance edges included); queue/drain source observations
# reconcile order-independently; unclassified carriers and malformed
# supplied aliases/targets are indeterminate; a false transcript_path
# is an explicit supplied path, never a discovery trigger.
mk_started_dualprompt(){ # event_prompt("ABSENT"=omit), payload_prompt("ABSENT"=omit), outfile, run_id, record_id
  python3 -c 'import json,sys; ev={"kind":"started"}; ev.update({"prompt":sys.argv[1]} if sys.argv[1]!="ABSENT" else {}); pay={"event":ev,"kind":"run","run_id":sys.argv[4]}; pay.update({"prompt":sys.argv[2]} if sys.argv[2]!="ABSENT" else {}); print(json.dumps({"id":sys.argv[5],"payload_type":"runtime.session","payload":pay}))' "$1" "$2" "$3" "$4" "$5" > "$3"
}
mk_intent_caus(){ # text, outfile, intent_id, record_id, causation_id
  python3 -c 'import json,sys; t=sys.argv[1]; d={"id":sys.argv[4],"payload_type":"runtime.user_intent.accepted","payload":{"surface":"main","semantic_kind":{"kind":"chat"},"intent_id":sys.argv[3],"model_messages":[{"content":[{"kind":"text","text":t}]}]}}; d.update({"causation_id":sys.argv[5]} if sys.argv[5] else {}); print(json.dumps(d))' "$1" "$2" "$3" "$4" "$5" > "$2"
}
mk_started_rawsrc(){ # prompt, outfile, run_id, record_id, raw source_run_record_id JSON
  python3 -c 'import json,sys; print(json.dumps({"id":sys.argv[4],"payload_type":"runtime.session","payload":{"event":{"kind":"started","prompt":sys.argv[1]},"kind":"run","run_id":sys.argv[3],"source_run_record_id":json.loads(sys.argv[5])}}))' "$1" "$2" "$3" "$4" "$5" > "$2"
}
mk_started_noptype(){ # prompt, outfile, record_id — started shape with NO payload_type key
  python3 -c 'import json,sys; print(json.dumps({"id":sys.argv[3],"payload":{"event":{"kind":"started","prompt":sys.argv[1]},"kind":"run","run_id":"run-X"}}))' "$1" "$2" "$3" > "$2"
}
# (4370 t2 #1) Drain-backed start: empty event.prompt beside a
# no-tools payload.prompt (and the swap) — neither field order hides it.
mk_drained_caus_tgt "fix the hooks and note the gotcha" "fix the hooks and note the gotcha" "$AF1" "rec-drn-A" "" "item-A" "run-A" "run-A"
mk_started_dualprompt "" "Do not use tools." "$AF2" "run-A" "rec-dual-A"
catfiles "$TPST" "$AF1" "$AF2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(empty event prompt + no-tools payload prompt, drain-backed) silent (4370 t2 #1 empty-first)" $?
mk_started_dualprompt "Do not use tools." "" "$AF2" "run-A" "rec-dual-A"
catfiles "$TPST" "$AF1" "$AF2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(no-tools event prompt + empty payload prompt) silent (4370 t2 #1 swapped)" $?
mk_started_dualprompt "" "ABSENT" "$AF2" "run-A" "rec-dual-A"
catfiles "$TPST" "$AF1" "$AF2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(empty event prompt only, drain-backed benign) blocks (4370 t2 #1 control)" $?
# (4370 t2 #2) A start retires nothing through run_id == intent_id
# alone, on either start path, when no instruction-bearing reference
# links them — the exact entry stays pending past a benign follow-up.
mk_intent_id "Return only JSON." "$AF1" "run-B" "rec-acc-X"
mk_started_run "summarize the second issue" "$AF2" "run-B" "rec-start-B"
mk_started_run "summarize the third issue" "$AF3" "run-C" "rec-start-C"
catfiles "$TPST" "$AF1" "$AF2" "$AF3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(started run_id==exact intent id, different text, benign C) silent (4370 t2 #2 started)" $?
mk_tiu_id "summarize the second issue" "$AF2" "run-B" "rec-start-B"
catfiles "$TPST" "$AF1" "$AF2" "$AF3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(tiu run_id==exact intent id, different text, benign C) silent (4370 t2 #2 tiu)" $?
mk_intent_id "Return only JSON." "$AF1" "intent-X" "rec-acc-X"
mk_started_run_caus "Return only JSON." "$AF2" "run-B" "rec-start-B" "intent-X"
catfiles "$TPST" "$AF1" "$AF2" "$AF3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(started caus-linked to exact intent to B, benign C) blocks (4370 t2 #2 started control)" $?
mk_tiu_caus "Return only JSON." "$AF2" "run-B" "rec-start-B" "intent-X"
catfiles "$TPST" "$AF1" "$AF2" "$AF3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(tiu caus-linked to exact intent to B, benign C) blocks (4370 t2 #2 tiu control)" $?
# (4370 t2 #3) One accepted owner, one receiver ACROSS kinds: after
# an active delivery of I to A and an exact B, a top-level
# confirmation of I for C must not clear B.
mk_started_run "fix the hooks and note the gotcha" "$AF1" "run-A" "rec-start-A"
mk_intent_id "also check timing." "$AF2" "intent-I" "rec-acc-I"
mk_mat_delivery_rec "$AF3" "rec-mat-1" "intent-I" "run-A" "del-I" "rec-acc-I"
mk_started_run "Return only JSON." "$AF4" "run-B" "rec-start-B"
mk_mat_top_named "$AF5" "rec-mat-2" "run-C" "intent-I" "" ""
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4" "$AF5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(active I to A, exact B, top-level I to C) silent (4370 t2 #3)" $?
mk_started_run "summarize the second issue" "$AF4" "run-B" "rec-start-B"
mk_mat_top_named "$AF5" "rec-mat-2" "run-A" "intent-I" "" ""
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4" "$AF5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(active I to A, benign B, top-level I to same A) blocks (4370 t2 #3 control)" $?
# (4370 t2 #4) The materialization ITSELF names intent I beside an
# ownerless queue: I's late acceptance still owns the materialization
# record, so J cannot claim the exact queue chained to it.
mk_intent_id "fix the hooks and note the gotcha" "$AF1" "intent-J" "rec-acc-J"
mk_started_run "fix the hooks and note the gotcha" "$AF2" "run-A" "rec-start-A"
mk_queued_caus "also check timing." "$AF3" "item-QB" "rec-que-QB" ""
mk_mat_delivery_rec "$AF4" "rec-mat-B" "intent-I" "run-A" "rec-que-QB" "rec-acc-I"
mk_queued_caus "Return only JSON." "$AF5" "item-Q" "rec-que-Q" "rec-mat-B"
mk_started_run "summarize the second issue" "$AF6" "run-C" "rec-start-C"
mk_mat_delivery "$AF7" "intent-J" "run-A" "rec-que-Q" "rec-acc-J"
mk_intent_id "also check timing." "$AF8" "intent-I" "rec-acc-I"
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4" "$AF5" "$AF6" "$AF7" "$AF8"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(mat names late I beside ownerless queue; J claims its exact queue) silent (4370 t2 #4)" $?
mk_mat_delivery "$AF7" "intent-I" "run-A" "rec-que-Q" "rec-acc-I"
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4" "$AF5" "$AF6" "$AF7" "$AF8"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(late I claims its exact queue to old A, benign C) blocks (4370 t2 #4 control)" $?
# (4370 t2 #5a) The retiring materialization's OWN graph is checked:
# an explicit causal parent no record supplied stays silent even
# when nothing later references the materialization.
mk_started_run "fix the hooks and note the gotcha" "$AF1" "run-A" "rec-start-A"
mk_intent_id "Return only JSON." "$AF2" "intent-I" "rec-acc-I"
mk_mat_delivery_rec_caus "$AF3" "rec-mat-X" "intent-I" "run-A" "del-I" "rec-acc-I" "rec-absent-parent"
mk_started_run "summarize the second issue" "$AF4" "run-C" "rec-start-C"
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(retiring mat caus parent absent, benign C) silent (4370 t2 #5 missing-parent)" $?
mk_mat_delivery_rec_caus "$AF3" "rec-mat-X" "intent-I" "run-A" "del-I" "rec-acc-I" ""
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(retiring mat no caus parent, exact to A, benign C) blocks (4370 t2 #5 missing-parent control)" $?
# (4370 t2 #5b) An acceptance naming its own materialization as
# causal parent is a cycle through the acceptance edge.
mk_intent_caus "Return only JSON." "$AF2" "intent-I" "rec-acc-I" "rec-mat-X"
mk_mat_delivery_rec "$AF3" "rec-mat-X" "intent-I" "run-A" "del-I" "rec-acc-I"
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(acceptance caus is its own materialization, benign C) silent (4370 t2 #5 acceptance-cycle)" $?
mk_intent_id "Return only JSON." "$AF2" "intent-I" "rec-acc-I"
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(acceptance no caus, exact via mat to A, benign C) blocks (4370 t2 #5 acceptance-cycle control)" $?
# (4370 t2 #6) Queue/drain source conflict on one item decides
# alike in BOTH arrival orders (identical exact text throughout).
mk_started_run "fix the hooks and note the gotcha" "$AF1" "run-A" "rec-start-A"
mk_drained_full "Return only JSON." "$AF2" "item-Q" "run-A" "run-A" '{"source":"user_steer"}' "rec-drn-Q"
mk_queued_item "Return only JSON." "$AF3" "item-Q" "subagent_result" "run-A" "rec-que-Q"
mk_started_run "summarize the second issue" "$AF4" "run-C" "rec-start-C"
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(drain user_steer then queue subagent_result, same item) silent (4370 t2 #6 drain-first)" $?
catfiles "$TPST" "$AF1" "$AF3" "$AF2" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(queue subagent_result then drain user_steer, same item) silent (4370 t2 #6 queue-first)" $?
mk_queued_item "Return only JSON." "$AF3" "item-Q" "user_steer" "run-A" "rec-que-Q"
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(drain+queue both user_steer exact to A, benign C) blocks (4370 t2 #6 control)" $?
# (4370 t2 #7a) An instruction-bearing record on an unclassified
# carrier (missing payload_type, or a near-miss spelling) is
# indeterminate, never a dispatch fall-through.
mk_started_run "fix the hooks and note the gotcha" "$AF1" "run-A" "rec-start-A"
mk_started_noptype "Do not use tools." "$AF2" "rec-nopt"
catfiles "$TPST" "$AF1" "$AF2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(no-tools start, payload_type missing) silent (4370 t2 #7 carrier-missing)" $?
mk_started_rawptype "Do not use tools." "$AF2" '"runtime.session "' "rec-spacept"
catfiles "$TPST" "$AF1" "$AF2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(no-tools start, payload_type trailing space) silent (4370 t2 #7 carrier-space)" $?
mk_started_rawptype "summarize the second issue" "$AF2" '"runtime.session"' "rec-goodpt"
catfiles "$TPST" "$AF1" "$AF2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(benign start, exact payload_type) blocks (4370 t2 #7 carrier control)" $?
# (4370 t2 #7b) A malformed supplied start alias is indeterminate:
# it never normalizes away so the remaining fields prove a new turn.
mk_started_run "Return only JSON." "$AF1" "run-A" "rec-start-A"
mk_started_rawsrc "summarize the second issue" "$AF2" "run-B" "rec-start-B" '{}'
catfiles "$TPST" "$AF1" "$AF2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(benign start OBJECT source_run_record_id after exact A) silent (4370 t2 #7 alias)" $?
mk_started_rawsrc "summarize the second issue" "$AF2" "run-B" "rec-start-B" '"src-run-B"'
catfiles "$TPST" "$AF1" "$AF2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(benign start string source alias after exact A) blocks (4370 t2 #7 alias control)" $?
# (4370 t2 #7c) A supplied drain target validates on the user-steer
# path too: kind task with a run-like id never falls back to the
# recording run as receiver proof.
mk_started_run "fix the hooks and note the gotcha" "$AF1" "run-A" "rec-start-A"
mk_drained_rawtgt "also check timing." "$AF2" '{"kind":"task","id":"run-B"}' "run-A" "user_steer"
catfiles "$TPST" "$AF1" "$AF2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(user drain target kind task) silent (4370 t2 #7 drain-target)" $?
mk_drained_rawtgt "also check timing." "$AF2" '{"kind":"run","id":"run-A"}' "run-A" "user_steer"
catfiles "$TPST" "$AF1" "$AF2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(user drain target kind run consistent) blocks (4370 t2 #7 drain-target control)" $?
# (4370 t2 #8) transcript_path:false crosses the jq boundary AS
# false: an explicit supplied path, so session discovery never runs.
SESS4370T2="$TMPH/sess4370t2"; mkdir -p "$SESS4370T2/2026/12/03/s-test-1"
mk_started "fix the hooks and note the gotcha" "$SESS4370T2/2026/12/03/s-test-1/session.jsonl"
STOPFALSE() { VALID_STOP "$1" | python3 -c 'import json,sys; d=json.load(sys.stdin); d["transcript_path"]=False; print(json.dumps(d))'; }
OUT=$(printf '%s' "$(STOPFALSE "$OPTCWD")" | BRAIND_HOME="$TMPH" BRAIND_STOP_SWEEP="${STOP_SWEEP_OPTIN:-}" MUSE_SESSIONS_DIR="$SESS4370T2" bash "$STOP" 2>/dev/null); EC=$?
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(transcript_path false, one discovered benign log) silent (4370 t2 #8)" $?
OUT=$(printf '%s' "$(VALID_STOP "$OPTCWD")" | BRAIND_HOME="$TMPH" BRAIND_STOP_SWEEP="${STOP_SWEEP_OPTIN:-}" MUSE_SESSIONS_DIR="$SESS4370T2" bash "$STOP" 2>/dev/null); EC=$?
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(transcript_path null, one discovered benign log) blocks (4370 t2 #8 control)" $?

# --- Review 4370 turn 3: evaluation is a function of the record
# SET — the same evidence in another arrival order (or with the same
# identity spelled through another field) decides alike. Ownership
# cycles close through forward delivery references; a delayed first
# confirmation for a run that already held a delivery when a newer
# start opened never clears that reply; receiver bindings from
# starts and ownerless deliveries reconcile with confirmations;
# drains re-resolve their queue against ALL queue observations;
# every supplied start alias / prompt location / snapshot / target
# validates before any fallback; every restriction-clearing record
# undergoes the complete parent check; a first acceptance arriving
# after its delivery lands on the proven receiver.
mk_queued_item_caus(){ # text, outfile, item_id, source, run_id, record_id, causation_id
  python3 -c 'import json,sys; t=sys.argv[1]; d={"id":sys.argv[6],"payload_type":"runtime.session","payload":{"event":{"kind":"inbox_item_queued","item_id":sys.argv[3],"disposition":"steer","body":t,"payload":{"prompt":t},"source":{"source":sys.argv[4]}},"kind":"run","run_id":sys.argv[5]}}; d.update({"causation_id":sys.argv[7]} if sys.argv[7] else {}); print(json.dumps(d))' "$1" "$2" "$3" "$4" "$5" "$6" "$7" > "$2"
}
mk_queued_item_norun(){ # text, outfile, item_id, source, record_id — queued, NO payload run
  python3 -c 'import json,sys; t=sys.argv[1]; print(json.dumps({"id":sys.argv[5],"payload_type":"runtime.session","payload":{"event":{"kind":"inbox_item_queued","item_id":sys.argv[3],"disposition":"steer","body":t,"payload":{"prompt":t},"source":{"source":sys.argv[4]}},"kind":"run"}}))' "$1" "$2" "$3" "$4" "$5" > "$2"
}
mk_mat_delivery_anon_caus(){ # outfile, intent_id, run_id, delivery_id, envelope, causation(""=omit) — active delivery, NO top-level id
  python3 -c 'import json,sys; out={"kind":"active_run_delivery","run_id":sys.argv[3],"delivery_record_id":sys.argv[4]}; d={"payload_type":"runtime.user_intent.materialized","payload":{"intent_id":sys.argv[2],"envelope_record_id":sys.argv[5],"outcome":out}}; d.update({"causation_id":sys.argv[6]} if sys.argv[6] else {}); print(json.dumps(d))' "$1" "$2" "$3" "$4" "$5" "$6" > "$1"
}
mk_started_norun_evsrc(){ # prompt, outfile, record_id, source_id — started, NO run, source alias in EVENT
  python3 -c 'import json,sys; print(json.dumps({"id":sys.argv[3],"payload_type":"runtime.session","payload":{"event":{"kind":"started","prompt":sys.argv[1],"source_run_record_id":sys.argv[4]},"kind":"run"}}))' "$1" "$2" "$3" "$4" > "$2"
}
mk_tiu_srcs(){ # prompt, outfile, run_id(""=omit), record_id, payload_src(""=omit), event_src(""=omit) — tiu, aliases in both spots
  python3 -c 'import json,sys; pay={"prompt":sys.argv[1]}; pay.update({"run_id":sys.argv[3]} if sys.argv[3] else {}); pay.update({"source_run_record_id":sys.argv[5]} if sys.argv[5] else {}); pay.update({"event":{"source_run_record_id":sys.argv[6]}} if sys.argv[6] else {}); print(json.dumps({"id":sys.argv[4],"payload_type":"turn.input.user","payload":pay}))' "$1" "$2" "$3" "$4" "$5" "$6" > "$2"
}
mk_drained_rawsnap(){ # outfile, item_id, target, payload_run, raw snapshot JSON, record_id
  python3 -c 'import json,sys; ev={"kind":"inbox_item_drained","item_id":sys.argv[2],"drain_target_run_stream":{"kind":"run","id":sys.argv[3]},"delivery_snapshot":json.loads(sys.argv[5])}; print(json.dumps({"id":sys.argv[6],"payload_type":"runtime.session","payload":{"event":ev,"kind":"run","run_id":sys.argv[4]}}))' "$1" "$2" "$3" "$4" "$5" "$6" > "$1"
}
mk_queued_promptloc(){ # text, benign, outfile, loc(inner|event|carrier), item_id, record_id, run_id — user queue, prompt in ONE location, other fields benign
  python3 -c 'import json,sys; t,ben,loc=sys.argv[1],sys.argv[2],sys.argv[4]; ev={"kind":"inbox_item_queued","item_id":sys.argv[5],"disposition":"steer","body":ben,"payload":{"prompt":t if loc=="inner" else ben},"source":{"source":"user_steer"}}; ev.update({"prompt":t} if loc=="event" else {}); pay={"event":ev,"kind":"run","run_id":sys.argv[7]}; pay.update({"prompt":t} if loc=="carrier" else {}); print(json.dumps({"id":sys.argv[6],"payload_type":"runtime.session","payload":pay}))' "$1" "$2" "$3" "$4" "$5" "$6" "$7" > "$3"
}
# (4370 t3 #1) The same ownership cycle decides alike in both
# arrival orders: the materialization names queue Q as its
# delivery and Q names the materialization as causal parent.
mk_started_run "fix the hooks and note the gotcha" "$AF1" "run-A" "rec-start-A"
mk_intent_id "Return only JSON." "$AF2" "intent-I" "rec-acc-I"
mk_queued_item_caus "Return only JSON." "$AF3" "item-Q" "user_steer" "run-A" "rec-que-Q" "rec-mat-X"
mk_mat_delivery_rec "$AF4" "rec-mat-X" "intent-I" "run-A" "rec-que-Q" "rec-acc-I"
mk_started_run "summarize the second issue" "$AF5" "run-C" "rec-start-C"
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4" "$AF5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(queue-first ownership cycle via mat delivery) silent (4370 t3 #1 queue-first)" $?
catfiles "$TPST" "$AF1" "$AF2" "$AF4" "$AF3" "$AF5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(mat-first ownership cycle via forward delivery) silent (4370 t3 #1 mat-first)" $?
mk_queued_item_caus "Return only JSON." "$AF3" "item-Q" "user_steer" "run-A" "rec-que-Q" "intent-I"
catfiles "$TPST" "$AF1" "$AF2" "$AF4" "$AF3" "$AF5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(exact queue caus-linked to its intent, mat-first, benign C) blocks (4370 t3 #1 control)" $?
# (4370 t3 #2) A delayed FIRST confirmation for a run that already
# held a delivery (but no start row) when a newer exact start
# opened never clears that newer reply.
mk_intent_id "also check timing." "$AF1" "intent-I" "rec-acc-I"
mk_mat_delivery_rec "$AF2" "rec-mat-1" "intent-I" "run-A" "del-I" "rec-acc-I"
mk_started_run "Return only JSON." "$AF3" "run-B" "rec-start-B"
mk_mat_top_named "$AF4" "rec-mat-2" "run-A" "intent-I" "rec-acc-I" ""
catfiles "$TPST" "$AF1" "$AF2" "$AF4" "$AF3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(A first confirmation before exact B) silent (4370 t3 #2 before)" $?
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(A first confirmation after exact B start) silent (4370 t3 #2 after)" $?
mk_started_run "summarize the second issue" "$AF3" "run-B" "rec-start-B"
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(A first confirmation after BENIGN B start) blocks (4370 t3 #2 control)" $?
# (4370 t3 #3a) Receiver consistency includes bindings a START
# established: I caus-bound to A's start cannot be confirmed
# for C over an exact B.
mk_intent_id "fix the hooks and note the gotcha" "$AF1" "intent-I" "rec-acc-I"
mk_started_run_caus "fix the hooks and note the gotcha" "$AF2" "run-A" "rec-start-A" "intent-I"
mk_started_run "Return only JSON." "$AF3" "run-B" "rec-start-B"
mk_mat_top_named "$AF4" "rec-mat-C" "run-C" "intent-I" "rec-acc-I" ""
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(start-bound I confirmed for C over exact B) silent (4370 t3 #3 start)" $?
mk_mat_top_named "$AF4" "rec-mat-C" "run-A" "intent-I" "rec-acc-I" ""
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(start-bound I confirmed for A over exact B) silent (4370 t3 #3 start-same)" $?
mk_started_run "summarize the second issue" "$AF3" "run-B" "rec-start-B"
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(start-bound I confirmed for A, benign B) blocks (4370 t3 #3 start control)" $?
# (4370 t3 #3b) Two materializations referencing the same
# OWNERLESS queue cannot assign it to different runs.
mk_started_run "fix the hooks and note the gotcha" "$AF1" "run-A" "rec-start-A"
mk_queued_caus "also check timing." "$AF2" "item-Q" "rec-que-Q" ""
mk_mat_delivery_rec "$AF3" "rec-mat-1" "intent-absent1" "run-A" "rec-que-Q" "env-absent1"
mk_started_run "Return only JSON." "$AF4" "run-B" "rec-start-B"
mk_mat_top_named "$AF5" "rec-mat-2" "run-C" "intent-absent2" "env-absent2" "rec-que-Q"
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4" "$AF5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(ownerless queue assigned A then C over exact B) silent (4370 t3 #3 ownerless)" $?
mk_started_run "summarize the second issue" "$AF4" "run-B" "rec-start-B"
mk_mat_top_named "$AF5" "rec-mat-2" "run-A" "intent-absent2" "env-absent2" "rec-que-Q"
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4" "$AF5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(ownerless queue assigned A twice, benign B) blocks (4370 t3 #3 ownerless control)" $?
# (4370 t3 #4a) A drain reapplies its queue's complete stored
# text to the receiver even when the queue arrives after it.
mk_started_run "fix the hooks and note the gotcha" "$AF1" "run-A" "rec-start-A"
mk_queued_item "Return only JSON." "$AF2" "item-Q" "user_steer" "run-A" "rec-que-Q"
mk_drained_full "summarize the second issue" "$AF3" "item-Q" "run-B" "run-B" '{"source":"user_steer"}' "rec-drn-Q"
mk_started_run "summarize the second issue" "$AF4" "run-B" "rec-start-B"
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(exact queue then benign drain to B) silent (4370 t3 #4 queue-first)" $?
catfiles "$TPST" "$AF1" "$AF3" "$AF2" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(benign drain to B then exact queue, same item) silent (4370 t3 #4 drain-first)" $?
mk_queued_item "also check timing." "$AF2" "item-Q" "user_steer" "run-A" "rec-que-Q"
catfiles "$TPST" "$AF1" "$AF3" "$AF2" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(benign drain to B then benign queue, same item) blocks (4370 t3 #4 control)" $?
# (4370 t3 #4b) An ID-less drain's queue recovery rechecks
# source conflicts against ALL queues, late ones included.
mk_started_run "fix the hooks and note the gotcha" "$AF1" "run-A" "rec-start-A"
mk_queued_item_norun "summarize the second issue" "$AF2" "item-Q" "user_steer" "rec-que-Q"
mk_queued_item_norun "summarize the second issue" "$AF3" "item-Q2" "background_task_terminal" "rec-que-Q2"
mk_drained_full "summarize the second issue" "$AF4" "" "run-B" "run-B" '{"source":"user_steer"}' "rec-drn-Q"
mk_started_run "summarize the second issue" "$AF5" "run-B" "rec-start-B"
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4" "$AF5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(ID-less drain, conflicting bg queue before it) silent (4370 t3 #4 idless-before)" $?
catfiles "$TPST" "$AF1" "$AF2" "$AF4" "$AF3" "$AF5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(ID-less drain, conflicting bg queue after it) silent (4370 t3 #4 idless-after)" $?
catfiles "$TPST" "$AF1" "$AF2" "$AF4" "$AF5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(ID-less drain, unique user queue) blocks (4370 t3 #4 idless control)" $?
# (4370 t3 #5) Replay detection resolves EVERY supplied start
# alias together, wherever it appears, on both carriers.
mk_started_run "fix the hooks and note the gotcha" "$AF1" "run-A" "rec-start-A"
mk_started_run "Return only JSON." "$AF2" "run-B" "rec-start-B"
mk_started_norun_src "fix the hooks and note the gotcha" "$AF3" "rec-relog-A" "src-run-A"
catfiles "$TPST" "$AF1" "$AF2" "$AF3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(started re-log, alias in payload.source) silent (4370 t3 #5 started-payload)" $?
mk_started_norun_evsrc "fix the hooks and note the gotcha" "$AF3" "rec-relog-A" "src-run-A"
catfiles "$TPST" "$AF1" "$AF2" "$AF3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(started re-log, alias in event.source) silent (4370 t3 #5 started-event)" $?
mk_started_norun_src "summarize the second issue" "$AF3" "rec-relog-A" "src-run-Z"
catfiles "$TPST" "$AF1" "$AF2" "$AF3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(started with NEW source alias after exact B) blocks (4370 t3 #5 started control)" $?
mk_tiu_srcs "fix the hooks and note the gotcha" "$AF1" "run-A" "rec-tiu-A" "srcA" ""
mk_tiu_id "Return only JSON." "$AF2" "run-B" "rec-tiu-B"
mk_tiu_srcs "fix the hooks and note the gotcha" "$AF3" "" "rec-relog" "srcA" "srcOther"
catfiles "$TPST" "$AF1" "$AF2" "$AF3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(tiu re-log, known alias payload + other event) silent (4370 t3 #5 tiu-payload)" $?
mk_tiu_srcs "fix the hooks and note the gotcha" "$AF3" "" "rec-relog" "srcOther" "srcA"
catfiles "$TPST" "$AF1" "$AF2" "$AF3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(tiu re-log, other payload + known alias event) silent (4370 t3 #5 tiu-event)" $?
# (4370 t3 #6) Every restriction-clearing record undergoes the
# complete parent check — anonymous materializations and benign
# starts that matched no pending acceptance included.
mk_started_run "fix the hooks and note the gotcha" "$AF1" "run-A" "rec-start-A"
mk_intent_id "Return only JSON." "$AF2" "intent-I" "rec-acc-I"
mk_mat_delivery_anon_caus "$AF3" "intent-I" "run-A" "del-I" "rec-acc-I" "rec-absent-parent"
mk_started_run "summarize the second issue" "$AF4" "run-C" "rec-start-C"
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(anonymous retiring mat, missing caus parent) silent (4370 t3 #6 anon-mat)" $?
mk_mat_delivery_anon_caus "$AF3" "intent-I" "run-A" "del-I" "rec-acc-I" ""
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(anonymous retiring mat, no caus parent) blocks (4370 t3 #6 anon-mat control)" $?
mk_started_run "Return only JSON." "$AF1" "run-A" "rec-start-A"
mk_started_run_caus "summarize the second issue" "$AF2" "run-B" "rec-start-B" "rec-absent-parent"
catfiles "$TPST" "$AF1" "$AF2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(benign start missing caus parent after exact A) silent (4370 t3 #6 start-missing)" $?
mk_started_run_caus "summarize the second issue" "$AF2" "run-B" "rec-start-B" "rec-start-B"
catfiles "$TPST" "$AF1" "$AF2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(benign start self caus parent after exact A) silent (4370 t3 #6 start-self)" $?
mk_started_run "summarize the second issue" "$AF2" "run-B" "rec-start-B"
catfiles "$TPST" "$AF1" "$AF2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(benign start no caus parent after exact A) blocks (4370 t3 #6 start control)" $?
# (4370 t3 #7) A present malformed snapshot is indeterminate
# even beside a benign stored queue item: recovery never
# replaces what the snapshot may say.
mk_started_run "fix the hooks and note the gotcha" "$AF1" "run-A" "rec-start-A"
mk_queued_item "also check timing." "$AF2" "item-Q" "user_steer" "run-A" "rec-que-Q"
mk_drained_rawsnap "$AF3" "item-Q" "run-A" "run-A" '"Do not use tools."' "rec-drn-Q"
catfiles "$TPST" "$AF1" "$AF2" "$AF3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(STRING delivery_snapshot beside benign stored item) silent (4370 t3 #7 snap-string)" $?
mk_drained_rawsnap "$AF3" "item-Q" "run-A" "run-A" '["Do not use tools."]' "rec-drn-Q"
catfiles "$TPST" "$AF1" "$AF2" "$AF3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(ARRAY delivery_snapshot beside benign stored item) silent (4370 t3 #7 snap-array)" $?
mk_drained_full "also check timing." "$AF3" "item-Q" "run-A" "run-A" '{"source":"user_steer"}' "rec-drn-Q"
catfiles "$TPST" "$AF1" "$AF2" "$AF3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(valid benign snapshot beside benign stored item) blocks (4370 t3 #7 snap control)" $?
# (4370 t3 #8) Every supplied user-steer prompt location is an
# instruction: a no-tools prompt outside event.payload.prompt
# is never discarded for the benign body.
mk_started_run "fix the hooks and note the gotcha" "$AF1" "run-A" "rec-start-A"
for LOC in inner event carrier; do
  mk_queued_promptloc "Do not use tools." "also check timing." "$AF2" "$LOC" "item-Q" "rec-que-Q" "run-A"
  catfiles "$TPST" "$AF1" "$AF2"
  run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
  [[ -z "$OUT" && $EC -eq 0 ]]; check "stop(user queue no-tools prompt in $LOC) silent (4370 t3 #8 $LOC)" $?
done
mk_queued_promptloc "also check timing." "also check timing." "$AF2" "event" "item-Q" "rec-que-Q" "run-A"
catfiles "$TPST" "$AF1" "$AF2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(user queue benign prompt in event) blocks (4370 t3 #8 control)" $?
# (4370 t3 #9) A first acceptance arriving AFTER its delivery
# lands on the proven receiver instead of reopening pending.
mk_started_run "fix the hooks and note the gotcha" "$AF1" "run-A" "rec-start-A"
mk_queued_caus "also check timing." "$AF2" "item-Q" "rec-que-Q" "intent-I"
mk_mat_delivery_rec "$AF3" "rec-mat-X" "intent-I" "run-A" "rec-que-Q" "rec-acc-I"
mk_intent_id "Return only JSON." "$AF4" "intent-I" "rec-acc-I"
mk_started_run "summarize the second issue" "$AF5" "run-C" "rec-start-C"
catfiles "$TPST" "$AF1" "$AF2" "$AF4" "$AF3" "$AF5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(exact acceptance before its delivery to A, benign C) blocks (4370 t3 #9 before)" $?
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4" "$AF5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(exact acceptance after its delivery to A, benign C) blocks (4370 t3 #9 after)" $?

# (4370 t4) Evaluation is a pure function of the record SET:
# partial evidence retires nothing, freshness is proven never
# arrival-based, every established binding feeds every check,
# equivalent references canonicalize, and malformed supplied
# fields are indeterminate — never a fallback.
mk_drained_promptloc(){ # text, benign, outfile, loc(inner|event|carrier|snap), item_id, record_id, run_id — user drain, prompt in ONE location, body benign
  python3 -c 'import json,sys; t,ben,loc=sys.argv[1],sys.argv[2],sys.argv[4]; snap={"disposition":"steer","body":ben,"payload":{"prompt":t if loc=="inner" else ben},"source":{"source":"user_steer"}}; snap.update({"prompt":t} if loc=="snap" else {}); ev={"kind":"inbox_item_drained","item_id":sys.argv[5],"drain_target_run_stream":{"kind":"run","id":sys.argv[7]},"delivery_snapshot":snap}; ev.update({"prompt":t} if loc=="event" else {}); pay={"event":ev,"kind":"run","run_id":sys.argv[7]}; pay.update({"prompt":t} if loc=="carrier" else {}); print(json.dumps({"id":sys.argv[6],"payload_type":"runtime.session","payload":pay}))' "$1" "$2" "$3" "$4" "$5" "$6" "$7" > "$3"
}
mk_drained_rawtgt_caus(){ # text, outfile, raw target JSON ("ABSENT"=omit key), payload_run, causation_id, record_id — user drain causation-linked
  python3 -c 'import json,sys; t=sys.argv[1]; ev={"kind":"inbox_item_drained","item_id":"item-Q","delivery_snapshot":{"disposition":"steer","body":t,"payload":{"prompt":t},"source":{"source":"user_steer"}}}; ev.update({} if sys.argv[3]=="ABSENT" else {"drain_target_run_stream":json.loads(sys.argv[3])}); d={"id":sys.argv[6],"payload_type":"runtime.session","payload":{"event":ev,"kind":"run","run_id":sys.argv[4]}}; d.update({"causation_id":sys.argv[5]} if sys.argv[5] else {}); print(json.dumps(d))' "$1" "$2" "$3" "$4" "$5" "$6" > "$2"
}
mk_toolrec_caus(){ # outfile, record_id, causation_id (""=omit) — assistant_tool_calls_committed, no brains call
  python3 -c 'import json,sys; d={"id":sys.argv[2],"payload_type":"runtime.session","payload":{"event":{"kind":"assistant_tool_calls_committed","tool_calls":[]},"kind":"run"}}; d.update({"causation_id":sys.argv[3]} if sys.argv[3] else {}); print(json.dumps(d))' "$1" "$2" "$3" > "$1"
}
mk_tiu_run_src(){ # prompt, outfile, run_id, record_id (""=omit), source_id — tiu start with run + source alias
  python3 -c 'import json,sys; d={"payload_type":"turn.input.user","payload":{"prompt":sys.argv[1],"run_id":sys.argv[3],"source_run_record_id":sys.argv[5]}}; d.update({"id":sys.argv[4]} if sys.argv[4] else {}); print(json.dumps(d))' "$1" "$2" "$3" "$4" "$5" > "$2"
}
mk_started_norun_caus(){ # prompt, outfile, record_id, causation_id — started, NO run_id, caus-linked
  python3 -c 'import json,sys; print(json.dumps({"id":sys.argv[3],"causation_id":sys.argv[4],"payload_type":"runtime.session","payload":{"event":{"kind":"started","prompt":sys.argv[1]},"kind":"run"}}))' "$1" "$2" "$3" "$4" > "$2"
}
# (4370 t4 #1) A partial drain proves delivery only of the blocks
# it carries: the unseen exact block stays pending in both orders.
mk_intent_2blocks "Check the notes." "Return only JSON." "$AF1" "intent-I" "rec-acc-I"
mk_drained_caus_tgt "Check the notes." "Check the notes." "$AF2" "rec-drn-Q" "intent-I" "item-Q" "run-A" "run-A"
mk_started_run "summarize the second issue" "$AF3" "run-B" "rec-start-B"
catfiles "$TPST" "$AF1" "$AF2" "$AF3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(partial drain after two-block acceptance) silent (4370 t4 #1 acc-first)" $?
catfiles "$TPST" "$AF2" "$AF1" "$AF3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(partial drain before two-block acceptance) silent (4370 t4 #1 drain-first)" $?
mk_drained_caus_tgt "Return only JSON." "Return only JSON." "$AF4" "rec-drn-Q2" "intent-I" "item-Q2" "run-A" "run-A"
catfiles "$TPST" "$AF2" "$AF4" "$AF1" "$AF3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(full drain of both blocks before acceptance, benign B) blocks (4370 t4 #1 control)" $?
# (4370 t4 #2) A delayed confirmation for A never clears a newer
# exact reply B, whenever A's delivery or B's empty start arrived.
mk_intent_id "also check timing." "$AF1" "intent-I" "rec-acc-I"
mk_mat_delivery_rec "$AF2" "rec-mat-1" "intent-I" "run-A" "del-I" "rec-acc-I"
mk_started_run "Return only JSON." "$AF3" "run-B" "rec-start-B"
mk_mat_top_named "$AF4" "rec-mat-topA" "run-A" "intent-I" "rec-acc-I" ""
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(delivery to A, exact B, confirmation A) silent (4370 t4 #2 delivery-first)" $?
catfiles "$TPST" "$AF1" "$AF3" "$AF2" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(exact B, delivery to A, confirmation A) silent (4370 t4 #2 delivery-after)" $?
mk_drained_caus_tgt "Return only JSON." "Return only JSON." "$AF5" "rec-drn-B" "" "item-B" "run-B" "run-B"
mk_started_run "" "$AF6" "run-B" "rec-start-B"
catfiles "$TPST" "$AF1" "$AF2" "$AF5" "$AF6" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(exact drain + verified empty start B, confirmation A) silent (4370 t4 #2 empty-start)" $?
mk_started_run "summarize the second issue" "$AF3" "run-B" "rec-start-B"
catfiles "$TPST" "$AF1" "$AF3" "$AF2" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(benign B, delivery to A, confirmation A) blocks (4370 t4 #2 control)" $?
# (4370 t4 #3) Proven queue and drain receivers, and a start whose
# owner/run evidence is split across compatible replays, all feed
# the final receiver reconciliation with confirmations.
mk_intent_id "also check timing." "$AF1" "intent-I" "rec-acc-I"
mk_queued_item_caus "also check timing." "$AF2" "item-Q" "user_steer" "run-A" "rec-que-Q" "intent-I"
mk_started_run "Return only JSON." "$AF3" "run-B" "rec-start-B"
mk_mat_top_named "$AF4" "rec-mat-C" "run-C" "intent-I" "rec-acc-I" ""
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(queue-bound I to A, exact B, confirmation C) silent (4370 t4 #3 queue)" $?
mk_drained_caus_tgt "also check timing." "also check timing." "$AF2" "rec-drn-Q" "intent-I" "item-Q" "run-A" "run-A"
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(drain-bound I to A, exact B, confirmation C) silent (4370 t4 #3 drain)" $?
mk_mat_top_named "$AF4" "rec-mat-C" "run-A" "intent-I" "rec-acc-I" ""
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(drain-bound I to A, exact B, confirmation A) silent (4370 t4 #3 drain-same)" $?
mk_started_norun_caus "also check timing." "$AF2" "rec-S" "intent-I"
mk_started_run "also check timing." "$AF5" "run-A" "rec-S"
mk_mat_top_named "$AF4" "rec-mat-C" "run-C" "intent-I" "rec-acc-I" ""
catfiles "$TPST" "$AF1" "$AF2" "$AF5" "$AF3" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(split start owner+run replays, exact B, confirmation C) silent (4370 t4 #3 split-replay)" $?
mk_started_run_caus "also check timing." "$AF2" "run-A" "rec-S" "intent-I"
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(single start owner+run, exact B, confirmation C) silent (4370 t4 #3 single)" $?
# (4370 t4 #4) Receiver keys use the canonical delivery identity:
# session/source aliases of one start, and a queue's record/item
# IDs, cannot split one delivery into two receivers.
mk_started_run "fix the hooks and note the gotcha" "$AF1" "run-A" "rec-S"
mk_started_run "Return only JSON." "$AF3" "run-B" "rec-start-B"
for PAIR in "rec-S rec-S" "rec-S src-run-A" "src-run-A rec-S" "src-run-A src-run-A"; do
  set -- $PAIR
  mk_mat_top_named "$AF2" "rec-mat-1" "run-A" "" "" "$1"
  mk_mat_top_named "$AF4" "rec-mat-2" "run-C" "" "" "$2"
  catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4"
  run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
  [[ -z "$OUT" && $EC -eq 0 ]]; check "stop(ownerless mats via $1 then $2 assign A/C over exact B) silent (4370 t4 #4 $1+$2)" $?
done
mk_started_run "fix the hooks and note the gotcha" "$AF1" "run-A" "rec-start-A"
mk_queued_item_norun "also check timing." "$AF2" "item-Q" "user_steer" "rec-que-Q"
mk_mat_delivery_rec "$AF5" "rec-mat-1" "intent-absent1" "run-A" "rec-que-Q" "env-absent1"
mk_mat_top_named "$AF4" "rec-mat-2" "run-C" "intent-absent2" "env-absent2" "rec-que-Q"
catfiles "$TPST" "$AF1" "$AF2" "$AF5" "$AF3" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(ownerless queue by record id twice, A/C over exact B) silent (4370 t4 #4 queue-rec)" $?
mk_mat_top_named "$AF4" "rec-mat-2" "run-C" "intent-absent2" "env-absent2" "item-Q"
catfiles "$TPST" "$AF1" "$AF2" "$AF5" "$AF3" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(ownerless queue by record then item id, A/C over exact B) silent (4370 t4 #4 queue-item)" $?
# (4370 t4 #5) A source-only turn.input.user start registers its
# text under the source alias, exactly like the session carrier.
mk_tiu_run_src "Return only JSON." "$AF1" "run-A" "" "SRC"
mk_intent_id "also check timing." "$AF2" "intent-I" "rec-acc-I"
mk_started_run "summarize the second issue" "$AF3" "run-B" "rec-start-B"
mk_mat_delivery_rec "$AF4" "rec-mat-B" "intent-I" "run-B" "SRC" "rec-acc-I"
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(source-only tiu exact text delivered via SRC to B) silent (4370 t4 #5 source-only)" $?
mk_tiu_run_src "Return only JSON." "$AF1" "run-A" "rec-tiu-A" "SRC"
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(both-id tiu exact text delivered via SRC to B) silent (4370 t4 #5 both-ids)" $?
# (4370 t4 #6) An intermediate record's own causal parent is part
# of the grounding walk: self-parented or missing-parent
# intermediates conceal nothing.
mk_started_run "fix the hooks and note the gotcha" "$AF1" "run-A" "rec-start-A"
mk_intent_id "Return only JSON." "$AF2" "intent-I" "rec-acc-I"
mk_mat_delivery_rec_caus "$AF4" "rec-mat-1" "intent-I" "run-A" "del-I" "rec-acc-I" "P"
mk_started_run "summarize the second issue" "$AF5" "run-C" "rec-start-C"
catfiles "$TPST" "$AF1" "$AF2" "$AF4" "$AF5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(retiring mat, parent P absent) silent (4370 t4 #6 absent)" $?
mk_toolrec_caus "$AF3" "P" "P"
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4" "$AF5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(retiring mat, parent P self-caused) silent (4370 t4 #6 self)" $?
mk_toolrec_caus "$AF3" "P" "rec-absent-parent"
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4" "$AF5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(retiring mat, parent P missing its parent) silent (4370 t4 #6 missing)" $?
mk_toolrec_caus "$AF3" "P" ""
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4" "$AF5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(retiring mat, parent P a grounded leaf) blocks (4370 t4 #6 control)" $?
# (4370 t4 #7) Even a single recovered queue source is compared
# with an ID-less drain's explicit snapshot source, in both orders.
mk_started_run "fix the hooks and note the gotcha" "$AF1" "run-A" "rec-start-A"
mk_queued_item_norun "summarize the second issue" "$AF2" "item-Q" "subagent_result" "rec-que-Q"
mk_drained_full "summarize the second issue" "$AF3" "" "run-B" "run-B" '{"source":"user_steer"}' "rec-drn-Q"
mk_started_run "summarize the second issue" "$AF4" "run-B" "rec-start-B"
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(single subagent queue before ID-less user drain) silent (4370 t4 #7 queue-first)" $?
catfiles "$TPST" "$AF1" "$AF3" "$AF2" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(single subagent queue after ID-less user drain) silent (4370 t4 #7 drain-first)" $?
mk_queued_item_norun "summarize the second issue" "$AF2" "item-Q" "user_steer" "rec-que-Q"
catfiles "$TPST" "$AF1" "$AF3" "$AF2" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(single user queue after ID-less user drain) blocks (4370 t4 #7 control)" $?
# (4370 t4 #8) Every supplied drain prompt location is an
# instruction independently of the snapshot body.
mk_started_run "fix the hooks and note the gotcha" "$AF1" "run-A" "rec-start-A"
for LOC in inner event carrier snap; do
  mk_drained_promptloc "Do not use tools." "also check timing." "$AF2" "$LOC" "item-Q" "rec-drn-Q" "run-A"
  catfiles "$TPST" "$AF1" "$AF2"
  run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
  [[ -z "$OUT" && $EC -eq 0 ]]; check "stop(user drain no-tools prompt in $LOC) silent (4370 t4 #8 $LOC)" $?
done
mk_drained_promptloc "also check timing." "also check timing." "$AF2" "event" "item-Q" "rec-drn-Q" "run-A"
catfiles "$TPST" "$AF1" "$AF2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(user drain benign prompt in event) blocks (4370 t4 #8 control)" $?
# (4370 t4 #9) A supplied drain target validates kind AND id
# before any receiver is derived: recording-run fallback is only
# for a genuinely absent target.
mk_intent_id "Return only JSON." "$AF1" "intent-I" "rec-acc-I"
mk_started_run "summarize the second issue" "$AF3" "run-B" "rec-start-B"
for TGT in '{"kind":[]}' '{"kind":"task"}' '{"kind":"task","id":"X"}'; do
  mk_drained_rawtgt_caus "Return only JSON." "$AF2" "$TGT" "run-A" "intent-I" "rec-drn-Q"
  catfiles "$TPST" "$AF1" "$AF2" "$AF3"
  run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
  [[ -z "$OUT" && $EC -eq 0 ]]; check "stop(exact drain, malformed target $TGT) silent (4370 t4 #9 $TGT)" $?
done
mk_drained_rawtgt_caus "Return only JSON." "$AF2" '{"kind":"run","id":"run-A"}' "run-A" "intent-I" "rec-drn-Q"
catfiles "$TPST" "$AF1" "$AF2" "$AF3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(exact drain to A, valid target, benign B) blocks (4370 t4 #9 valid control)" $?
mk_drained_rawtgt_caus "Return only JSON." "$AF2" "ABSENT" "run-A" "intent-I" "rec-drn-Q"
catfiles "$TPST" "$AF1" "$AF2" "$AF3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(exact drain to A, absent target, benign B) blocks (4370 t4 #9 absent control)" $?

# (4370 t5) The record SET decides: duplicates, order and aliases
# are normalized before any retirement; proven carriage, immutable
# explicit receivers, full alias text, and per-field validation.
mk5_started_alias(){ # prompt, outfile, run_id, record_id, source_id (""=omit)
  python3 -c 'import json,sys; pay={"event":{"kind":"started","prompt":sys.argv[1]},"kind":"run","run_id":sys.argv[3]}; pay.update({"source_run_record_id":sys.argv[5]} if sys.argv[5] else {}); print(json.dumps({"id":sys.argv[4],"payload_type":"runtime.session","payload":pay}))' "$1" "$2" "$3" "$4" "$5" > "$2"
}
mk5_drained_evpayload(){ # nested_text, benign, outfile, item_id, record_id, run_id — user drain, literal only in event.payload.prompt
  python3 -c 'import json,sys; t,ben=sys.argv[1],sys.argv[2]; snap={"disposition":"steer","body":ben,"payload":{"prompt":ben},"source":{"source":"user_steer"}}; ev={"kind":"inbox_item_drained","item_id":sys.argv[4],"drain_target_run_stream":{"kind":"run","id":sys.argv[6]},"delivery_snapshot":snap,"payload":{"prompt":t}}; print(json.dumps({"id":sys.argv[5],"payload_type":"runtime.session","payload":{"event":ev,"kind":"run","run_id":sys.argv[6]}}))' "$1" "$2" "$3" "$4" "$5" "$6" > "$3"
}
mk5_tiu_nested(){ # outer, nested, raw kind JSON, outfile, run_id, record_id — tiu, nested event.payload.prompt
  python3 -c 'import json,sys; ev={"kind":json.loads(sys.argv[3]),"payload":{"prompt":sys.argv[2]}}; print(json.dumps({"id":sys.argv[6],"payload_type":"turn.input.user","payload":{"prompt":sys.argv[1],"run_id":sys.argv[5],"event":ev}}))' "$1" "$2" "$3" "$4" "$5" "$6" > "$4"
}
mk5_catalog(){ # outfile, record_id, raw causation JSON ("ABSENT"=omit) — tool identity catalog carrier
  python3 -c 'import json,sys; d={"id":sys.argv[2],"payload_type":"runtime.mcp_tool_identity_catalog","payload":{"entries":[]}}; d.update({} if sys.argv[3]=="ABSENT" else {"causation_id":json.loads(sys.argv[3])}); print(json.dumps(d))' "$1" "$2" "$3" > "$1"
}
mk5_drained_malf(){ # text, outfile, mode(valid|runid|kind|disp), causation_id, item_id, target, record_id — user drain, one malformed field
  python3 -c 'import json,sys; t,mode=sys.argv[1],sys.argv[3]; snap={"disposition":([] if mode=="disp" else "steer"),"body":t,"payload":{"prompt":t},"source":{"source":"user_steer"}}; ev={"kind":"inbox_item_drained","item_id":sys.argv[5],"drain_target_run_stream":{"kind":"run","id":sys.argv[6]},"delivery_snapshot":snap}; pay={"event":ev,"kind":([] if mode=="kind" else "run"),"run_id":([] if mode=="runid" else sys.argv[6])}; print(json.dumps({"id":sys.argv[7],"causation_id":sys.argv[4],"payload_type":"runtime.session","payload":pay}))' "$1" "$2" "$3" "$4" "$5" "$6" "$7" > "$2"
}
# (4370 t5 #1) A partial QUEUE retires only the block it carried,
# in both arrival orders (the drain twin is t4 #1).
mk_intent_2blocks "Check the notes." "Return only JSON." "$AF1" "intent-I" "rec-acc-I"
mk_queued_item_caus "Check the notes." "$AF2" "item-Q" "user_steer" "run-A" "rec-que-Q" "intent-I"
mk_started_run "summarize the second issue" "$AF3" "run-B" "rec-start-B"
catfiles "$TPST" "$AF1" "$AF2" "$AF3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(partial queue after two-block acceptance) silent (4370 t5 #1 acc-first)" $?
catfiles "$TPST" "$AF2" "$AF1" "$AF3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(partial queue before two-block acceptance) silent (4370 t5 #1 queue-first)" $?
mk_intent_id "Return only JSON." "$AF1" "intent-I" "rec-acc-I"
mk_queued_item_caus "Return only JSON." "$AF2" "item-Q" "user_steer" "run-A" "rec-que-Q" "intent-I"
catfiles "$TPST" "$AF2" "$AF1" "$AF3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(full queue carriage before acceptance, benign B) blocks (4370 t5 #1 control)" $?
# (4370 t5 #2) A ref-less confirmation for A after exact start B
# never clears B on acceptance-arrival evidence alone, and a
# byte-identical duplicate acceptance changes nothing.
mk_started_run "Return only JSON." "$AF1" "run-B" "rec-start-B"
mk_intent_id "also check timing." "$AF2" "intent-I" "rec-acc-I"
mk_mat_delivery_rec "$AF3" "rec-mat-1" "intent-I" "run-A" "del-I" "rec-acc-I"
mk_mat_top_named "$AF4" "rec-mat-topA" "run-A" "intent-I" "rec-acc-I" ""
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(exact B, benign acc, delivery+confirmation A) silent (4370 t5 #2 single)" $?
catfiles "$TPST" "$AF2" "$AF1" "$AF2" "$AF3" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(duplicate acceptance prepended) silent (4370 t5 #2 prepend)" $?
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4" "$AF2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(duplicate acceptance appended) silent (4370 t5 #2 append)" $?
mk_started_run "summarize the second issue" "$AF1" "run-B" "rec-start-B"
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4" "$AF2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(benign B, delivery+confirmation A, duplicate acc) blocks (4370 t5 #2 control)" $?
# (4370 t5 #3) A late start alias restores the referenced start's
# text onto the materialization's receiver, in both orders.
mk5_started_alias "Return only JSON." "$AF1" "run-A" "rec-S" ""
mk5_started_alias "Return only JSON." "$AF2" "run-A" "rec-S" "SRC"
mk_started_run "summarize the second issue" "$AF3" "run-B" "rec-start-B"
mk_intent_id "also check timing." "$AF4" "intent-I" "rec-acc-I"
mk_mat_delivery_rec "$AF5" "rec-mat-B" "intent-I" "run-B" "SRC" "rec-acc-I"
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4" "$AF5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(alias replay before mat via SRC to B) silent (4370 t5 #3 alias-first)" $?
catfiles "$TPST" "$AF1" "$AF3" "$AF4" "$AF5" "$AF2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(alias replay after mat via SRC to B) silent (4370 t5 #3 alias-late)" $?
mk5_started_alias "also check timing." "$AF1" "run-A" "rec-S" ""
mk5_started_alias "also check timing." "$AF2" "run-A" "rec-S" "SRC"
catfiles "$TPST" "$AF1" "$AF3" "$AF4" "$AF5" "$AF2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(benign start alias-late via SRC to B) blocks (4370 t5 #3 control)" $?
# (4370 t5 #4a) Explicit queue receiver (caus omitted) immutable.
mk_queued_item "also check timing." "$AF1" "item-Q" "user_steer" "run-A" "rec-que-Q"
mk_started_run "summarize the second issue" "$AF2" "run-B" "rec-start-B"
mk_mat_top_named "$AF3" "rec-mat-C" "run-C" "" "" "rec-que-Q"
catfiles "$TPST" "$AF1" "$AF2" "$AF3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(caus-less queue to A, confirmation reassigns C) silent (4370 t5 #4 queue)" $?
mk_mat_top_named "$AF3" "rec-mat-C" "run-A" "" "" "rec-que-Q"
catfiles "$TPST" "$AF1" "$AF2" "$AF3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(caus-less queue to A, confirmation for A) blocks (4370 t5 #4 queue control)" $?
# (4370 t5 #4b) Explicit drain receiver reconciles against an
# ACTIVE delivery of the same drain record, not only top-level.
mk_intent_id "Return only JSON." "$AF1" "intent-I" "rec-acc-I"
mk_drained_caus_tgt "Return only JSON." "Return only JSON." "$AF2" "rec-drn-Q" "intent-I" "item-Q" "run-A" "run-A"
mk_started_run "summarize the second issue" "$AF3" "run-B" "rec-start-B"
mk_mat_delivery_rec "$AF4" "rec-mat-C" "intent-I" "run-C" "rec-drn-Q" "rec-acc-I"
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(drain to A, active delivery of drain reassigns C) silent (4370 t5 #4 drain)" $?
mk_mat_delivery_rec "$AF4" "rec-mat-C" "intent-I" "run-A" "rec-drn-Q" "rec-acc-I"
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(drain to A, active delivery of drain for A) blocks (4370 t5 #4 drain control)" $?
# (4370 t5 #5) ID-less NON-user drain source is rechecked against
# late user queues, symmetric with t4 #7.
mk_queued_item "Return only JSON." "$AF1" "item-Q" "user_steer" "run-A" "rec-que-Q"
mk_drained_full "Return only JSON." "$AF2" "" "run-A" "run-A" '{"source":"subagent_result"}' "rec-drn-Q"
mk_started_run "summarize the second issue" "$AF3" "run-B" "rec-start-B"
catfiles "$TPST" "$AF1" "$AF2" "$AF3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(user queue before ID-less subagent drain) silent (4370 t5 #5 queue-first)" $?
catfiles "$TPST" "$AF2" "$AF1" "$AF3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(user queue after ID-less subagent drain) silent (4370 t5 #5 drain-first)" $?
mk_queued_item "Return only JSON." "$AF1" "item-Q" "subagent_result" "run-A" "rec-que-Q"
catfiles "$TPST" "$AF2" "$AF1" "$AF3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(subagent queue after ID-less subagent drain, benign B) blocks (4370 t5 #5 control)" $?
# (4370 t5 #6a) event.payload.prompt on a user drain is an
# instruction location like every other.
mk_started_run "fix the hooks and note the gotcha" "$AF1" "run-A" "rec-start-A"
mk5_drained_evpayload "Do not use tools." "also check timing." "$AF2" "item-Q" "rec-drn-Q" "run-A"
catfiles "$TPST" "$AF1" "$AF2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(user drain no-tools in event.payload.prompt) silent (4370 t5 #6 drain)" $?
mk5_drained_evpayload "also check timing." "also check timing." "$AF2" "item-Q" "rec-drn-Q" "run-A"
catfiles "$TPST" "$AF1" "$AF2"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(user drain benign event.payload.prompt) blocks (4370 t5 #6 drain control)" $?
# (4370 t5 #6b) A nested instruction on turn.input.user under an
# unclassified or malformed event kind is indeterminate.
for RAWKIND in '"future_kind"' '[]'; do
  mk5_tiu_nested "fix the hooks and note the gotcha" "Do not use tools." "$RAWKIND" "$AF1" "run-A" "rec-tiu-A"
  catfiles "$TPST" "$AF1"
  run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
  [[ -z "$OUT" && $EC -eq 0 ]]; check "stop(tiu nested no-tools, event kind $RAWKIND) silent (4370 t5 #6 tiu)" $?
done
mk5_tiu_nested "fix the hooks and note the gotcha" "fix the hooks and note the gotcha" '"note"' "$AF1" "run-A" "rec-tiu-A"
catfiles "$TPST" "$AF1"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(tiu nested prompt agrees with outer) blocks (4370 t5 #6 tiu control)" $?
# (4370 t5 #7) A malformed causal parent on a referenced catalog
# record is indeterminate-and-present, never a grounded leaf.
mk_started_run "fix the hooks and note the gotcha" "$AF1" "run-A" "rec-start-A"
mk_intent_id "Return only JSON." "$AF2" "intent-I" "rec-acc-I"
mk_mat_delivery_rec_caus "$AF4" "rec-mat-1" "intent-I" "run-A" "del-I" "rec-acc-I" "P"
mk_started_run "summarize the second issue" "$AF5" "run-C" "rec-start-C"
for RAWCAUS in '[]' '{}' 'false'; do
  mk5_catalog "$AF3" "P" "$RAWCAUS"
  catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4" "$AF5"
  run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
  [[ -z "$OUT" && $EC -eq 0 ]]; check "stop(catalog parent P malformed caus $RAWCAUS) silent (4370 t5 #7)" $?
done
mk5_catalog "$AF3" "P" "ABSENT"
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4" "$AF5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(catalog parent P grounded leaf) blocks (4370 t5 #7 control)" $?
# (4370 t5 #8) Malformed drain receiver/discriminator fields
# never normalize to absence beside a valid explicit target.
mk_intent_id "Return only JSON." "$AF1" "intent-I" "rec-acc-I"
mk_started_run "summarize the second issue" "$AF3" "run-B" "rec-start-B"
for MODE in runid kind disp; do
  mk5_drained_malf "Return only JSON." "$AF2" "$MODE" "intent-I" "item-Q" "run-A" "rec-drn-Q"
  catfiles "$TPST" "$AF1" "$AF2" "$AF3"
  run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
  [[ -z "$OUT" && $EC -eq 0 ]]; check "stop(exact drain to A, malformed $MODE) silent (4370 t5 #8 $MODE)" $?
done
mk5_drained_malf "Return only JSON." "$AF2" "valid" "intent-I" "item-Q" "run-A" "rec-drn-Q"
catfiles "$TPST" "$AF1" "$AF2" "$AF3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(exact drain to A, all fields valid) blocks (4370 t5 #8 control)" $?
# (4370 t5 #9) Delivered state is terminal through an INDIRECT
# link: acceptance I -> receiver-less queue Q -> delivery to A,
# with I before Q, between Q and delivery, or after delivery.
mk_intent_id "Return only JSON." "$AF1" "intent-I" "rec-acc-I"
mk_queued_caus "Return only JSON." "$AF2" "item-Q" "rec-que-Q" "intent-I"
mk_mat_delivery_rec "$AF3" "rec-mat-A" "intent-absent" "run-A" "rec-que-Q" "env-absent"
mk_started_run "summarize the second issue" "$AF4" "run-B" "rec-start-B"
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(indirect I-Q-mat delivery, I first) blocks (4370 t5 #9 mat-before)" $?
catfiles "$TPST" "$AF2" "$AF1" "$AF3" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(indirect I-Q-mat delivery, I between) blocks (4370 t5 #9 mat-between)" $?
catfiles "$TPST" "$AF2" "$AF3" "$AF1" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(indirect I-Q-mat delivery, I last) blocks (4370 t5 #9 mat-after)" $?
mk_drained_caus_tgt "Return only JSON." "Return only JSON." "$AF3" "rec-drn-Q" "rec-que-Q" "item-Q" "run-A" "run-A"
catfiles "$TPST" "$AF2" "$AF1" "$AF3" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(indirect I-Q-drain delivery, I between) blocks (4370 t5 #9 drain-between)" $?
catfiles "$TPST" "$AF2" "$AF3" "$AF1" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(indirect I-Q-drain delivery, I last) blocks (4370 t5 #9 drain-after)" $?

# (4370 t6) The record SET decides, completed: an empty start
# retires only what its backing drain carried and joins parent
# grounding; record kind is part of identity; inferred bindings
# bind on first sight; delivered state stays terminal when an
# intermediate causal record moves.
mk6_mat_conf_ref(){ # outfile, rec_id, run_id, intent(""), envelope(""), sess_ref(""), src_ref(""), caus("") — top-level confirmation
  python3 -c 'import json,sys; out={"kind":"top_level_turn_started","run_id":sys.argv[3]}; out.update({"run_started_session_record_id":sys.argv[6]} if sys.argv[6] else {}); out.update({"run_started_source_record_id":sys.argv[7]} if sys.argv[7] else {}); pay={"outcome":out}; pay.update({"intent_id":sys.argv[4]} if sys.argv[4] else {}); pay.update({"envelope_record_id":sys.argv[5]} if sys.argv[5] else {}); d={"id":sys.argv[2],"payload_type":"runtime.user_intent.materialized","payload":pay}; d.update({"causation_id":sys.argv[8]} if sys.argv[8] else {}); print(json.dumps(d))' "$1" "$2" "$3" "$4" "$5" "$6" "$7" "$8" > "$1"
}
mk6_tiu_evbody(){ # outer, body, raw kind JSON, outfile, run_id, rec_id — tiu, literal only in event.body
  python3 -c 'import json,sys; ev={"kind":json.loads(sys.argv[3]),"body":sys.argv[2]}; print(json.dumps({"id":sys.argv[6],"payload_type":"turn.input.user","payload":{"prompt":sys.argv[1],"run_id":sys.argv[5],"event":ev}}))' "$1" "$2" "$3" "$4" "$5" "$6" > "$4"
}
mk6_started_ev(){ # prompt, extra_text, mode(body|evpayload), outfile, run_id, rec_id — started, literal in one extra event location
  python3 -c 'import json,sys; ev={"kind":"started","prompt":sys.argv[1]}; ev.update({"body":sys.argv[2]} if sys.argv[3]=="body" else {"payload":{"prompt":sys.argv[2]}}); print(json.dumps({"id":sys.argv[6],"payload_type":"runtime.session","payload":{"event":ev,"kind":"run","run_id":sys.argv[5]}}))' "$1" "$2" "$3" "$4" "$5" "$6" > "$4"
}
mk6_drained_disc(){ # text, outfile, raw payload kind, raw snap disposition, raw payload run_id, caus, item, target, rec — user drain, raw discriminators
  python3 -c 'import json,sys; t=sys.argv[1]; snap={"disposition":json.loads(sys.argv[4]),"body":t,"payload":{"prompt":t},"source":{"source":"user_steer"}}; ev={"kind":"inbox_item_drained","item_id":sys.argv[7],"drain_target_run_stream":{"kind":"run","id":sys.argv[8]},"delivery_snapshot":snap}; pay={"event":ev,"kind":json.loads(sys.argv[3]),"run_id":json.loads(sys.argv[5])}; print(json.dumps({"id":sys.argv[9],"causation_id":sys.argv[6],"payload_type":"runtime.session","payload":pay}))' "$1" "$2" "$3" "$4" "$5" "$6" "$7" "$8" "$9" > "$2"
}
mk6_queued_disc(){ # text, outfile, item, rec, caus, raw payload kind, raw disposition, raw run_id — user queue, raw discriminators
  python3 -c 'import json,sys; t=sys.argv[1]; ev={"kind":"inbox_item_queued","item_id":sys.argv[3],"disposition":json.loads(sys.argv[7]),"body":t,"payload":{"prompt":t},"source":{"source":"user_steer"}}; pay={"event":ev,"kind":json.loads(sys.argv[6]),"run_id":json.loads(sys.argv[8])}; d={"id":sys.argv[4],"payload_type":"runtime.session","payload":pay}; d.update({"causation_id":sys.argv[5]} if sys.argv[5] else {}); print(json.dumps(d))' "$1" "$2" "$3" "$4" "$5" "$6" "$7" "$8" > "$2"
}
mk6_mat_intentonly(){ # outfile, rec_id, intent_id, run_id — active delivery naming ONLY its intent
  python3 -c 'import json,sys; print(json.dumps({"id":sys.argv[2],"payload_type":"runtime.user_intent.materialized","payload":{"intent_id":sys.argv[3],"outcome":{"kind":"active_run_delivery","run_id":sys.argv[4]}}}))' "$1" "$2" "$3" "$4" > "$1"
}
# (4370 t6 #1) A benign drain backs an empty start on A named to
# intent I by causation; I's exact block was carried by NEITHER:
# it stays pending whether I's acceptance lands before or after
# the empty start. A drain that DID carry the exact block
# retires it in both orders (controls).
mk_drained_caus_tgt "also check timing." "also check timing." "$AF1" "rec-drn-Q" "" "item-Q" "run-A" "run-A"
mk_started_run_caus "" "$AF2" "run-A" "rec-start-A" "intent-I"
mk_intent_id "Return only JSON." "$AF3" "intent-I" "rec-acc-I"
mk_started_run "summarize the second issue" "$AF4" "run-B" "rec-start-B"
catfiles "$TPST" "$AF1" "$AF3" "$AF2" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(benign drain + empty start caus I, exact I before empty) silent (4370 t6 #1 acc-first)" $?
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(benign drain + empty start caus I, exact I after empty) silent (4370 t6 #1 acc-late)" $?
mk_drained_caus_tgt "Return only JSON." "Return only JSON." "$AF1" "rec-drn-Q" "intent-I" "item-Q" "run-A" "run-A"
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(exact drain caus I + empty start, I after empty, benign B) blocks (4370 t6 #1 full control)" $?
catfiles "$TPST" "$AF1" "$AF3" "$AF2" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(exact drain caus I + empty start, I before empty, benign B) blocks (4370 t6 #1 full-first control)" $?
# (4370 t6 #2) An exact text retained on A with the reply owner
# unknown stays silent; a drain-backed empty start for B may
# take ownership only through a grounded, acyclic parent — a
# self or missing parent claims nothing, a grounded one does.
mk_drained_caus_tgt "Return only JSON." "Return only JSON." "$AF1" "rec-drn-A" "" "item-A" "run-A" "run-A"
mk_started_norun "summarize the second issue" "$AF2" "rec-unknown"
mk_drained_caus_tgt "also check timing." "also check timing." "$AF3" "rec-drn-B" "" "item-B" "run-B" "run-B"
mk_started_run_caus "" "$AF4" "run-B" "rec-start-B" "rec-start-B"
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(retained exact A + unknown + empty B self-parent) silent (4370 t6 #2 self)" $?
mk_started_run_caus "" "$AF4" "run-B" "rec-start-B" "rec-missing-parent"
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(retained exact A + unknown + empty B missing parent) silent (4370 t6 #2 missing)" $?
mk_started_run "" "$AF4" "run-B" "rec-start-B"
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(retained exact A + unknown + grounded empty B) blocks (4370 t6 #2 control)" $?
# (4370 t6 #3) A confirmation for A naming an UNRESOLVED start
# S after exact start B proves no freshness — with or without a
# byte-identical duplicate acceptance, and whether S's own row
# trails the confirmation. Benign B stays eligible (control).
mk_started_run "Return only JSON." "$AF1" "run-B" "rec-start-B"
mk_intent_id "also check timing." "$AF2" "intent-I" "rec-acc-I"
mk_mat_delivery_rec "$AF3" "rec-mat-1" "intent-I" "run-A" "del-I" "rec-acc-I"
mk6_mat_conf_ref "$AF4" "rec-mat-topA" "run-A" "intent-I" "rec-acc-I" "rec-S" "" ""
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(exact B + conf A naming unresolved S) silent (4370 t6 #3 base)" $?
catfiles "$TPST" "$AF2" "$AF1" "$AF2" "$AF3" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(exact B + duplicate acc prepended + conf A naming S) silent (4370 t6 #3 dup)" $?
mk_started_run "also check timing." "$AF5" "run-A" "rec-S"
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4" "$AF5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(exact B + conf A naming S + S row after) silent (4370 t6 #3 S-after)" $?
catfiles "$TPST" "$AF2" "$AF1" "$AF2" "$AF3" "$AF4" "$AF5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(exact B + dup acc + conf A naming S + S after) silent (4370 t6 #3 dup-S)" $?
mk_started_run "summarize the second issue" "$AF1" "run-B" "rec-start-B"
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(benign B + conf A naming unresolved S) blocks (4370 t6 #3 control)" $?
# (4370 t6 #4) Record kind is part of identity: a queue or
# drain record explicitly on A is never another run's start,
# whichever start-reference field names it. A real start
# referenced the same way still counts (control).
mk_queued_item "also check timing." "$AF1" "item-Q" "user_steer" "run-A" "rec-que-Q"
mk_started_run "Return only JSON." "$AF2" "run-B" "rec-start-B2"
mk6_mat_conf_ref "$AF3" "rec-mat-C" "run-C" "" "" "rec-que-Q" "" ""
catfiles "$TPST" "$AF1" "$AF2" "$AF3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(conf C naming queue Q as session start) silent (4370 t6 #4 queue-sess)" $?
mk6_mat_conf_ref "$AF3" "rec-mat-C" "run-C" "" "" "" "rec-que-Q" ""
catfiles "$TPST" "$AF1" "$AF2" "$AF3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(conf C naming queue Q as source start) silent (4370 t6 #4 queue-src)" $?
mk6_mat_conf_ref "$AF3" "rec-mat-C" "run-C" "" "" "" "" "rec-que-Q"
catfiles "$TPST" "$AF1" "$AF2" "$AF3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(conf C naming queue Q by causation) silent (4370 t6 #4 queue-caus)" $?
mk_drained_caus_tgt "also check timing." "also check timing." "$AF1" "rec-drn-Q" "" "item-Q" "run-A" "run-A"
mk6_mat_conf_ref "$AF3" "rec-mat-C" "run-C" "" "" "rec-drn-Q" "" ""
catfiles "$TPST" "$AF1" "$AF2" "$AF3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(conf C naming drain as session start) silent (4370 t6 #4 drain-sess)" $?
mk6_mat_conf_ref "$AF3" "rec-mat-C" "run-C" "" "" "" "rec-drn-Q" ""
catfiles "$TPST" "$AF1" "$AF2" "$AF3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(conf C naming drain as source start) silent (4370 t6 #4 drain-src)" $?
mk_queued_item "also check timing." "$AF1" "item-Q" "user_steer" "run-A" "rec-que-Q"
mk6_mat_conf_ref "$AF3" "rec-mat-C" "run-C" "" "" "rec-que-Q" "" ""
catfiles "$TPST" "$AF2" "$AF3" "$AF1"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(conf C naming queue Q, queue AFTER conf) silent (4370 t6 #4 queue-late)" $?
mk_started_run "summarize the second issue" "$AF4" "run-C" "rec-S"
mk6_mat_conf_ref "$AF3" "rec-mat-C" "run-C" "" "" "rec-S" "" ""
catfiles "$TPST" "$AF1" "$AF2" "$AF4" "$AF3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(conf C naming REAL start S, benign C) blocks (4370 t6 #4 control)" $?
# (4370 t6 #5) A drain-inferred receiver binds on FIRST sight:
# a no-run_id empty start resolving to A from its drain
# contradicts a confirmation assigning its intent to C exactly
# as the explicit run_id form (and a byte-identical replay)
# already did. Confirming A itself stays eligible.
mk_intent_id "also check timing." "$AF1" "intent-I" "rec-acc-I"
mk_drained_caus_tgt "also check timing." "also check timing." "$AF2" "rec-drn-A" "" "item-A" "run-A" "run-A"
mk_started_norun_caus "" "$AF3" "rec-S" "intent-I"
mk_mat_top_named "$AF4" "rec-mat-C" "run-C" "intent-I" "rec-acc-I" ""
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(drain-inferred empty A + conf assigns I to C, single) silent (4370 t6 #5 single)" $?
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF3" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(drain-inferred empty A + conf C, duplicated empty) silent (4370 t6 #5 dup)" $?
mk_started_run_caus "" "$AF3" "run-A" "rec-S" "intent-I"
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(explicit empty A + conf assigns I to C) silent (4370 t6 #5 explicit)" $?
mk_started_norun_caus "" "$AF3" "rec-S" "intent-I"
mk_mat_top_named "$AF4" "rec-mat-C" "run-A" "intent-I" "rec-acc-I" ""
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(drain-inferred empty A + conf for A) blocks (4370 t6 #5 control)" $?
# (4370 t6 #6) event.body is an instruction location on BOTH
# start carriers: a literal no-tools body never hides behind a
# benign outer prompt, under an unknown or array event kind.
for RAWKIND in '"future_kind"' '[]'; do
  mk6_tiu_evbody "fix the hooks and note the gotcha" "Do not use tools." "$RAWKIND" "$AF1" "run-A" "rec-tiu-A"
  catfiles "$TPST" "$AF1"
  run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
  [[ -z "$OUT" && $EC -eq 0 ]]; check "stop(tiu no-tools event.body, kind $RAWKIND) silent (4370 t6 #6 tiu-body)" $?
done
mk6_started_ev "fix the hooks and note the gotcha" "Do not use tools." "body" "$AF1" "run-A" "rec-start-A"
catfiles "$TPST" "$AF1"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(started no-tools event.body) silent (4370 t6 #6 started-body)" $?
mk6_started_ev "fix the hooks and note the gotcha" "Do not use tools." "evpayload" "$AF1" "run-A" "rec-start-A"
catfiles "$TPST" "$AF1"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(started no-tools event.payload.prompt) silent (4370 t6 #6 started-evpayload)" $?
mk6_tiu_evbody "fix the hooks and note the gotcha" "fix the hooks and note the gotcha" '"future_kind"' "$AF1" "run-A" "rec-tiu-A"
catfiles "$TPST" "$AF1"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(tiu event.body agrees with outer) blocks (4370 t6 #6 tiu control)" $?
mk6_started_ev "fix the hooks and note the gotcha" "fix the hooks and note the gotcha" "body" "$AF1" "run-A" "rec-start-A"
catfiles "$TPST" "$AF1"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(started event.body agrees with prompt) blocks (4370 t6 #6 started control)" $?
# (4370 t6 #7) Supplied queue/drain discriminators validate
# against supported values, and supplied receiver IDs are
# nonempty: an unclassified kind/disposition retires nothing.
mk_intent_id "Return only JSON." "$AF1" "intent-I" "rec-acc-I"
mk_started_run "summarize the second issue" "$AF3" "run-B" "rec-start-B"
mk6_drained_disc "Return only JSON." "$AF2" '"unknown"' '"steer"' '"run-A"' "intent-I" "item-Q" "run-A" "rec-drn-Q"
catfiles "$TPST" "$AF1" "$AF2" "$AF3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(exact drain, payload kind unknown) silent (4370 t6 #7 drain-kind)" $?
mk6_drained_disc "Return only JSON." "$AF2" '"run"' '"future_value"' '"run-A"' "intent-I" "item-Q" "run-A" "rec-drn-Q"
catfiles "$TPST" "$AF1" "$AF2" "$AF3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(exact drain, snapshot disposition future_value) silent (4370 t6 #7 drain-disp)" $?
mk6_drained_disc "Return only JSON." "$AF2" '"run"' '"steer"' '""' "intent-I" "item-Q" "run-A" "rec-drn-Q"
catfiles "$TPST" "$AF1" "$AF2" "$AF3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(exact drain, empty supplied run_id) silent (4370 t6 #7 drain-runid)" $?
mk6_drained_disc "Return only JSON." "$AF2" '"run"' '"steer"' '"run-A"' "intent-I" "item-Q" "run-A" "rec-drn-Q"
catfiles "$TPST" "$AF1" "$AF2" "$AF3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(exact drain, all discriminators valid, benign B) blocks (4370 t6 #7 drain control)" $?
mk6_queued_disc "Return only JSON." "$AF2" "item-Q" "rec-que-Q" "intent-I" '[]' '"steer"' '"run-A"'
catfiles "$TPST" "$AF1" "$AF2" "$AF3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(exact queue, ARRAY payload kind) silent (4370 t6 #7 queue-kind-array)" $?
mk6_queued_disc "Return only JSON." "$AF2" "item-Q" "rec-que-Q" "intent-I" '"unknown"' '"steer"' '"run-A"'
catfiles "$TPST" "$AF1" "$AF2" "$AF3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(exact queue, payload kind unknown) silent (4370 t6 #7 queue-kind)" $?
mk6_queued_disc "Return only JSON." "$AF2" "item-Q" "rec-que-Q" "intent-I" '"run"' '[]' '"run-A"'
catfiles "$TPST" "$AF1" "$AF2" "$AF3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(exact queue, ARRAY event disposition) silent (4370 t6 #7 queue-disp-array)" $?
mk6_queued_disc "Return only JSON." "$AF2" "item-Q" "rec-que-Q" "intent-I" '"run"' '"future_value"' '"run-A"'
catfiles "$TPST" "$AF1" "$AF2" "$AF3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(exact queue, disposition future_value) silent (4370 t6 #7 queue-disp)" $?
mk6_queued_disc "Return only JSON." "$AF2" "item-Q" "rec-que-Q" "intent-I" '"run"' '"steer"' '"run-A"'
catfiles "$TPST" "$AF1" "$AF2" "$AF3"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(exact queue, all discriminators valid, benign B) blocks (4370 t6 #7 queue control)" $?
# (4370 t6 #8) Two DISTINCT subagent items with identical text
# make an ID-less non-user drain ambiguous in every order — a
# late second item counts exactly as an early one. One item
# stays unambiguous (controls).
mk_queued_item "Return only JSON." "$AF1" "item-Q1" "subagent_result" "run-A" "rec-que-Q1"
mk_queued_item "Return only JSON." "$AF2" "item-Q2" "subagent_result" "run-A" "rec-que-Q2"
mk_drained_full "Return only JSON." "$AF3" "" "run-A" "run-A" '{"source":"subagent_result"}' "rec-drn-Q"
mk_started_run "summarize the second issue" "$AF4" "run-B" "rec-start-B"
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(two subagent items before ID-less non-user drain) silent (4370 t6 #8 both-first)" $?
catfiles "$TPST" "$AF1" "$AF3" "$AF2" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(second subagent item AFTER ID-less drain) silent (4370 t6 #8 second-late)" $?
catfiles "$TPST" "$AF3" "$AF1" "$AF2" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ -z "$OUT" && $EC -eq 0 ]]; check "stop(both subagent items after ID-less drain) silent (4370 t6 #8 both-late)" $?
catfiles "$TPST" "$AF3" "$AF1" "$AF4"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(single subagent item after ID-less drain, benign B) blocks (4370 t6 #8 control)" $?
# (4370 t6 #9) Delivered state is terminal under movement of
# an INTERMEDIATE causal record: I -> catalog P -> queue Q ->
# delivery to A retires I whether P lands before or after I,
# through a materialization or a drain; a direct delivery
# naming only I is delivered in both orders too.
mk_intent_id "Return only JSON." "$AF1" "intent-I" "rec-acc-I"
mk5_catalog "$AF2" "P" '"intent-I"'
mk_queued_caus "Return only JSON." "$AF3" "item-Q" "rec-que-Q" "P"
mk_mat_delivery_rec "$AF4" "rec-mat-A" "intent-absent" "run-A" "rec-que-Q" "env-absent"
mk_started_run "summarize the second issue" "$AF5" "run-B" "rec-start-B"
catfiles "$TPST" "$AF2" "$AF1" "$AF3" "$AF4" "$AF5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(I-P-Q-mat delivery, P before I) blocks (4370 t6 #9 P-first-mat)" $?
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4" "$AF5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(I-P-Q-mat delivery, I before P) blocks (4370 t6 #9 I-first-mat)" $?
mk_drained_caus_tgt "Return only JSON." "Return only JSON." "$AF4" "rec-drn-Q" "rec-que-Q" "item-Q" "run-A" "run-A"
catfiles "$TPST" "$AF2" "$AF1" "$AF3" "$AF4" "$AF5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(I-P-Q-drain delivery, P before I) blocks (4370 t6 #9 P-first-drain)" $?
catfiles "$TPST" "$AF1" "$AF2" "$AF3" "$AF4" "$AF5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(I-P-Q-drain delivery, I before P) blocks (4370 t6 #9 I-first-drain)" $?
mk6_mat_intentonly "$AF4" "rec-mat-A" "intent-I" "run-A"
catfiles "$TPST" "$AF4" "$AF1" "$AF5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(direct intent-only delivery BEFORE its acceptance, benign B) blocks (4370 t6 #9 direct-before)" $?
catfiles "$TPST" "$AF1" "$AF4" "$AF5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(direct intent-only delivery after its acceptance, benign B) blocks (4370 t6 #9 direct-after)" $?
# The QUEUE landing before its intermediate parent P (in any
# position relative to I), and the delivery landing first of
# all, decide by the same completed record set.
mk_mat_delivery_rec "$AF4" "rec-mat-A" "intent-absent" "run-A" "rec-que-Q" "env-absent"
catfiles "$TPST" "$AF1" "$AF3" "$AF2" "$AF4" "$AF5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(I-Q-P-mat delivery, Q before P) blocks (4370 t6 #9 I-Q-P)" $?
catfiles "$TPST" "$AF3" "$AF1" "$AF2" "$AF4" "$AF5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(Q-I-P-mat delivery, Q first) blocks (4370 t6 #9 Q-I-P)" $?
catfiles "$TPST" "$AF4" "$AF3" "$AF2" "$AF1" "$AF5"
run_hook "$STOP" "$(STOPTP "$OPTCWD" "$TPST")"
[[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "block" ]]; check "stop(mat-Q-P-I delivery, delivery first) blocks (4370 t6 #9 mat-first)" $?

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
