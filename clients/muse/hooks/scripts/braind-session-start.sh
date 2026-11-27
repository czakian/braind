#!/bin/bash
# SessionStart hook — S1 pointer injection for braind (hooks plan item 18).
#
# Emits one thin additionalContext pointer naming the registered MCP
# server and the think/learn discipline. SessionStart additionalContext
# is a proven model-visible channel on Muse 1.4.25 (R2 fired probes).
# Judgment stays in the agent and the skills/braind procedures; this
# hook only points. It never talks to the daemon, so a down daemon
# cannot break session start (fail-open by construction).
#
# Fail-open silently: no jq / no input = no pointer.

command -v jq >/dev/null 2>&1 || exit 0
cat >/dev/null 2>&1 || true

jq -n '{hookSpecificOutput:{hookEventName:"SessionStart", additionalContext:"braind: this host has a registered MCP server named `brains` (its tools surface as mcp__brains.<verb>: think, learn, relearn, forget, discover, attach, plan, state, query). Before substantial work, think for relevant records in the attached brains. When you establish something durable (a fact, decision, or gotcha), learn it when you learn it, not at session end; corrections are relearn, deletions are forget, and operational state goes through plan/state, never records. If the brains tools are unavailable, proceed without them and note it once."}}' 2>/dev/null || true
exit 0
