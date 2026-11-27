#!/bin/bash
# PostToolUse(write_file|edit_file) — rustfmt a .rs file the moment Muse
# writes it, so the braind repo stays rustfmt-clean without anyone
# remembering `cargo fmt`. Muse hook payload (verified against this
# Muse build): {cwd, tool_name, tool_input: {path, content}, ...} on
# stdin; tool names are the bare verb (write_file, edit_file).
# Wired per project in .muse/settings.json or ~/.config/muse/settings.json
# (see hooks/hooks.json for the snippet), and installed only behind the
# installer's separate --rustfmt-hook opt-in. Repo-scoped by the
# containment check below: it never touches .rs files outside the
# payload's project root. Relative paths resolve against the PAYLOAD
# cwd (the project root Muse reports), never against this hook's own
# process cwd. Silent no-op on anything that isn't an existing .rs
# file inside the project, or when rustfmt/jq are unavailable — a
# formatter must never block a write. All IO is timeout-bounded (74cd)
# so a stalled pipe or a hung rustfmt cannot stall the edit loop.
# Deliberately no -e: an unexpected command failure must degrade to "skip
# this write", never to a nonzero hook exit that blocks the tool action.
set -uo pipefail

command -v timeout >/dev/null 2>&1 || exit 0
input="$(timeout 3 cat 2>/dev/null)" || exit 0

command -v jq >/dev/null 2>&1 || exit 0
path="$(printf '%s' "$input" | timeout 3 jq -r '.tool_input.path // .tool_input.file_path // empty | if type=="string" then . else empty end' 2>/dev/null)" || exit 0

# Only real .rs files; leave everything else alone.
[[ -n "$path" && "$path" == *.rs ]] || exit 0
command -v rustfmt >/dev/null 2>&1 || exit 0

# Enforce the repo-scoped claim: the payload's cwd is the project root.
# Resolve the file and the root (relative file paths are anchored at
# the root) and format ONLY when the resolved file actually lives
# inside this project — never an absolute path in another repo, a `../`
# escape out of the checkout, or a symlink whose target leaves it.
root="$(printf '%s' "$input" | timeout 3 jq -r '.cwd // empty | if type=="string" then . else empty end' 2>/dev/null)"
[[ -n "$root" ]] || exit 0
case "$path" in
  /*) ;;
  *) path="$root/$path" ;;
esac
[[ -f "$path" ]] || exit 0
command -v python3 >/dev/null 2>&1 || exit 0
# Portable path resolution: GNU `realpath -e/--` is absent on stock macOS/BSD.
canon="$(timeout 3 python3 -c 'import os,sys
canon=os.path.realpath(sys.argv[1]); root=os.path.realpath(sys.argv[2])
print(canon if canon.startswith(root + os.sep) else "")' "$path" "$root" 2>/dev/null)" || exit 0
[[ -n "$canon" ]] || exit 0

# Match the workspace edition; failure (e.g. a mid-edit unparseable file) is
# ignored so a transient syntax error never blocks the edit loop. Format the
# resolved path itself, behind `--` so a leading dash is never a flag.
timeout 5 rustfmt --edition 2021 -- "$canon" >/dev/null 2>&1 || true
exit 0
