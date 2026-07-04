#!/usr/bin/env bash
# knowledge-sync — move knowledge between the braind daemon and the checked-in
# braind-knowledge repo (the knowledge).
#
#   knowledge-sync export          daemon -> worktree, every tracked brain
#   knowledge-sync import          worktree -> daemon, mode=reconcile
#   knowledge-sync add <brain>     start tracking a daemon brain in the knowledge
#
# Tracked set = the directories under <knowledge>/brains/. Exports use
# audience=repo (privacy filter) + layout=split (git-native per-record
# files). Imports use reconcile: the checked-in file is authoritative for
# records it contains — a human's git conflict resolution stands — while
# local not-yet-shared records survive.
set -euo pipefail

PORT="${BRAIND_PORT:-27246}"
TOKEN="$(cat "${BRAIND_HOME:-$HOME/.braind}/token")"

# Locate the knowledge: explicit env, the braind-knowledge submodule relative to
# this repo, or the knowledge repo itself as cwd.
find_knowledge() {
  if [[ -n "${KNOWLEDGE_ROOT:-}" ]]; then echo "$KNOWLEDGE_ROOT"; return; fi
  local d="$PWD"
  while [[ -n "$d" && "$d" != "/" ]]; do
    if [[ -d "$d/braind-knowledge/brains" ]]; then echo "$d/braind-knowledge"; return; fi
    if [[ -d "$d/brains" && -f "$d/README.md" ]] && grep -q "braind-knowledge" "$d/README.md" 2>/dev/null; then
      echo "$d"; return
    fi
    d="$(dirname "$d")"
  done
  echo "knowledge-sync: no braind-knowledge checkout found (set KNOWLEDGE_ROOT)" >&2
  exit 1
}

mcp() { # mcp <tool> <json-args>
  curl -sf -X POST "http://127.0.0.1:$PORT/mcp" \
    -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' \
    -d "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{\"name\":\"$1\",\"arguments\":$2}}"
}

KNOWLEDGE="$(find_knowledge)"
cmd="${1:-}"

case "$cmd" in
  export)
    for dir in "$KNOWLEDGE"/brains/*/; do
      [[ -d "$dir" ]] || continue
      name="$(basename "$dir")"
      out="$(mcp export_brain "{\"brain\":\"$name\",\"out\":\"$dir\",\"audience\":\"repo\",\"layout\":\"split\"}")"
      echo "exported $name: $(printf '%s' "$out" | grep -o '"records":[0-9]*' || true)"
    done
    ;;
  import)
    for dir in "$KNOWLEDGE"/brains/*/; do
      [[ -d "$dir/records" ]] || continue
      name="$(basename "$dir")"
      mcp create_brain "{\"name\":\"$name\",\"scope\":\"global\"}" >/dev/null 2>&1 || true
      out="$(mcp import_brain "{\"brain\":\"$name\",\"path\":\"$dir\",\"mode\":\"reconcile\"}")"
      echo "reconciled $name: $(printf '%s' "$out" | grep -o '"added":[0-9]*,"updated":[0-9]*' || true)"
    done
    ;;
  add)
    name="${2:?usage: knowledge-sync add <brain>}"
    mkdir -p "$KNOWLEDGE/brains/$name"
    mcp export_brain "{\"brain\":\"$name\",\"out\":\"$KNOWLEDGE/brains/$name\",\"audience\":\"repo\",\"layout\":\"split\"}" >/dev/null
    echo "tracking $name in $KNOWLEDGE/brains/$name — review, commit, and PR it"
    ;;
  *)
    echo "usage: knowledge-sync export|import|add <brain>" >&2
    exit 2
    ;;
esac
