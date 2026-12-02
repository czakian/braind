#!/bin/bash
# PostToolUse(Agent|Task) hook — pre-exit sweep check at return (hooks
# item 15). In a brain-enabled repo, an executor return that carries no
# braind pointer (a record ref brain:01… ULID or an items:<id> row ref)
# and no explicit nothing-durable/read-only result gets advisory
# additionalContext telling the dispatcher to run the sweep check
# before accepting the return. Advisory only, never a
# permissionDecision; silent when the return carries refs, outside
# brain repos, or on any unparseable/empty response (fail-open).
# Narrow matcher only — wire per project in .claude/settings.json:
#   {"hooks":{"PostToolUse":[{"matcher":"Agent|Task","hooks":[
#     {"type":"command","command":"\"<abs>/braind-dispatch-return.sh\""}]}]}}

command -v jq >/dev/null 2>&1 || exit 0
input=$(cat)

resp=$(printf '%s' "$input" | jq -r '(.tool_response // .tool_result // .response // .output // empty) | if type=="string" then . else tojson end' 2>/dev/null)
[[ -n "${resp//[[:space:]]/}" ]] || exit 0

cwd=$(printf '%s' "$input" | jq -r '.cwd // empty' 2>/dev/null)
[[ -n "$cwd" ]] || cwd="${CLAUDE_PROJECT_DIR:-$PWD}"
dir="$cwd"; found=0
while [[ -n "$dir" && "$dir" != "/" ]]; do
  [[ -f "$dir/.braind/brain.toml" ]] && { found=1; break; }
  dir=$(dirname "$dir")
done
[[ $found -eq 1 ]] || exit 0

if printf '%s' "$resp" | grep -qE '[A-Za-z][A-Za-z0-9/_-]*:(01[0-9A-HJKMNP-TV-Z]{24}|items:[0-9]+)|nothing[- ]durable|no durable|read[- ]only'; then
  exit 0
fi

jq -n '{hookSpecificOutput:{hookEventName:"PostToolUse", additionalContext:"Return-contract check (braind): this executor return carries no braind refs and no explicit nothing-durable/read-only result. If this was an orchestrated dispatch, run the pre-exit sweep check before accepting it: planned learns/relearns executed and wired to the item via plan update add_refs, or an explicit statement that nothing durable was produced. If unrelated to a run, ignore."}}'
exit 0
