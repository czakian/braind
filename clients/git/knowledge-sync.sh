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

# mcp <tool> <json-args> — POST to the daemon, echo the response, fail loudly.
# The daemon returns tool-level failures as HTTP 200 + result.isError (a plain
# `curl -f` sees only transport errors, so a reconcile failure would read as
# success and the caller would print an empty summary and move on). jq gives a
# clean check; without it we fall back to grep — isError/error are top-level
# keys and record text is escaped, so the patterns can't match content. The
# bearer goes through a 0600 --config file so it never lands in argv. The
# timeout is generous (a large export/import legitimately runs long); the short
# connect-timeout only makes a *dead* daemon fail fast instead of waiting it out.
mcp() { # mcp <tool> <json-args>
  local resp cfg rc=0 failed=0
  cfg="$(mktemp)"; chmod 600 "$cfg"
  printf 'header = "Authorization: Bearer %s"\n' "$TOKEN" >"$cfg"
  resp="$(curl -sS --connect-timeout 5 --max-time 600 --config "$cfg" -X POST "http://127.0.0.1:$PORT/mcp" \
    -H 'Content-Type: application/json' \
    -d "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{\"name\":\"$1\",\"arguments\":$2}}")" || rc=$?
  rm -f "$cfg"
  if [[ $rc -ne 0 ]]; then echo "knowledge-sync: daemon unreachable calling $1" >&2; return 1; fi
  if command -v jq >/dev/null 2>&1; then
    printf '%s' "$resp" | jq -e 'has("result") and (.result.isError | not)' >/dev/null 2>&1 || failed=1
  else
    printf '%s' "$resp" | grep -q '"result"' || failed=1
    if printf '%s' "$resp" | grep -q '"isError":true'; then failed=1; fi
    if printf '%s' "$resp" | grep -q '"error":'; then failed=1; fi
  fi
  if [[ $failed -ne 0 ]]; then echo "knowledge-sync: $1 failed: $resp" >&2; return 1; fi
  printf '%s' "$resp"
}

KNOWLEDGE="$(find_knowledge)"
cmd="${1:-}"

case "$cmd" in
  export)
    rc=0
    for dir in "$KNOWLEDGE"/brains/*/; do
      [[ -d "$dir" ]] || continue
      name="$(basename "$dir")"
      if out="$(mcp export_brain "{\"brain\":\"$name\",\"out\":\"$dir\",\"audience\":\"repo\",\"layout\":\"split\"}")"; then
        echo "exported $name: $(printf '%s' "$out" | jq -r '.result.content[0].text' 2>/dev/null | jq -rc '{records}' 2>/dev/null || true)"
      else
        rc=1  # mcp already named the failure on stderr — keep going, fail at the end
      fi
    done
    exit "$rc"
    ;;
  import)
    rc=0
    for dir in "$KNOWLEDGE"/brains/*/; do
      [[ -d "$dir/records" ]] || continue
      name="$(basename "$dir")"
      mcp create_brain "{\"name\":\"$name\",\"scope\":\"global\"}" >/dev/null 2>&1 || true
      if out="$(mcp import_brain "{\"brain\":\"$name\",\"path\":\"$dir\",\"mode\":\"reconcile\"}")"; then
        echo "reconciled $name: $(printf '%s' "$out" | jq -r '.result.content[0].text' 2>/dev/null | jq -rc '{added,updated}' 2>/dev/null || true)"
      else
        rc=1  # one brain's error must not silently skip the rest — report all, fail at the end
      fi
    done
    exit "$rc"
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
