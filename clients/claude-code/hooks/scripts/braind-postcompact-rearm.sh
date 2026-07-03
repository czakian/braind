#!/bin/bash
# SessionStart(compact) hook — re-arm /agentic control state after compaction.
#
# Compaction is where prompt-carried protocol dies: dogfooding showed an
# orchestrator that dispatched twelve contract-carrying sub-agents, then
# regressed to bare prompts once its context was compressed. SessionStart
# stdout is added to the session context, so this re-injects the invariant
# POINTERS (not the rules — those live on the blackboard) right after the
# memory-loss event. Speaks only in brain-enabled repos; silent elsewhere.
#
# Fail-open silently: a missing jq just means no re-arm message.

command -v jq >/dev/null 2>&1 || exit 0
input=$(cat)
cwd=$(printf '%s' "$input" | jq -r '.cwd // empty' 2>/dev/null)
[[ -n "$cwd" ]] || cwd="${CLAUDE_PROJECT_DIR:-$PWD}"

dir="$cwd"
while [[ -n "$dir" && "$dir" != "/" ]]; do
  if [[ -f "$dir/.braind/brain.toml" ]]; then
    cat <<'CTX'
Post-compaction re-arm (braind): if this session is orchestrating an /agentic run, protocol details may have been compressed out of context. Do not proceed from memory. Before the next dispatch: re-read the run's control records from the plan brain — think {query: "charter dispatch template", filter: {topics: ["plan/charter", "plan/dispatch-template"]}, brains: ["<plan brain>"]} and expand both. Dispatch sub-agents via subagent_type "braind-agent" or from the dispatch-template record, carrying the CURRENT attach set from the charter. Gate rule: a sub-agent return citing zero brain:ulid refs is ungateable — redispatch with the contract delivered; never transcribe an agent's findings into the brain yourself.
CTX
    exit 0
  fi
  dir=$(dirname "$dir")
done
exit 0
