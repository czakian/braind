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
# Fail-open: unwritable home or garbage input still exits 0 silently.

input=$(cat 2>/dev/null) || exit 0
command -v jq >/dev/null 2>&1 || exit 0

event=$(printf '%s' "$input" | jq -r '.hook_event_name // empty' 2>/dev/null) || exit 0
case "$event" in PreCompact|PostCompact) ;; *) exit 0 ;; esac
trigger=$(printf '%s' "$input" | jq -r '.trigger // empty' 2>/dev/null)
sid=$(printf '%s' "$input" | jq -r '.session_id // empty' 2>/dev/null)

home="${BRAIND_HOME:-$HOME/.braind}"
(mkdir -p "$home/hooks" 2>/dev/null && \
  jq -nc --arg ts "$(date -u +%Y-%m-%dT%H:%M:%SZ 2>/dev/null)" \
    --arg event "$event" --arg trigger "$trigger" --arg sid "$sid" \
    '{ts:$ts, event:$event, trigger:$trigger, session_id:$sid}' \
    >> "$home/hooks/counters.jsonl" 2>/dev/null) || true
exit 0
