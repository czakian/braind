#!/bin/bash
# PostToolUse(write_file|edit_file) — rustfmt a .rs file the moment Muse
# writes it, so the braind repo stays rustfmt-clean without anyone
# remembering `cargo fmt`. Muse hook payload (verified against this
# Muse build): {cwd, tool_name, tool_input: {path, content}, ...} on
# stdin; tool names are the bare verb (write_file, edit_file).
# Wired per project in .muse/settings.json or ~/.config/muse/settings.json
# (see hooks/hooks.json for the snippet); repo-scoped by the cwd check
# below: it never touches .rs files in other repos. Silent no-op on
# anything that isn't an existing .rs file, or when rustfmt/jq are
# unavailable — a formatter must never block a write.
# Deliberately no -e: an unexpected command failure must degrade to "skip
# this write", never to a nonzero hook exit that blocks the tool action.
set -uo pipefail

input="$(cat)"

command -v jq >/dev/null 2>&1 || exit 0
path="$(printf '%s' "$input" | jq -r '.tool_input.path // .tool_input.file_path // empty' 2>/dev/null)" || exit 0

# Only real .rs files; leave everything else alone.
[[ -n "$path" && "$path" == *.rs && -f "$path" ]] || exit 0
command -v rustfmt >/dev/null 2>&1 || exit 0

# Enforce the repo-scoped claim: the hook's cwd is the project root.
# Resolve the file and the root and format ONLY when the file actually
# lives inside this project — never an absolute path in another repo,
# nor a `../` escape out of the checkout.
root="$(printf '%s' "$input" | jq -r '.cwd // empty' 2>/dev/null)"
[[ -n "$root" ]] || exit 0
command -v python3 >/dev/null 2>&1 || exit 0
# Portable path resolution: GNU `realpath -e/--` is absent on stock macOS/BSD.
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
rustfmt --edition 2021 "$path" >/dev/null 2>&1 || true
exit 0
