#!/bin/bash
# Stop hook — S2, the last actionable warm-model capture seam (item 18).
#
# Muse 1.4.25 probe results this shape is built on: Stop fires with
# {stop_hook_active, last_assistant_message}; additionalContext in
# hookSpecificOutput is UNSUPPORTED on Stop, but {"decision":"block",
# "reason":...} (and equivalently exit 2 with stderr) blocks the stop,
# injects the reason as a developer context block, and the main model
# runs again — proven end-to-end by an ordered trace (fact in context ->
# this block -> model calls mcp__brains.learn -> record resolves ->
# session ends). On the re-run Stop fires again with
# stop_hook_active=true; staying silent then is the loop guard, and the
# nothing-durable escape in the reason is the model's side of it.
#
# Fail-open: any parse problem exits 0 without blocking. The hook never
# talks to the daemon; if the daemon is down the model's learn fails,
# the second Stop is silent, and the session still ends.

command -v jq >/dev/null 2>&1 || exit 0
input=$(cat 2>/dev/null) || exit 0
[[ -n "$input" ]] || exit 0

active=$(printf '%s' "$input" | jq -r '.stop_hook_active // false' 2>/dev/null) || exit 0
[[ "$active" == "true" ]] && exit 0

# Escalation data: one best-effort counter line per eligible sweep.
home="${BRAIND_HOME:-$HOME/.braind}"
sid=$(printf '%s' "$input" | jq -r '.session_id // empty' 2>/dev/null)
(mkdir -p "$home/hooks" 2>/dev/null && \
  jq -nc --arg ts "$(date -u +%Y-%m-%dT%H:%M:%SZ 2>/dev/null)" --arg sid "$sid" \
    '{ts:$ts, event:"StopSweep", session_id:$sid}' \
    >> "$home/hooks/counters.jsonl" 2>/dev/null) || true

jq -n '{decision:"block", reason:"braind learn-sweep: before this session ends, check whether anything durable was established here that a future session should know (a fact, a decision and its reason, a gotcha). If yes and it is not already recorded, record it now with mcp__brains.learn into the brain this work belongs to (the session write target or the relevant attached brain): one paragraph-sized claim, right kind, evidence citing the file or command that shows it. Corrections to an existing record are relearn, not a new learn. If nothing durable was established, or everything durable is already recorded, simply finish without calling any tool."}' 2>/dev/null || true
exit 0
