#!/bin/bash
# PostToolUse(subagent_spawn) hook — pre-exit sweep check at return
# (hooks item 15, S7-by-dispatch-matcher for Muse, which has no
# SubagentStop event per R2). In a brain-enabled repo, an executor
# return that carries no braind pointer (a record ref brain:01… ULID
# or an items:<id> row ref) and no explicit nothing-durable/read-only
# result gets advisory additionalContext telling the dispatcher to run
# the sweep check before accepting the return. Advisory only, never a
# permissionDecision; silent when the return carries refs, outside
# brain repos, or on any unparseable/empty response shape (fail-open,
# timeout-bounded like the dispatch guard). Model visibility of
# PostToolUse context on this matcher is contract-tested, not
# fired-proven; the dispatch guard's PreToolUse text states the same
# return contract where the channel is proven.

command -v jq >/dev/null 2>&1 || exit 0
command -v timeout >/dev/null 2>&1 || exit 0
input=$(timeout 3 cat 2>/dev/null) || exit 0

resp=$(printf '%s' "$input" | timeout 3 jq -r '(.tool_response // .tool_result // .response // .output // empty) | if type=="string" then . else tojson end' 2>/dev/null)
[[ -n "${resp//[[:space:]]/}" ]] || exit 0

cwd=$(printf '%s' "$input" | timeout 3 jq -r '.cwd // empty' 2>/dev/null)
[[ -n "$cwd" ]] || cwd="$PWD"
dir="$cwd"; found=0
while [[ -n "$dir" && "$dir" != "/" ]]; do
  [[ -f "$dir/.braind/brain.toml" ]] && { found=1; break; }
  dir=$(dirname "$dir")
done
[[ $found -eq 1 ]] || exit 0

if printf '%s' "$resp" | grep -qE '[A-Za-z][A-Za-z0-9/_-]*:(01[0-9A-HJKMNP-TV-Z]{24}|items:[0-9]+)|nothing[- ]durable|no durable|read[- ]only'; then
  exit 0
fi

timeout 3 jq -n '{hookSpecificOutput:{hookEventName:"PostToolUse", additionalContext:"Return-contract check (braind): this executor return carries no braind refs and no explicit nothing-durable/read-only result. If this was an orchestrated dispatch, run the pre-exit sweep check before accepting it: planned learns/relearns executed and wired to the item via plan update add_refs, or an explicit statement that nothing durable was produced. If unrelated to a run, ignore."}}' 2>/dev/null || true
exit 0
