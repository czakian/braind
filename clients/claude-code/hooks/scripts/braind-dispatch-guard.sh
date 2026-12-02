#!/bin/bash
# PreToolUse(Agent|Task) hook — advisory dispatch-contract guard for
# orchestrated runs, extended for hooks item 15 (S6): dispatch-time
# verification that the run-specifics are actually carried.
#
# In a brain-enabled repo (a .braind/brain.toml on the cwd's repo walk),
# every orchestrated dispatch must carry in its prompt: brain+item (the
# assignment, plan get first act), a persona title, and explicit brains
# scope (never attach). A braind-agent type supplies the standing rules
# but NOT the run-specifics, so it is verified too — the old guard
# silent-exited for it (and for any prompt naming an mcp__brains tool)
# and let bare dispatches drift through. Missing fields are named.
#
# Advisory by design: additionalContext only, NEVER a permissionDecision —
# "allow" would bypass the normal permission flow entirely, and "deny" would
# false-positive on legitimate non-braind dispatches. Silent when compliant.
# The field checks are a documented heuristic over the prompt text
# (case-insensitive keyword patterns), not a parse: an unusually phrased
# compliant dispatch may still be nudged, and proceeding as-is is allowed.
#
# Fail-open silently: this is a nudge, not a gate — no jq / no input = no nudge.

command -v jq >/dev/null 2>&1 || exit 0
input=$(cat)

prompt=$(printf '%s' "$input" | jq -r '.tool_input.prompt // empty' 2>/dev/null)
[[ -n "$prompt" ]] || exit 0

# Only nudge inside brain-enabled repos.
cwd=$(printf '%s' "$input" | jq -r '.cwd // empty' 2>/dev/null)
[[ -n "$cwd" ]] || cwd="${CLAUDE_PROJECT_DIR:-$PWD}"
dir="$cwd"; found=0
while [[ -n "$dir" && "$dir" != "/" ]]; do
  [[ -f "$dir/.braind/brain.toml" ]] && { found=1; break; }
  dir=$(dirname "$dir")
done
[[ $found -eq 1 ]] || exit 0

has(){ printf '%s' "$prompt" | grep -qiE "$1"; }
missing=()
if ! { has 'plan[[:space:]]+get' || { has 'brain' && has '(item|id)[[:space:]]*:?[[:space:]]*[0-9]'; }; }; then
  missing+=("brain+item (assignment: plan brain + item id, plan get first act)")
fi
has 'persona|(^|[^A-Za-z])(Implementer|Architect|Reviewer|Debugger|Orchestrator|Analyst|Junior dev)([^A-Za-z]|$)' \
  || missing+=("persona (title to fetch from personas, adopted silently)")
has 'brains[[:space:]]*[:=\[]|never attach|explicit brain' \
  || missing+=("brains (explicit brain/brains on every call; never attach)")
[[ ${#missing[@]} -eq 0 ]] && exit 0

# The bare name (a user-scope agent file) or the plugin's namespaced one.
sub_type=$(printf '%s' "$input" | jq -r '.tool_input.subagent_type // empty' 2>/dev/null)
list=$(IFS='; '; echo "${missing[*]}")
case "$sub_type" in
  braind-agent|braind:braind-agent)
    head="Dispatch-contract check (braind): this braind-agent dispatch is missing run-specifics: $list." ;;
  *)
    head="Dispatch-contract check (braind): this Agent dispatch in a brain-enabled repo is missing: $list. If this is part of an orchestrated run, redispatch via the braind-agent type or carry the fields in the prompt." ;;
esac
msg="$head Each executor must think before work and at KB selection points, execute its pre-exit sweep before returning, and return record/item refs or an explicit nothing-durable/read-only result. If genuinely unrelated to a run, proceed as-is."
jq -n --arg m "$msg" '{hookSpecificOutput:{hookEventName:"PreToolUse", additionalContext:$m}}'
exit 0
