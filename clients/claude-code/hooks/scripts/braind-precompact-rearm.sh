#!/bin/bash
# PreCompact hook — pin /agentic control state into the compaction summary.
#
# Compaction is where prompt-carried protocol dies: dogfooding showed an
# orchestrator that dispatched twelve contract-carrying sub-agents, then
# regressed to bare prompts once its context was compressed.
#
# Delivery path (verified against the client's hook executors, v2.1.199):
#   - PreCompact: plain stdout from a succeeded hook becomes extra custom
#     instructions for the summarizer (newCustomInstructions) — the only
#     compaction-adjacent channel that reaches the model's next context.
#   - PostCompact stdout is userDisplayMessage: UI display only.
#   - SessionStart does not fire on compaction in this client version.
# So this emits summarizer instructions that carry the control block INTO
# the summary — the invariants ride the surviving artifact instead of
# hoping to be re-injected after it.
#
# Speaks only in brain-enabled repos (a .braind/brain.toml on the cwd's
# repo walk); silent elsewhere. Always exit 0 — exit 2 would BLOCK
# compaction, and a missing jq just means no pinning.

command -v jq >/dev/null 2>&1 || exit 0
input=$(cat)
cwd=$(printf '%s' "$input" | jq -r '.cwd // empty' 2>/dev/null)
[[ -n "$cwd" ]] || cwd="${CLAUDE_PROJECT_DIR:-$PWD}"

dir="$cwd"
while [[ -n "$dir" && "$dir" != "/" ]]; do
  if [[ -f "$dir/.braind/brain.toml" ]]; then
    cat <<'CTX'
This session may be orchestrating a braind-backed /agentic run. If the conversation shows brains MCP usage (mcp__brains__* tools, a plan brain, dispatched sub-agents), preserve a "braind control" section in the summary stating: the plan brain's name and the run's current attach set; that every dispatch goes via subagent_type "braind-agent" or by expanding the plan brain's plan/dispatch-template record, never composed from memory; that a sub-agent return citing zero brain:ulid refs is ungateable — redispatch with the contract, never transcribe findings into the brain on the agent's behalf; and the in-flight phase statuses and open escalations. Instruct the resumed session to re-read the charter and dispatch-template records from the plan brain before its next dispatch rather than proceeding from this summary alone.
CTX
    exit 0
  fi
  dir=$(dirname "$dir")
done
exit 0
