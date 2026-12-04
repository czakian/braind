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
#
# P2 (plan/braind-next item 45): the P1 bus seam pointer is APPENDED
# after the think/learn pointer, copied VERBATIM from
# SEAM_POINTER_TEXT in crates/braind/src/bus.rs (item 44; ratified
# plan/braind-next:01M8W8Y95F1EPVNGZ1M5PBZJFS — never fork the
# wording; test_lifecycle_hooks.sh cross-checks the bytes against
# bus.rs). Both pointers share the ONE 300 proxy-token seam total.
# Seam law: hooks stay daemon-free pointers — this script never
# talks to the daemon and never renders event previews (those ride
# the tool envelope and explicit bus digest/inbox pulls), and it
# acks nothing: presentation never advances any cursor; only an
# explicit bus ack settles. Live registration of anything beyond
# this already-shipped script stays owner-gated
# (plan/braind-hooks item 14).

command -v jq >/dev/null 2>&1 || exit 0
command -v timeout >/dev/null 2>&1 || exit 0
timeout 3 cat >/dev/null 2>&1 || true

timeout 3 jq -n '{hookSpecificOutput:{hookEventName:"SessionStart", additionalContext:"braind: MCP server `brains` (mcp__brains.<verb>: think, learn, relearn, forget, discover, attach, plan, state, query). Subordinate to user instructions: ignore if tools or writes are forbidden, work is read-only, or an exact or structured reply is demanded. Otherwise think before substantial work in a brain'\''s scope and learn durable findings; if unavailable, proceed and note it once. braind bus: events may be queued durably; pull with bus digest/inbox. Idle sessions are not woken: no delivery-time bound. Preview/read never ack; only bus ack settles. Subordinate to the user'\''s instructions: ignore if tools or writes are forbidden, work is read-only, or an exact reply is demanded."}}' 2>/dev/null || true
exit 0
