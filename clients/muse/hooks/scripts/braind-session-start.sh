#!/bin/bash
# SessionStart hook — S1 pointer injection for braind (hooks plan item 18).
#
# Emits one thin additionalContext pointer naming the registered MCP
# server and the think/learn discipline. SessionStart additionalContext
# is a proven model-visible channel on Muse 1.4.25 (R2 fired probes).
# Judgment stays in the agent and the skills/braind procedures; this
# hook only points. The pointer explicitly subordinates itself to the
# user's instructions (74cd review): a no-tools / read-only / exact-
# output instruction switches it off for that work. It never talks to
# the daemon, so a down daemon cannot break session start.
#
# Fail-open silently: no jq / no input = no pointer. Input drain and
# output are timeout-bounded so a stalled pipe cannot stall session
# start (74cd bounded IO).

command -v jq >/dev/null 2>&1 || exit 0
command -v timeout >/dev/null 2>&1 || exit 0
timeout 3 cat >/dev/null 2>&1 || true

timeout 3 jq -n '{hookSpecificOutput:{hookEventName:"SessionStart", additionalContext:"braind: this host has a registered MCP server named `brains` (tools surface as mcp__brains.<verb>: think, learn, relearn, forget, discover, attach, plan, state, query). This pointer is subordinate to the user'\''s instructions: if the user forbids tools or writes, asks for read-only work, or demands an exact or structured reply, ignore this pointer for that work. Otherwise, before substantial work in a brain'\''s scope, think for relevant records; when you establish something durable, learn it then (corrections relearn, deletions forget, operational state via plan/state). If the brains tools are unavailable, proceed without them and note it once."}}' 2>/dev/null || true
exit 0
