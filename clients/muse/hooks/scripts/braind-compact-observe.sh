#!/bin/bash
# PreCompact/PostCompact hook — observe-only boundary marker (item 18).
#
# Muse 1.4.25 rejects every model channel here: additionalContext and
# decision both come back "unsupported", and exit 2 fails the hook run
# while compaction still installs (R2 decisive probes). So this hook
# makes no learn claims: it appends one counter line per boundary to
# $BRAIND_HOME/hooks/counters.jsonl, the escalation data for whether
# compaction loss is worth a stronger seam later, and emits nothing.
#
# Bounded fail-open (74cd M): input, every jq/date and the counter IO
# run under `timeout`, with the counter file's OPEN inside the timed
# process; an unwritable home, a stall, or garbage input still exits
# 0 silently and never makes compaction wait on an observational
# write.

command -v timeout >/dev/null 2>&1 || exit 0
input=$(timeout 3 cat 2>/dev/null) || exit 0
command -v jq >/dev/null 2>&1 || exit 0

event=$(printf '%s' "$input" | timeout 3 jq -r '.hook_event_name // empty' 2>/dev/null) || exit 0
case "$event" in PreCompact|PostCompact) ;; *) exit 0 ;; esac
trigger=$(printf '%s' "$input" | timeout 3 jq -r '.trigger // empty | if type=="string" then . else empty end' 2>/dev/null) || exit 0
sid=$(printf '%s' "$input" | timeout 3 jq -r '.session_id // empty | if type=="string" then . else empty end' 2>/dev/null) || exit 0

home="${BRAIND_HOME:-$HOME/.braind}"
timeout 2 mkdir -p "$home/hooks" 2>/dev/null || exit 0
ts=$(timeout 2 date -u +%s 2>/dev/null) || exit 0
[[ "$ts" =~ ^[0-9]+$ ]] || exit 0
line=$(timeout 3 jq -nc --argjson ts "$ts" \
  --arg event "$event" --arg trigger "$trigger" --arg sid "$sid" \
  '{ts:$ts, event:$event, trigger:$trigger, session_id:$sid}' 2>/dev/null) || exit 0
[[ -n "$line" ]] || exit 0
# Open inside the timed child shell so a FIFO counter cannot stall the hook.
printf '%s\n' "$line" | timeout 2 bash -c 'cat >> "$1"' _ "$home/hooks/counters.jsonl" 2>/dev/null || exit 0
exit 0
