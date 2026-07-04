#!/usr/bin/env bash
# knowledge-curate — run one maintenance task over every knowledge brain with Claude
# as the judge, then open a PR with whatever changed.
#
#   knowledge-curate [task]     task: synthesize (default) | dedupe | prune
#
# Division of labor per DESIGN §12.1: braind computes candidates
# (mechanics); the headless Claude runner judges and applies (judgment);
# this script moves the result into a reviewable PR (the share gate).
# Runs are safe to repeat — apply is journaled with actor.job set, and the
# PR diff is the audit surface.
set -euo pipefail

task="${1:-synthesize}"
case "$task" in synthesize|dedupe|prune) ;; *) echo "unknown task: $task" >&2; exit 2 ;; esac

KNOWLEDGE="${KNOWLEDGE_ROOT:-$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)/braind-knowledge}"
[[ -d "$KNOWLEDGE/brains" ]] || { echo "no knowledge repo at $KNOWLEDGE" >&2; exit 1; }
command -v claude >/dev/null || { echo "claude CLI required" >&2; exit 1; }
command -v gh >/dev/null || { echo "gh CLI required" >&2; exit 1; }

brains=()
for dir in "$KNOWLEDGE"/brains/*/; do [[ -d "$dir" ]] && brains+=("$(basename "$dir")"); done
[[ ${#brains[@]} -gt 0 ]] || { echo "knowledge is empty — nothing to curate"; exit 0; }

for name in "${brains[@]}"; do
  echo "curating $name ($task)…"
  claude -p "You are the braind curation runner for the knowledge brain \"$name\".
Use the brains MCP tools. Protocol:
1. Call maintenance {brain: \"$name\", op: \"candidates\", task: \"$task\"}.
2. Judge each candidate on its merits — read the records involved via expand
   before deciding. Reject candidates you cannot verify from record content.
3. Commit your verdicts with maintenance {brain: \"$name\", op: \"apply\",
   task: \"$task\", payload: <verdict batch per the candidates response>}.
4. Report one line per verdict: what you did and why. If there are no
   candidates, say so and stop — do not invent work." \
    --permission-mode dontAsk --allowed-tools "mcp__brains__*" \
    || echo "runner failed for $name — continuing" >&2
done

# Export the curated state and PR the diff, if any.
knowledge-sync export
cd "$KNOWLEDGE"
if git diff --quiet && [ -z "$(git status --porcelain brains/)" ]; then
  echo "curation produced no changes"
  exit 0
fi
branch="curate/$task-$(date +%Y%m%d-%H%M)"
git checkout -qb "$branch"
git add brains/
git commit -qm "curate: $task pass over ${brains[*]}" \
  -m "Automated flywheel run; Claude judged, this PR is the review gate."
git push -qu origin "$branch"
gh pr create --fill --title "curate: $task pass" \
  --body "Automated \`$task\` curation over: ${brains[*]}. Judged by the local Claude runner; records changed are the whole diff. Review = the knowledge's quality gate." || true
git checkout -q main
echo "curation PR opened from $branch"
