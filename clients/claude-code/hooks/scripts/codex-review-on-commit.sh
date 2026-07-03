#!/bin/bash
# PostToolUse(Bash) hook — runs a Codex review of the commit that was just made.
#
# Wired in ~/.claude/settings.json as async + asyncRewake with if:"Bash(git commit*)".
# It runs in the background (does not block the session); when the review finishes it
# writes the findings to stderr and exits 2, which wakes Claude with the results.
#
# Exit 0 (silent, no wake) on any "nothing to review" / not-ready / error condition so
# that ordinary commits never spam the session.

input=$(cat)

# Directory the commit ran in (same field the codex plugin's own hooks read).
cwd=$(printf '%s' "$input" | jq -r '.cwd // empty' 2>/dev/null)
[[ -z "$cwd" ]] && cwd="${CLAUDE_PROJECT_DIR:-$PWD}"
cd "$cwd" 2>/dev/null || exit 0

# Must be inside a git repo.
git rev-parse --git-dir >/dev/null 2>&1 || exit 0

# Need a parent commit to diff against — skip the very first (root) commit.
git rev-parse --verify -q HEAD~1 >/dev/null 2>&1 || exit 0

# Only review a *fresh* HEAD. Guards against `git commit` invocations that did not
# actually create a commit (e.g. nothing staged), where HEAD never moved and we would
# otherwise re-review the previous commit.
committed_at=$(git log -1 --format=%ct HEAD 2>/dev/null)
[[ -n "$committed_at" ]] || exit 0
now=$(date +%s)
(( now - committed_at <= 300 )) || exit 0

# Resolve the newest installed codex-companion.mjs so a plugin version bump (the path
# contains the version, e.g. .../codex/1.0.4/...) does not silently break the hook.
companion=$(ls -1 "$HOME"/.claude/plugins/cache/openai-codex/codex/*/scripts/codex-companion.mjs 2>/dev/null | sort -V | tail -1)
[[ -n "$companion" ]] || exit 0

# Review exactly the new commit's changes: HEAD~1 -> HEAD. Blocks within this background
# hook until Codex returns (the timeout is enforced by the hook config in settings.json).
review=$(node "$companion" review --base HEAD~1 --cwd "$cwd" 2>&1)
status=$?

# On failure or empty output, stay silent rather than waking the session with noise.
[[ $status -eq 0 && -n "$review" ]] || exit 0

sha=$(git rev-parse --short HEAD 2>/dev/null)
subject=$(git log -1 --format=%s HEAD 2>/dev/null)

# stderr + exit 2 -> Claude is woken (asyncRewake) with the review appended after the
# configured rewakeMessage prefix.
printf 'Codex review of commit %s — "%s":\n\n%s\n' "$sha" "$subject" "$review" >&2
exit 2
