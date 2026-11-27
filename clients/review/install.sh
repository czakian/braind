#!/usr/bin/env bash
# Link the canonical agent-review skill, its reviewer aliases (codex-review,
# claude-review, gemini-review, muse-review) and their runner into ~/.agents
# and every installed harness.
# Run by the root install.sh with --agents, or on its own. Idempotent.
#
#   clients/review/install.sh [--prefix <dir>] [--dry-run]
#                             [--harnesses <claude,codex,agy>|--print-harnesses]
#
# A harness counts as present only on evidence the global-AGENTS installer
# cannot create: its skill directory already exists, or its home holds
# files beyond the AGENTS.md/CLAUDE.md links that installer manages.
# --print-harnesses prints that determination (comma list, possibly
# empty) and exits; the root installer takes it BEFORE running the
# AGENTS step and passes it back via --harnesses, so the preview and the
# real run always target the same set.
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

# HOME is validated before it seeds any default or derived path: an
# empty HOME would otherwise turn $HOME/.agents into /.agents.
[ -n "${HOME:-}" ] || { echo "review install: HOME is empty or unset" >&2; exit 2; }

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PREFIX="$HOME/.local" DRY=0 PRINT_HARNESSES=0 HARNESSES_SET=0 HARNESSES_CSV=
while [ $# -gt 0 ]; do
  case "$1" in
    --prefix) [ $# -ge 2 ] || { echo "review install: --prefix needs a dir" >&2; exit 2; }
              PREFIX="$2"; shift 2 ;;
    --harnesses) [ $# -ge 2 ] || { echo "review install: --harnesses needs a list (possibly empty)" >&2; exit 2; }
              HARNESSES_SET=1; HARNESSES_CSV="$2"; shift 2 ;;
    --print-harnesses) PRINT_HARNESSES=1; shift ;;
    --dry-run) DRY=1; shift ;;
    -h|--help) sed -n '2,28p' "$0"; exit 0 ;;
    *) echo "review install: unknown option $1" >&2; exit 2 ;;
  esac
done

AGENTS="$HOME/.agents"
SKILLS=(agent-review codex-review claude-review gemini-review muse-review)
RETIRED=(argon-review)
# name : harness home : skill directory inside it
HARNESSES=("claude:$HOME/.claude:$HOME/.claude/skills" "codex:$HOME/.codex:$HOME/.codex/skills"
           "agy:$HOME/.gemini:$HOME/.gemini/config/skills")

# Entries the global-AGENTS installer (clients/agents) may create in a
# harness home; anything else is evidence the harness itself lives there.
agents_managed_name() {  # <harness> <entry basename>
  case "$2" in .braind-link-*|.braind-rollback-*) return 0 ;; esac
  case "$1:$2" in
    claude:CLAUDE.md|claude:CLAUDE.md.bak-braind|claude:skills) return 0 ;;
    codex:AGENTS.md|codex:AGENTS.md.bak-braind|codex:skills) return 0 ;;
    *) return 1 ;;
  esac
}
harness_present() {  # <name> <home> <skill dir>
  local name="$1" home="$2" dir="$3" entry base
  [ -d "$dir" ] && return 0   # the AGENTS installer never creates skills/
  [ -d "$home" ] || return 1
  if [ "$name" = agy ]; then
    # agy's agents-managed file sits one level down, in ~/.gemini/config.
    while IFS= read -r entry; do
      [ -n "$entry" ] || continue
      [ "${entry##*/}" = config ] && [ -d "$entry" ] || return 0
    done <<EOF
$(find "$home" -mindepth 1 -maxdepth 1 -print 2>/dev/null)
EOF
    [ -d "$home/config" ] || return 1
    while IFS= read -r entry; do
      [ -n "$entry" ] || continue
      base="${entry##*/}"
      case "$base" in AGENTS.md|AGENTS.md.bak-braind|skills|.braind-link-*|.braind-rollback-*) ;;
        *) return 0 ;; esac
    done <<EOF
$(find "$home/config" -mindepth 1 -maxdepth 1 -print 2>/dev/null)
EOF
    return 1
  fi
  while IFS= read -r entry; do
    [ -n "$entry" ] || continue
    agents_managed_name "$name" "${entry##*/}" || return 0
  done <<EOF
