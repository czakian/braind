#!/bin/bash
# PreToolUse(subagent_spawn) hook — advisory dispatch-contract guard for
# orchestrated runs (the Muse port of clients/claude-code's guard).
#
# In a brain-enabled repo (a .braind/brain.toml on the cwd's repo walk), a
# sub-agent dispatch that names neither the braind-agent type nor any
# mcp__brains tool is a dispatch without the blackboard — the decay mode
# observed in dogfooding: an orchestrator held its improvised contract for
# twelve dispatches, then drifted to bare prompts. This hook injects a
# one-line reminder at the exact moment of drift.
#
# Advisory by design: additionalContext only, NEVER a permissionDecision —
# "allow" would bypass the normal permission flow entirely, and "deny" would
# false-positive on legitimate non-braind dispatches. Silent when compliant.
#
# Fail-open silently: this is a nudge, not a gate — no jq / no input = no
# nudge. Input and every jq run under `timeout` (74cd bounded IO) so a
# stalled pipe cannot stall a dispatch.

command -v jq >/dev/null 2>&1 || exit 0
command -v timeout >/dev/null 2>&1 || exit 0
input=$(timeout 3 cat 2>/dev/null) || exit 0

sub_type=$(printf '%s' "$input" | timeout 3 jq -r '.tool_input.subagent_type // .tool_input.subagentType // .tool_input.agentType // empty' 2>/dev/null)
case "$sub_type" in braind-agent) exit 0 ;; esac

prompt=$(printf '%s' "$input" | timeout 3 jq -r '.tool_input.objective // .tool_input.prompt // .tool_input.input // empty' 2>/dev/null)
[[ -n "$prompt" ]] || exit 0
case "$prompt" in *mcp__brains.*|*mcp__brains__*) exit 0 ;; esac

# Only nudge inside brain-enabled repos.
cwd=$(printf '%s' "$input" | timeout 3 jq -r '.cwd // empty' 2>/dev/null)
[[ -n "$cwd" ]] || cwd="$PWD"
dir="$cwd"
found=0
while [[ -n "$dir" && "$dir" != "/" ]]; do
  [[ -f "$dir/.braind/brain.toml" ]] && { found=1; break; }
  dir=$(dirname "$dir")
done
[[ $found -eq 1 ]] || exit 0

timeout 3 jq -n '{hookSpecificOutput:{hookEventName:"PreToolUse", additionalContext:"Dispatch-contract check (braind): this subagent dispatch names no mcp__brains tool and is not a braind-agent, in a brain-enabled repo. If this is part of an orchestrated run, deliver the blackboard: redispatch via the braind-agent type, or state the brains contract explicitly in the dispatch prompt (the attach set and the knowledge-verb rules). If it is genuinely unrelated to a run, proceed as-is."}}'
exit 0
