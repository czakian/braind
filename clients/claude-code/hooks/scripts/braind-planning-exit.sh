#!/bin/bash
# PreToolUse(ExitPlanMode) hook — planning-exit braind-flow checklist
# (hooks item 15, S5). R2 proves the seam only on Claude Code:
# ExitPlanMode is a PreToolUse-matchable tool whose payload carries the
# plan text (.tool_input.plan; see codex-plan-adversarial-review.sh).
# In a brain-enabled repo, if the plan does not already carry the
# braind flow (brain+item dispatch, persona, explicit brains, pre-exit
# sweep / nothing-durable returns), inject the checklist as advisory
# additionalContext so the dispatcher plan becomes visible BEFORE
# execution. Silent when the plan already carries it, outside brain
# repos, and on empty/unparseable plans.
#
# NEVER a permissionDecision: "allow" would auto-approve the plan and
# skip the native plan-approval prompt; this hook only informs it.
# Fail-open silently — no jq / no input = no checklist, never a block.
# Wire per project in .claude/settings.json, e.g.:
#   {"hooks":{"PreToolUse":[{"matcher":"ExitPlanMode","hooks":[
#     {"type":"command","command":"\"<abs>/braind-planning-exit.sh\""}]}]}}
# (Plugin hooks/hooks.json wires nothing; install is the user's step.
# Live installation of the item-15 hooks is gated on item 14.)

command -v jq >/dev/null 2>&1 || exit 0
input=$(cat)

plan=$(printf '%s' "$input" | jq -r '.tool_input.plan // empty' 2>/dev/null)
[[ -n "${plan//[[:space:]]/}" ]] || exit 0

cwd=$(printf '%s' "$input" | jq -r '.cwd // empty' 2>/dev/null)
[[ -n "$cwd" ]] || cwd="${CLAUDE_PROJECT_DIR:-$PWD}"
dir="$cwd"; found=0
while [[ -n "$dir" && "$dir" != "/" ]]; do
  [[ -f "$dir/.braind/brain.toml" ]] && { found=1; break; }
  dir=$(dirname "$dir")
done
[[ $found -eq 1 ]] || exit 0

# Already carrying the flow (sweep line + a dispatch field): silent.
if printf '%s' "$plan" | grep -qiE 'pre-exit|nothing-durable' \
   && printf '%s' "$plan" | grep -qiE 'brain|persona'; then
  exit 0
fi

jq -n '{hookSpecificOutput:{hookEventName:"PreToolUse", additionalContext:"Braind-flow checklist (planning exit, brain-enabled repo): before execution — (1) is the dispatcher plan visible in the ledger (plan brain, item ids, dependencies, ready frontier)? (2) does every dispatch carry brain+item (plan get first act), a persona title, and explicit brains/brain (never attach)? (3) are think read-points, KB selection points and the write target named per item (at most six braind-flow lines)? (4) will each executor run its pre-exit sweep and return record/item refs or an explicit nothing-durable/read-only result? Revise the plan to carry what is missing, or state why it does not apply."}}'
exit 0
