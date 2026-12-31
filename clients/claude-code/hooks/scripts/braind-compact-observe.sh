#!/bin/bash
# PreCompact/PostCompact hook — observe-only boundary marker for
# Claude Code (hooks item 8), adapted from the Muse client (item 18).
#
# Muse gives compaction hooks NO main-model learn channel:
# a PreCompact hook's exit-0 stdout becomes instructions for the
# compaction summarizer only (docs: "Claude Code uses its stdout as
# instructions for the compaction summary"; systemMessage/continue
# discarded), and PostCompact has no decision control. So this hook
# emits NOTHING on stdout and makes no learn claims. It appends one
# counter line per boundary to $BRAIND_HOME/hooks/counters.jsonl —
# the escalation data for classifying eligible vs missing-trace
# compaction loss later (learns after a boundary never count
# toward that boundary). The actionable capture seam is the Rust Stop
# sweep (`braind hook stop --harness claude`), not compaction.
#
# Bounded fail-open: every step runs under `timeout`, the counter
# file's OPEN is inside the timed process, and any failure (no jq,
# garbage input, unwritable home) exits 0 silently — compaction
# never waits on an observational write. It never talks to the
# daemon. Wire per project/user in .claude/settings.json; plugin
# hooks/hooks.json wires nothing (item 14 gate).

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
# Open inside the timed child shell (a stalled open dies with it).
printf '%s\n' "$line" | timeout 2 bash -c 'cat >> "$1"' _ "$home/hooks/counters.jsonl" 2>/dev/null || exit 0
exit 0
