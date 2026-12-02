#!/bin/bash
# PreToolUse(subagent_spawn) hook — advisory dispatch-contract guard for
# orchestrated runs (the Muse port of clients/claude-code's guard),
# extended for hooks item 15 (S6): dispatch-time verification that the
# run-specifics are actually carried, not just that some braind tool is
# named.
#
# In a brain-enabled repo (a .braind/brain.toml on the cwd's repo walk),
# every orchestrated dispatch must carry in its prompt/role: brain+item
# (the assignment, plan get first act), a persona title, and explicit
# brains scope (never attach). A braind-agent type supplies the standing
# rules but NOT the run-specifics, so it is verified too — the old guard
# silent-exited for it and let bare dispatches through. Missing fields
# are named in advisory additionalContext. Muse has no planning-exit
# event (R2 S5: NONE-proven), so this text is also the planning
# fallback: it carries the pre-exit sweep / refs-or-nothing-durable
# return line at the moment of dispatch.
#
# Advisory by design: additionalContext only, NEVER a permissionDecision —
# "allow" would bypass the normal permission flow entirely, and "deny" would
# false-positive on legitimate non-braind dispatches. Silent when compliant.
# The field checks are a documented heuristic over the dispatch text
# (case-insensitive keyword patterns), not a parse: a compliant dispatch
# phrased unusually may still be nudged, and proceeding as-is is allowed.
#
# Fail-open silently: this is a nudge, not a gate — no jq / no input = no
# nudge. Input and every jq run under `timeout` (74cd bounded IO) so a
# stalled pipe cannot stall a dispatch.

command -v jq >/dev/null 2>&1 || exit 0
command -v timeout >/dev/null 2>&1 || exit 0
input=$(timeout 3 cat 2>/dev/null) || exit 0

prompt=$(printf '%s' "$input" | timeout 3 jq -r '[.tool_input.objective // empty, .tool_input.prompt // empty, .tool_input.input // empty, .tool_input.role // empty, .tool_input.task_name // empty] | join("\n")' 2>/dev/null)
[[ -n "${prompt//[[:space:]]/}" ]] || exit 0

# Only nudge inside brain-enabled repos.
cwd=$(printf '%s' "$input" | timeout 3 jq -r '.cwd // empty' 2>/dev/null)
[[ -n "$cwd" ]] || cwd="$PWD"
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

sub_type=$(printf '%s' "$input" | timeout 3 jq -r '.tool_input.subagent_type // .tool_input.subagentType // .tool_input.agentType // empty' 2>/dev/null)
list=$(IFS='; '; echo "${missing[*]}")
if [[ "$sub_type" == "braind-agent" ]]; then
  head="Dispatch-contract check (braind): this braind-agent dispatch is missing run-specifics: $list."
else
  head="Dispatch-contract check (braind): this subagent dispatch in a brain-enabled repo is missing: $list. If this is part of an orchestrated run, redispatch via the braind-agent type or carry the fields in the prompt."
fi
msg="$head Each executor must think before work and at KB selection points, execute its pre-exit sweep before returning, and return record/item refs or an explicit nothing-durable/read-only result. If genuinely unrelated to a run, proceed as-is."
timeout 3 jq -n --arg m "$msg" '{hookSpecificOutput:{hookEventName:"PreToolUse", additionalContext:$m}}' 2>/dev/null || true
exit 0
