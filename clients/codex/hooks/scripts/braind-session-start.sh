#!/bin/bash
# SessionStart hook — S1 pointer injection for braind on Codex (hooks
# plan item 27 / C4). Codex shape PROVEN by the C1 fired probe (item 20,
# codex-cli 0.171.0): emitting
# {"hookSpecificOutput":{"hookEventName":"SessionStart",
# "additionalContext":...}} reaches the model as a developer
# response_item with content_item_kinds ["hooks.additional_context"]
# (rollouts 01a21c34-3bd9/49c2/59b2; salience 3/3 hook-only codewords —
# claim effectiveness only at that measured rate). Yes, that is the
# same JSON shape Muse uses; C1's fired output, not analogy, proves it.
#
# Thin, fail-open, <300 tokens; judgment stays in the agent and the
# skills/braind procedures. It never talks to the daemon, so a down
# daemon cannot break session start. The pointer explicitly
# subordinates itself: a user instruction that forbids tools or
# writes, asks for read-only work, or demands an exact/structured
# reply switches it off for that work. Codex surfaces the `brains`
# server's tools verbatim as mcp__brains__<verb> (C1) — the pointer
# names those identifiers, never the Muse spelling mcp__brains.<verb>.
#
# HOOK TRUST (hard caveat): non-managed Codex hooks are silently
# SKIPPED until the user reviews and trusts the hook definition via
# /hooks (C1: trust persists a per-hook trusted_hash in config.toml;
# editing this script does NOT invalidate trust, editing the hook
# definition in hooks.json does). A copied-but-untrusted install is a
# silently dead hook. NEVER instruct --dangerously-bypass-hook-trust
# for live use; it exists for scratch probes only, and the live trust
# step is the user's own /hooks review.
#
# Sources: startup and the documented resume source (handled, not
# fired-proven in scratch) get the identical pointer; compact
# (S3 — C1 proved SessionStart source=compact fires headless,
# 01a21c3c-8896) gets a distinct re-injection text. No PreCompact /
# PostCompact hooks ship here: Codex gives them no additionalContext
# channel (continue:false only, R2 rev2).
#
# BUS SEAM POINTER (plan/braind-next item 47 / P4): the S1 pointer
# additionally appends the daemon-owned P1 seam text verbatim —
# SEAM_POINTER_TEXT in crates/braind/src/bus.rs (item 44), copied
# byte-for-byte below as $bus_pointer; never reword it here (the
# lifecycle test extracts the constant from bus.rs and asserts the
# emitted context contains it exactly). Still daemon-free: static
# text only, no daemon query, so daemon-down stays fail-open. Codex
# S2 disposition is the FLOOR (plan/braind-hooks
# 01M8E8NNSY7490X2HKJH4VJRGP): no Stop presentation ships; mid/
# end-session presentation is envelope piggyback on the next verb
# call plus explicit bus pulls only.
#
# Fail-open silently: jq/timeout absent, empty or malformed stdin, or
# a non-SessionStart payload = no pointer, exit 0. Input drain and
# output are timeout-bounded so a stalled pipe cannot stall startup.

command -v jq >/dev/null 2>&1 || exit 0
command -v timeout >/dev/null 2>&1 || exit 0

input=$(timeout 3 cat 2>/dev/null) || exit 0
[ -n "$input" ] || exit 0

# Exactly one JSON object, SessionStart, or silence (-s slurp makes a
# concatenated second object or trailing garbage fail the guard). A
# present source must be a string; classification happens inside jq
# (exact string match) and only a fixed branch label reaches bash, so
# shell command substitution can never strip e.g. "compact\n" into
# "compact". Absent source and ordinary unknown strings => generic.
branch=$(printf '%s' "$input" | timeout 3 jq -ser '
  if length == 1 and (.[0] | type) == "object"
     and .[0].hook_event_name == "SessionStart"
     and ((.[0] | has("source") | not) or ((.[0].source | type) == "string"))
  then (if (.[0].source // "startup") == "compact"
        then "compact" else "generic" end)
  else error end' 2>/dev/null) || exit 0

# SEAM_POINTER_TEXT, copied verbatim from crates/braind/src/bus.rs
# (P1, item 44) — the one daemon-owned seam string. Do not fork its
# wording; if bus.rs changes it, re-copy it here unchanged.
bus_pointer="braind bus: events may be queued durably for this session; pull them with the bus digest/inbox ops when tool use fits your work. An idle session is not woken: queued events wait for your next seam or verb call, with no delivery-time bound. Preview and read do not ack; only bus ack settles. This pointer is subordinate to the user's instructions: if tools or writes are forbidden, work is read-only, or an exact reply is demanded, ignore it for that work."

case "$branch" in
  compact)
    ctx="braind (re-injected after compaction): the registered MCP server named \`brains\` is available (tools surface as mcp__brains__think, mcp__brains__learn, mcp__brains__relearn, mcp__brains__forget, mcp__brains__plan, mcp__brains__state, mcp__brains__bus). This pointer is subordinate to the user's instructions: if the user forbids tools or writes, asks for read-only work, or demands an exact or structured reply, ignore this pointer for that work. Context was compacted: before continuing substantial work in a brain's scope, mcp__brains__think to reload relevant records instead of the summary alone, and mcp__brains__learn durable findings. If the brains tools are unavailable, proceed without them and note it once."
    ;;
  generic)
    ctx="braind: this host has a registered MCP server named \`brains\` (tools surface as mcp__brains__think, mcp__brains__learn, mcp__brains__relearn, mcp__brains__forget, mcp__brains__plan, mcp__brains__state, mcp__brains__bus). This pointer is subordinate to the user's instructions: if the user forbids tools or writes, asks for read-only work, or demands an exact or structured reply, ignore this pointer for that work. Otherwise, before substantial work in a brain's scope, mcp__brains__think for relevant records; when you establish something durable, mcp__brains__learn it then (corrections relearn, deletions forget, operational state via plan/state). If the brains tools are unavailable, proceed without them and note it once."
    ;;
  *) exit 0 ;;
esac

ctx="$ctx $bus_pointer"

timeout 3 jq -n --arg ctx "$ctx" \
  '{hookSpecificOutput:{hookEventName:"SessionStart", additionalContext:$ctx}}' \
  2>/dev/null || true
exit 0
