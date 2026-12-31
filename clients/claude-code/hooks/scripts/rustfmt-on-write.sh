#!/bin/bash
# PostToolUse(Edit|Write) — rustfmt a .rs file the moment Claude Code writes it,
# so the braind repo stays rustfmt-clean without anyone remembering `cargo fmt`.
# Wired as a PROJECT hook in .claude/settings.json (repo-scoped: it never touches
# .rs files in other repos). Silent no-op on anything that isn't an existing .rs
# file, or when rustfmt/jq are unavailable — a formatter must never block a write.
# Deliberately no -e: an unexpected command failure must degrade to "skip this
# write", never to a nonzero hook exit that blocks the tool action.
set -uo pipefail

if command -v timeout >/dev/null 2>&1; then
  input="$(timeout 3 cat 2>/dev/null)" || exit 0
else
  input="$(cat)"
fi

command -v jq >/dev/null 2>&1 || exit 0
path="$(printf '%s' "$input" | jq -r '.tool_input.file_path // empty' 2>/dev/null)" || exit 0

# Only real .rs files under this repo; leave everything else alone.
[[ -n "$path" && "$path" == *.rs && -f "$path" ]] || exit 0
command -v rustfmt >/dev/null 2>&1 || exit 0

# Enforce the repo-scoped claim: resolve the file and the project root and format
# ONLY when the file actually lives inside this project — never an absolute path
# in another repo, nor a `../` escape out of the checkout. Missing project root
# or an unresolvable path → skip (a formatter must never touch the wrong file).
root="${CLAUDE_PROJECT_DIR:-}"
[[ -n "$root" ]] || exit 0
command -v python3 >/dev/null 2>&1 || exit 0
# Portable path resolution: GNU `realpath -e/--` is absent on stock macOS/BSD,
# where these hooks also run. python3's os.path.realpath resolves symlinks and
# `..` identically everywhere.
resolve() { python3 -c 'import os,sys; print(os.path.realpath(sys.argv[1]))' "$1" 2>/dev/null; }
canon="$(resolve "$path")"
canon_root="$(resolve "$root")"
[[ -n "$canon" && -n "$canon_root" ]] || exit 0
case "$canon/" in
  "$canon_root"/*) ;; # inside the project → format
  *) exit 0 ;;        # outside → leave it alone
esac

# Match the workspace edition; failure (e.g. a mid-edit unparseable file) is
# ignored so a transient syntax error never blocks the edit loop.
if command -v timeout >/dev/null 2>&1; then
  timeout 5 rustfmt --edition 2021 -- "$canon" >/dev/null 2>&1 || true
else
  rustfmt --edition 2021 -- "$canon" >/dev/null 2>&1 || true
fi
exit 0
