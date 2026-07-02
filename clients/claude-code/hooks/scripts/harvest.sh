#!/usr/bin/env bash
# harvest.sh — enqueue a braind harvest request on Stop or PreCompact.
# Usage: harvest.sh <trigger>   where trigger = Stop | PreCompact
#
# SAFETY CONTRACT: a broken daemon must never break the user's session.
# No set -euo pipefail here — hook scripts must always exit 0.
# Every fallible operation uses "|| true"; the EXIT trap guarantees exit 0.
#
# File contract: one JSON object per file, .json suffix, writer-atomic (mktemp+mv).
# The daemon-side consumer scans $BRAIND_HOME/state/harvest/pending/ for .json files;
# creating and consuming are fully decoupled.  If the daemon is down, files accumulate
# and are processed on next start (or picked up by the nightly dream cycle, §12.6).

trap 'exit 0' EXIT

TRIGGER="${1:-Stop}"
BRAIND_HOME="${BRAIND_HOME:-${HOME}/.braind}"
PENDING_DIR="${BRAIND_HOME}/state/harvest/pending"

# Read hook stdin (JSON: session_id, cwd, hook_event_name, …)
INPUT=$(cat 2>/dev/null || true)

SESSION_ID=$(printf '%s' "$INPUT" | python3 -c "
import sys, json
try:
    d = json.load(sys.stdin)
    print(d.get('session_id', ''))
except Exception:
    print('')
" 2>/dev/null || true)

CWD=$(printf '%s' "$INPUT" | python3 -c "
import sys, json
try:
    d = json.load(sys.stdin)
    print(d.get('cwd', ''))
except Exception:
    print('')
" 2>/dev/null || true)

TS=$(date -u +"%Y-%m-%dT%H:%M:%SZ" 2>/dev/null || true)

# Best-effort transcript path: scan known Claude Code project dirs for a file
# named after the session_id.  Leave empty if not found — the daemon can scan
# ~/.claude/projects/ itself (see dream cycle config, §12.6).
TRANSCRIPT_PATH=""
if [[ -n "$SESSION_ID" && -d "${HOME}/.claude/projects" ]]; then
    TRANSCRIPT_PATH=$(find "${HOME}/.claude/projects" -name "*${SESSION_ID}*" -type f \
        2>/dev/null | head -1 || true)
fi

# Create the pending directory (idempotent)
mkdir -p "${PENDING_DIR}" 2>/dev/null || true

# Write the harvest file atomically: mktemp in the same directory, then mv.
# Same-filesystem mv is atomic on POSIX; mktemp + mv is the writer contract.
TMPFILE=$(mktemp "${PENDING_DIR}/.harvest-XXXXXXXXXX.json.tmp" 2>/dev/null) || exit 0

python3 -c "
import json, sys
a = sys.argv
print(json.dumps({
    'session_id':      a[1],
    'transcript_path': a[2],
    'trigger':         a[3],
    'ts':              a[4],
    'cwd':             a[5],
}))
" "$SESSION_ID" "$TRANSCRIPT_PATH" "$TRIGGER" "$TS" "$CWD" \
    > "$TMPFILE" 2>/dev/null || { rm -f "$TMPFILE"; exit 0; }

# mv is atomic; the daemon never sees a partial file
FINAL="${PENDING_DIR}/harvest-$$-$(date -u +%Y%m%d%H%M%S).json"
mv "${TMPFILE}" "${FINAL}" 2>/dev/null || { rm -f "${TMPFILE}"; exit 0; }
