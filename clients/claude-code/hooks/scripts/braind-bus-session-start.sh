#!/bin/bash
# SessionStart hook — bus seam pointer for braind on Claude Code
# (plan/braind-next item 46, P3). Emits the P1 pointer constant's
# text ONLY (SEAM_POINTER_TEXT, crates/braind/src/bus.rs, copied
# verbatim — never fork the wording) as SessionStart
# hookSpecificOutput.additionalContext, for source
# startup|resume|compact in one source-switched script. Compact
# (S3) re-presents the identical pointer after context loss — the
# claude-only seam win; channel PROVEN by hooks items 8/R2 scratch
# probes (hook_additional_context + api blob, incl. a real
# source=compact boundary).
#
# Ratified seam law (plan/braind-next:01M8W8Y95F1EPVNGZ1M5PBZJFS):
# hooks stay DAEMON-FREE pointers. This script never talks to the
# daemon and never renders event previews (those ride the envelope
# and explicit bus digest/inbox pulls), so a down daemon cannot
# break session start. It acks nothing: previews, reads, hook
# presentation never advance any cursor; only bus ack settles.
#
# Fail-open silently: jq/timeout absent, empty/malformed stdin, a
# non-SessionStart payload, a non-string source, or any source
# outside startup|resume|compact = exit 0, no output. IO is
# timeout-bounded. Register ONLY in scratch/per-project settings
# for now: plugin hooks/hooks.json wires nothing (live exposure is
# owner-gated, plan/braind-hooks item 14).

command -v jq >/dev/null 2>&1 || exit 0
command -v timeout >/dev/null 2>&1 || exit 0

input=$(timeout 3 cat 2>/dev/null) || exit 0
[ -n "$input" ] || exit 0

# Exactly one JSON object, SessionStart, string source in the named
# set, or silence. Classification inside jq; only a label reaches bash.
branch=$(printf '%s' "$input" | timeout 3 jq -ser '
  if length == 1 and (.[0] | type) == "object"
     and .[0].hook_event_name == "SessionStart"
     and ((.[0].source | type) == "string")
     and (.[0].source == "startup" or .[0].source == "resume"
          or .[0].source == "compact")
  then "pointer"
  else error end' 2>/dev/null) || exit 0

case "$branch" in
  pointer) ;;
  *) exit 0 ;;
esac

# SEAM_POINTER_TEXT verbatim (114 proxy tokens, inside the 300-token
# seam total; the envelope digest renders into what it leaves).
ctx="braind bus: events may be queued durably for this session; pull them with the bus digest/inbox ops when tool use fits your work. An idle session is not woken: queued events wait for your next seam or verb call, with no delivery-time bound. Preview and read do not ack; only bus ack settles. This pointer is subordinate to the user's instructions: if tools or writes are forbidden, work is read-only, or an exact reply is demanded, ignore it for that work."

timeout 3 jq -n --arg ctx "$ctx" \
  '{hookSpecificOutput:{hookEventName:"SessionStart", additionalContext:$ctx}}' \
  2>/dev/null || true
exit 0
