#!/bin/bash
# Adversarial Codex review of a generated PLAN, gating execution.
#
# Two modes (selected by $1):
#   (default)  PreToolUse(ExitPlanMode): review the plan before it can run. BLOCKING.
#   reset      PostToolUse(ExitPlanMode): a plan actually executed -> reset round counter.
#
# Per-session round behavior on the PreToolUse path:
#   - Codex reviews the plan against the real codebase (read-only, repo access).
#   - CONSENSUS  -> do not block; your normal plan-approval prompt appears. Counter reset.
#   - CONCERNS, rounds 1-2 -> deny + feed concerns to Claude => it auto-revises & re-presents.
#   - CONCERNS, round 3+    -> ask you: approve the plan anyway, or send back to revise.
# Fails OPEN (never blocks planning) if Codex is unavailable, times out, or errors.

mode="${1:-review}"

# Every input/output path below goes through jq. A missing jq must fail open
# LOUDLY — the silent version of this failure disables the gate on every
# ExitPlanMode while looking installed. Hand-written JSON: jq isn't available.
if ! command -v jq >/dev/null 2>&1; then
  [[ "$mode" == "reset" ]] && exit 0
  cat >/dev/null
  # No permissionDecision: fail-open must stay NEUTRAL so the native
  # plan-approval prompt still appears — "allow" would auto-approve the plan.
  printf '%s\n' '{"systemMessage":"⚠️ Codex adversarial plan review is DISABLED — jq is not installed on this machine. Install jq to restore the plan gate."}'
  exit 0
fi

input=$(cat)
session=$(printf '%s' "$input" | jq -r '.session_id // empty' 2>/dev/null | tr -cd 'A-Za-z0-9_.-')
[[ -n "$session" && "$session" != "." && "$session" != ".." ]] || session="nosession"

# State lives under ~/.claude/state, NOT ${TMPDIR:-/tmp}: a predictable
# world-writable tmp path lets any local user pre-create the dir/symlinks and
# redirect our writes (symlink-follow) or poison the round counter.
state_dir="$HOME/.claude/state/codex-plan-review"
state_file="$state_dir/${session}.json"

# ---- reset mode: a plan executed; clear the counter for the next planning effort ----
if [[ "$mode" == "reset" ]]; then
  rm -f "$state_file" 2>/dev/null
  exit 0
fi

# ---- review mode ----
plan=$(printf '%s' "$input" | jq -r '.tool_input.plan // empty' 2>/dev/null)
[[ -n "$plan" ]] || plan=$(printf '%s' "$input" | jq -r '.tool_input // empty' 2>/dev/null)
cwd=$(printf '%s' "$input" | jq -r '.cwd // empty' 2>/dev/null)
[[ -n "$cwd" ]] || cwd="${CLAUDE_PROJECT_DIR:-$PWD}"

# No plan text -> nothing to review; let it proceed normally.
[[ -n "$plan" ]] || exit 0

