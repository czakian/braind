#!/bin/bash
# PostToolUse(Edit|Write) — rustfmt a .rs file the moment Claude Code writes it,
# so the braind repo stays rustfmt-clean without anyone remembering `cargo fmt`.
# Wired as a PROJECT hook in .claude/settings.json (repo-scoped: it never touches
# .rs files in other repos). Silent no-op on anything that isn't an existing .rs
# file, or when rustfmt/jq are unavailable — a formatter must never block a write.
set -euo pipefail

input="$(cat)"

command -v jq >/dev/null 2>&1 || exit 0
path="$(printf '%s' "$input" | jq -r '.tool_input.file_path // empty' 2>/dev/null)"

# Only real .rs files under this repo; leave everything else alone.
[[ -n "$path" && "$path" == *.rs && -f "$path" ]] || exit 0
command -v rustfmt >/dev/null 2>&1 || exit 0

# Match the workspace edition; failure (e.g. a mid-edit unparseable file) is
# ignored so a transient syntax error never blocks the edit loop.
rustfmt --edition 2021 "$path" >/dev/null 2>&1 || true
exit 0
