#!/bin/bash
# SessionStart hook — S1 pointer injection for braind on agy (item 25).
#
# Emits one thin injectSteps systemMessage pointer naming the brains
# MCP server in agy's probe-proven spelling (native call_mcp_tool
# {ServerName: brains, ToolName: <verb>}; item-22 probes on agy 1.5.18,
# fact plan/braind-hooks:01M8E46Q1NM54ZD51ASDM6ES76). systemMessage is
# model-visible and persists; userMessage is never used — it clobbers
# Stop's lastUserInput (probe A/N1). Judgment stays in the agent and
# the skills/braind procedures; this hook only points. The pointer
# subordinates itself to the user's instructions (muse 74cd lesson): a
# no-tools / read-only / exact-or-structured instruction switches it
# off for that work. It never talks to the daemon.
#
# SessionStart misses --conversation resume (probe N1: no
# SessionStart; PreInvocation fires with invocationNum reset to 0 and
# initialNumSteps=6, vs initialNumSteps=1 on every fresh
# invocationNum==0 PreInvocation). The PreInvocation arm below is
# resume cover only — gated to invocationNum==0 AND
# initialNumSteps>1 (both JSON numbers) — so a fresh session receives
# exactly one pointer and no per-prompt tier is shipped.
#
# Fail-open silently: no jq/timeout, or any payload that is not
# exactly one JSON object for one of the two proven events (with the
# resume gate above), exits 0 with EMPTY stdout. Input drain is
# timeout-bounded so a stalled pipe cannot stall session start.

command -v jq >/dev/null 2>&1 || exit 0
command -v timeout >/dev/null 2>&1 || exit 0
input=$(timeout 3 cat 2>/dev/null) || exit 0
[[ -n "$input" ]] || exit 0

# Strict guard: exactly one value, an object, a proven event; a
# PreInvocation additionally needs the numeric resume gate.
ok=$(printf '%s' "$input" | timeout 3 jq -se '
  length == 1
  and (.[0] | type == "object")
  and (
    (.[0].hookEventName == "SessionStart")
    or (
      .[0].hookEventName == "PreInvocation"
      and (.[0].invocationNum | type == "number" and . == 0)
      and (.[0].initialNumSteps | type == "number" and . > 1)
    )
  )
' 2>/dev/null) || exit 0
[[ "$ok" == "true" ]] || exit 0

timeout 3 jq -n '{injectSteps:[{systemMessage:{systemMessage:"braind: this host has an MCP server `brains` (call_mcp_tool {ServerName: brains, ToolName: think|learn|relearn|forget|discover|attach|plan|state|query}). This pointer is subordinate to the user'\''s instructions: if the user forbids tools or writes, asks read-only work, or demands an exact or structured reply, ignore it for that work. Otherwise, before substantial work in a brain'\''s scope, think for records; when you establish something durable, learn it then (corrections relearn, deletions forget, state via plan/state). If brains tools are unavailable, proceed anyway and note it once."}}]}' 2>/dev/null || true
exit 0
