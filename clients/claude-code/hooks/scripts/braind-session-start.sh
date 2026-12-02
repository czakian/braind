#!/bin/bash
# SessionStart hook — S1 pointer injection for braind on Claude Code
# (hooks item 8). Channel PROVEN by the R2 fired probe (Claude Code
# 2.1.332, scratch --settings session 4a3f9d41): SessionStart
# hookSpecificOutput.additionalContext sentinels appear in the
# transcript hook_additional_context / api-request blob. Sources
# startup (fires+delivers) and resume (fires) are probe-observed;
# clear/fork take the identical pointer. source=compact is the S3
# post-compaction re-injection on the same proven channel with a
# distinct text — its firing at a real boundary is claimed only to
# the extent item 8's scratch compaction proof shows it.
#
# Thin, fail-open, <150 proxy tokens per branch; judgment stays in
# the agent and the skills/braind procedures. It never talks to the
# daemon, so a down daemon cannot break session start. The pointer
# subordinates itself: a user instruction that forbids tools/writes,
# asks for read-only work, or demands an exact/structured reply
# switches it off for that work. Tool names depend on registration
# (mcp__brains__* user-scope, mcp__plugin_braind_brains__* plugin)
# and are deferred behind ToolSearch on Muse — say so.
#
# Fail-open silently: jq/timeout absent, empty/malformed stdin, a
# non-SessionStart payload, or a non-string source = exit 0, no
# output. IO is timeout-bounded. Wire per project/user in
# .claude/settings.json; plugin hooks/hooks.json wires nothing
# (live installation is gated on item 14).

command -v jq >/dev/null 2>&1 || exit 0
command -v timeout >/dev/null 2>&1 || exit 0

input=$(timeout 3 cat 2>/dev/null) || exit 0
[ -n "$input" ] || exit 0

# Exactly one JSON object, SessionStart, string-or-absent source, or
# silence. Classification inside jq; only a branch label reaches bash.
branch=$(printf '%s' "$input" | timeout 3 jq -ser '
  if length == 1 and (.[0] | type) == "object"
     and .[0].hook_event_name == "SessionStart"
     and ((.[0] | has("source") | not) or ((.[0].source | type) == "string"))
  then (if (.[0].source // "startup") == "compact"
        then "compact" else "generic" end)
  else error end' 2>/dev/null) || exit 0

case "$branch" in
  compact)
    ctx="braind (re-injected after compaction): the MCP server \`brains\` is still available (tools mcp__brains__* / mcp__plugin_braind_brains__*: think, learn, relearn, forget, plan, state; load via ToolSearch if deferred). Subordinate to the user's instructions: no-tools/read-only/exact-or-structured-reply instructions switch this off. Context was compacted: think to reload relevant records before substantial work in a brain's scope, and learn durable findings as you establish them. If brains is unavailable, proceed and note it once."
    ;;
  generic)
    ctx="braind: this host has an MCP server named \`brains\` (tools mcp__brains__* / mcp__plugin_braind_brains__*: think, learn, relearn, forget, plan, state; load via ToolSearch if deferred). Subordinate to the user's instructions: no-tools/read-only/exact-or-structured-reply instructions switch this off. Otherwise think before substantial work in a brain's scope and learn durable findings then (corrections relearn, operational state via plan/state). If brains is unavailable, proceed and note it once."
    ;;
  *) exit 0 ;;
esac

timeout 3 jq -n --arg ctx "$ctx" \
  '{hookSpecificOutput:{hookEventName:"SessionStart", additionalContext:$ctx}}' \
  2>/dev/null || true
exit 0