# Newest installed companion (survives plugin version bumps).
companion=$(ls -1 "$HOME"/.claude/plugins/cache/openai-codex/codex/*/scripts/codex-companion.mjs 2>/dev/null | sort -V | tail -1)
# Codex tooling missing -> fail open, but say so: a silent skip here would
# disable the gate on every plan while looking installed. No
# permissionDecision — neutral output keeps the native approval prompt.
if [[ -z "$companion" ]]; then
  jq -n '{systemMessage:"Codex plan review skipped — codex plugin not found (install codex@openai-codex to restore the plan gate)."}'
  exit 0
fi

# ---- per-session round counter (idle-resets after 10 min of no plan activity) ----
mkdir -p "$state_dir" && chmod 700 "$state_dir"
now=$(date +%s)
prev_count=0; prev_ts=0
if [[ -f "$state_file" ]]; then
  prev_count=$(jq -r '.count // 0' "$state_file" 2>/dev/null)
  prev_ts=$(jq -r '.ts // 0' "$state_file" 2>/dev/null)
fi
[[ "$prev_count" =~ ^[0-9]+$ ]] || prev_count=0
[[ "$prev_ts" =~ ^[0-9]+$ ]] || prev_ts=0
(( now - prev_ts > 600 )) && prev_count=0
round=$(( prev_count + 1 ))

# ---- adversarial review prompt ----
prompt="You are an adversarial reviewer of an IMPLEMENTATION PLAN (the code is NOT written yet).
Inspect the actual codebase in this repository (you have read-only access) and judge the plan
against reality. Challenge the chosen approach, design choices, tradeoffs, hidden assumptions,
missing edge cases, and the places it will fail under real-world conditions. Reference concrete
files/functions where possible. Do not be agreeable by default.

Respond with EXACTLY one verdict token on the FIRST line:
  CONSENSUS: <one-line reason>   -- the plan is sound and ready to execute as-is
  CONCERNS: <one-line summary>   -- the plan needs changes before execution
If CONCERNS, follow with a short bulleted list of specific, actionable issues.

--- PLAN UNDER REVIEW ---
$plan"

# ---- run Codex (blocking; internal cap below the hook timeout so we can fail open) ----
# coreutils timeout isn't everywhere (stock macOS): degrade to gtimeout, then
# to no internal cap — the hook-level timeout in settings.json still bounds us.
if command -v timeout >/dev/null 2>&1; then cap=(timeout 840)
elif command -v gtimeout >/dev/null 2>&1; then cap=(gtimeout 840)
else cap=(); fi
out=$("${cap[@]}" node "$companion" task --json "$prompt" --cwd "$cwd" 2>/dev/null)
status=$?
verdict=$(printf '%s' "$out" | jq -r '.rawOutput // empty' 2>/dev/null)

emit() { printf '%s\n' "$1"; exit 0; }

# Codex unavailable / timed out / non-zero exit / non-verdict error string -> fail open.
# No permissionDecision: neutral output preserves the native approval prompt;
# "allow" would auto-approve the plan the review never looked at.
first_line=$(printf '%s' "$verdict" | sed -n '1p')
if [[ $status -ne 0 || -z "$verdict" ]] || ! printf '%s' "$first_line" | grep -qiE '^[[:space:]]*(CONSENSUS|CONCERNS)\b'; then
  emit "$(jq -n '{systemMessage:"Codex adversarial plan review unavailable — proceeding without it."}')"
fi

# ---- CONSENSUS -> let the native plan-approval prompt happen; reset counter ----
if printf '%s' "$first_line" | grep -qiE '^[[:space:]]*CONSENSUS\b'; then
  rm -f "$state_file" 2>/dev/null
  emit "$(jq -n --arg fl "$first_line" '{systemMessage:("✅ Codex adversarial review concurs with the plan — " + $fl), hookSpecificOutput:{hookEventName:"PreToolUse", additionalContext:("Codex adversarial review reached CONSENSUS on this plan: " + $fl)}}')"
fi

# ---- CONCERNS: persist round, then auto-revise (1-2) or ask (3+) ----
printf '{"count":%s,"ts":%s}\n' "$round" "$now" > "$state_file"
reason="Codex adversarial plan review (round $round) did NOT reach consensus:

$verdict"

if (( round <= 2 )); then
  msg="$reason

Revise the plan to address these points, then call ExitPlanMode again. (Automatic revision round $round of 2 — after that I'll hand the decision to you.)"
  emit "$(jq -n --arg r "$msg" --arg n "$round" '{systemMessage:("⟳ Codex raised concerns (auto-revise round " + $n + "/2); Claude is revising the plan."), hookSpecificOutput:{hookEventName:"PreToolUse", permissionDecision:"deny", permissionDecisionReason:$r}}')"
else
  msg="$reason

Past the 2 automatic revision rounds. Approve to execute this plan as-is, or reject to send it back to Claude for another revision."
  emit "$(jq -n --arg r "$msg" '{systemMessage:"Codex still has concerns after 2 auto-revisions — your call: approve as-is or send back.", hookSpecificOutput:{hookEventName:"PreToolUse", permissionDecision:"ask", permissionDecisionReason:$r}}')"
fi