$(find "$home" -mindepth 1 -maxdepth 1 -print 2>/dev/null)
EOF
  return 1
}
detect_harnesses() {
  local h rest out=
  for h in "${HARNESSES[@]}"; do
    rest="${h#*:}"
    if harness_present "${h%%:*}" "${rest%%:*}" "${rest#*:}"; then
      out="${out:+$out,}${h%%:*}"
    fi
  done
  printf '%s\n' "$out"
}
say() { printf '\033[1m[review install]\033[0m %s\n' "$*"; }
FAILED=0
# Serialize with the global-AGENTS installer on the same non-truncating
# lock: an flock of the ~/.agents directory descriptor itself (shared
# for a preview or harness discovery, exclusive for a real run). The
# lock is taken BEFORE harness discovery, so discovery — standalone
# or via --print-harnesses for the root installer's snapshot — can
# never observe another publisher's transient entries (a rollback
# replica in a harness home) and select a harness from them. The
# root installer holds the exclusive lock across both AGENTS
# publication and this script and says so via BRAIND_AGENTS_LOCK_HELD,
# so overlapping root --agents runs never mix one checkout's
# instructions with another's reviewer links.
lock_fd9() {  # lock_fd9 <ex|sh>: flock the already-open fd 9 in that mode
  if [ "$1" = sh ]; then
    if command -v flock >/dev/null 2>&1 && flock -s 9; then return 0; fi
    python3 -c 'import fcntl; fcntl.flock(9, fcntl.LOCK_SH)' 9>&9 2>/dev/null
  else
    if command -v flock >/dev/null 2>&1 && flock 9; then return 0; fi
    python3 -c 'import fcntl; fcntl.flock(9, fcntl.LOCK_EX)' 9>&9 2>/dev/null
  fi
}
fd9_is_dir() {  # fd9_is_dir <dir>: fd 9 is open on exactly that directory
  if command -v python3 >/dev/null 2>&1; then
    python3 -c 'import os, stat, sys
try: a = os.fstat(9)
except OSError: sys.exit(1)
try: b = os.stat(sys.argv[1])
except OSError: sys.exit(1)
sys.exit(0 if stat.S_ISDIR(a.st_mode) and (a.st_dev, a.st_ino) == (b.st_dev, b.st_ino) else 1)' "$1" 2>/dev/null
    return $?
  fi
  [ -d /proc/self/fd/9 ] && [ /proc/self/fd/9 -ef "$1" ]
}
# The inherited claim is believed only with proof: fd 9 must be open
# on the intended directory itself, and the exclusive lock is then
# (re)acquired on that descriptor — a no-op for the root installer's
# genuinely held lock (same open file description), an upgrade or a
# wait otherwise. Exclusive even for a preview or discovery: a shared
# flock on an inherited descriptor could DOWNGRADE an ancestor's
# exclusive lock. A stale flag with fd 9 closed, or open on another
# directory, falls through to ordinary acquisition below.
inherited_lock_ok() {
  [ "${BRAIND_AGENTS_LOCK_HELD:-}" = 1 ] || return 1
  fd9_is_dir "$AGENTS" || return 1
  lock_fd9 ex
}
acquire_agents_lock() {
  if inherited_lock_ok; then return 0; fi
  if [ "$DRY" = 0 ] && [ "$PRINT_HARNESSES" = 0 ]; then
    mkdir -p "$AGENTS" || { echo "review install: cannot create $AGENTS for the install lock" >&2; exit 1; }
  fi
  if [ ! -e "$AGENTS" ] && [ ! -L "$AGENTS" ]; then return 0; fi
  exec 9<"$AGENTS" || { echo "review install: cannot open $AGENTS for the install lock" >&2; exit 1; }
  if [ "$DRY" = 1 ] || [ "$PRINT_HARNESSES" = 1 ]; then
    lock_fd9 sh \
      || { echo "review install: cannot take the shared install lock on $AGENTS (need flock or python3 fcntl)" >&2; exit 1; }
  else
    lock_fd9 ex \
      || { echo "review install: cannot take the install lock on $AGENTS (need flock or python3 fcntl)" >&2; exit 1; }
  fi
}
acquire_agents_lock

# Discovery and target selection happen only now, under the lock and
# before this run creates any harness entry.
if [ "$PRINT_HARNESSES" = 1 ]; then detect_harnesses; exit 0; fi
if [ "$HARNESSES_SET" = 1 ]; then
  TARGETS=",$HARNESSES_CSV,"
  check_csv="${HARNESSES_CSV//claude/}"; check_csv="${check_csv//codex/}"; check_csv="${check_csv//agy/}"
  case "$check_csv" in *[!,]*) echo "review install: --harnesses must be a comma list of claude,codex,agy" >&2; exit 2 ;; esac
else
  TARGETS=",$(detect_harnesses),"
fi
harness_selected() { case "$TARGETS" in *",$1,"*) return 0 ;; *) return 1 ;; esac; }
check_parent_chain() {  # every existing ancestor of $1 must be a directory
  local dir="$1"
  while :; do
    if [ -e "$dir" ] || [ -L "$dir" ]; then
      if [ -d "$dir" ]; then return 0; fi
      echo "review install: $dir (a parent of a destination) exists and is not a directory" >&2
      return 1
    fi
    case "$dir" in /) return 0 ;; esac
    dir="$(dirname "$dir")"
  done
}
link() {  # link <target> <path>
  local target="$1" path="$2"
  # Parents are validated in preview too: a dry run is the root
  # installer's preflight, so an obstructed parent must fail HERE.
  if ! check_parent_chain "$(dirname "$path")"; then FAILED=1; return; fi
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
    rest="${h#*:}"; dir="${rest#*:}"
    unlink_retired "$dir/$s"
  done
  unlink_retired "$AGENTS/skills/$s"
done
for s in "${SKILLS[@]}"; do
  link "$ROOT/skills/$s" "$AGENTS/skills/$s"
  for h in "${HARNESSES[@]}"; do
    rest="${h#*:}"; dir="${rest#*:}"
    harness_selected "${h%%:*}" || continue   # that harness is not installed here
    link "$AGENTS/skills/$s" "$dir/$s"
  done
done
link "$AGENTS/review/agent-review" "$PREFIX/bin/agent-review"

[ "$FAILED" = 0 ] || exit 1
[ "$DRY" = 1 ] || say "done; check with: agent-review config"
