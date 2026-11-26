#!/usr/bin/env bash
# Link the canonical agent-review skill, its reviewer aliases (codex-review,
# claude-review, gemini-review, muse-review) and their runner into ~/.agents
# and every installed harness.
# Run by the root install.sh with --agents, or on its own. Idempotent.
#
#   clients/review/install.sh [--prefix <dir>] [--dry-run]
#
#   ~/.agents/review              -> this directory (runner, reviewers.toml, reviewer-prompt.md)
#   ~/.agents/skills/<skill>      -> skills/<skill>
#   <harness skill dir>/<skill>   -> ~/.agents/skills/<skill>, for each harness present:
#       Claude Code ~/.claude/skills   Codex ~/.codex/skills   agy ~/.gemini/config/skills
#   Muse needs no harness-dir link: it reads ~/.agents/skills directly as
#   user skills, so the hub link above is its install.
#   <prefix>/bin/agent-review     -> ~/.agents/review/agent-review   (prefix default ~/.local)
#
# Only symlinks are replaced; an existing file or directory at a link path
# is refused, never overwritten. The procedures the skills fetch are seeded
# separately: ./install.sh --seed (seeds/review -> skills/review).
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PREFIX="$HOME/.local" DRY=0
while [ $# -gt 0 ]; do
  case "$1" in
    --prefix) PREFIX="$2"; shift 2 ;;
    --dry-run) DRY=1; shift ;;
    -h|--help) sed -n '2,17p' "$0"; exit 0 ;;
    *) echo "review install: unknown option $1" >&2; exit 2 ;;
  esac
done

AGENTS="$HOME/.agents"
SKILLS=(agent-review codex-review claude-review gemini-review muse-review)
RETIRED=(argon-review)
# harness home : skill directory inside it
HARNESSES=("$HOME/.claude:$HOME/.claude/skills" "$HOME/.codex:$HOME/.codex/skills"
           "$HOME/.gemini:$HOME/.gemini/config/skills")

say() { printf '\033[1m[review install]\033[0m %s\n' "$*"; }
FAILED=0
link() {  # link <target> <path>
  local target="$1" path="$2"
  if [ -e "$path" ] && [ ! -L "$path" ]; then
    echo "review install: $path exists and is not a symlink; move it aside and rerun" >&2
    FAILED=1; return
  fi
  if [ -L "$path" ] && [ "$(readlink "$path")" = "$target" ]; then return; fi
  if [ "$DRY" = 1 ]; then echo "  would link $path -> $target"; return; fi
  mkdir -p "$(dirname "$path")"
  ln -sfn "$target" "$path"
  say "linked $path -> $target"
}
unlink_retired() {  # unlink_retired <path>
  local path="$1"
  [ -L "$path" ] || return 0
  if [ "$DRY" = 1 ]; then echo "  would remove retired link $path"; return; fi
  rm -f "$path"
  say "removed retired link $path"
}

link "$ROOT" "$AGENTS/review"
for s in "${RETIRED[@]}"; do
  for h in "${HARNESSES[@]}"; do
    dir="${h#*:}"
    unlink_retired "$dir/$s"
  done
  unlink_retired "$AGENTS/skills/$s"
done
for s in "${SKILLS[@]}"; do
  link "$ROOT/skills/$s" "$AGENTS/skills/$s"
  for h in "${HARNESSES[@]}"; do
    home="${h%%:*}" dir="${h#*:}"
    [ -d "$home" ] || continue   # that harness is not installed here
    link "$AGENTS/skills/$s" "$dir/$s"
  done
done
link "$AGENTS/review/agent-review" "$PREFIX/bin/agent-review"

[ "$FAILED" = 0 ] || exit 1
[ "$DRY" = 1 ] || say "done; check with: agent-review config"
