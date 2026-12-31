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

# ...and only a HEAD we have not already reviewed: a failed `git commit` inside the
# 5-min window (pre-commit hook rejection, empty message) leaves HEAD on the same
# fresh sha, and the time check alone would re-review it. Persist the last-reviewed
# sha per repo (shas collide across repos only by content-address miracle, but two
# repos alternating within the window must not evict each other's marker).
head_sha=$(git rev-parse HEAD 2>/dev/null)
[[ -n "$head_sha" ]] || exit 0
state_dir="$HOME/.claude/state"
mkdir -p "$state_dir" 2>/dev/null || exit 0
repo_key=$(git rev-parse --show-toplevel 2>/dev/null | sha256sum 2>/dev/null | awk '{print substr($1,1,16)}')
[[ -n "$repo_key" ]] || repo_key=$(git rev-parse --show-toplevel 2>/dev/null | cksum | awk '{print $1}')
state_file="$state_dir/codex-review-last-sha.${repo_key:-norepo}"
lock_file="$state_file.inflight"
[[ "$(cat "$state_file" 2>/dev/null)" == "$head_sha" ]] && exit 0
[[ "$(cat "$lock_file" 2>/dev/null)" == "$head_sha" ]] && exit 0

# Resolve the newest installed codex-companion.mjs so a plugin version bump (the path
# contains the version, e.g. .../codex/1.0.4/...) does not silently break the hook.
companion=$(ls -1 "$HOME"/.claude/plugins/cache/openai-codex/codex/*/scripts/codex-companion.mjs 2>/dev/null | sort -V | tail -1)
[[ -n "$companion" ]] || exit 0

# Guard concurrent runs on the same HEAD with an inflight marker that clears on
# exit; only persist `$state_file` once Codex actually completes so a transient
# failure does not permanently suppress review of the commit.
printf '%s\n' "$head_sha" > "$lock_file" 2>/dev/null || exit 0
trap 'rm -f "$lock_file" 2>/dev/null' EXIT

# Review exactly the new commit's changes: HEAD~1 -> HEAD. Blocks within this background
# hook until Codex returns (the timeout is enforced by the hook config in settings.json).
review=$(node "$companion" review --base HEAD~1 --cwd "$cwd" 2>&1)
status=$?

# On failure or empty output, leave `$state_file` unset and stay silent rather than
# waking the session with noise.
[[ $status -eq 0 && -n "$review" ]] || exit 0
printf '%s\n' "$head_sha" > "$state_file" 2>/dev/null || true

sha=$(git rev-parse --short HEAD 2>/dev/null)
subject=$(git log -1 --format=%s HEAD 2>/dev/null)

# stderr + exit 2 -> Claude is woken (asyncRewake) with the review appended after the
# configured rewakeMessage prefix.
printf 'Codex review of commit %s — "%s":\n\n%s\n' "$sha" "$subject" "$review" >&2
exit 2
