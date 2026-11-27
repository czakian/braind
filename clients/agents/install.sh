#!/usr/bin/env bash
# Install the repo-root AGENTS.md as the shared global instruction file:
# the stable copy at ~/.agents/AGENTS.md, symlinked into every harness —
#   ~/.claude/CLAUDE.md          (Muse + Claude Code)
#   ~/.codex/AGENTS.md           (Codex)
#   ~/.gemini/config/AGENTS.md   (agy)
# Run by the root install.sh on every install run, or on its own. Idempotent.
#
#   clients/agents/install.sh [--replace] [--dry-run] [--source <file>]
#   clients/agents/install.sh --uninstall [--dry-run]
#
# Digest-safe replace: a marker (~/.agents/.AGENTS.md.braind-agents) records
# the sha256 of the stable file as installed. A stable file that differs
# from both the source and the recorded digest is unmanaged (hand-edited
# or foreign) and refused unless --replace; before such a replace the old
# bytes are copied once to ~/.agents/AGENTS.md.bak-braind (never
# overwritten). The same once-only backup guards a regular file replaced
# at a symlink path (<path>.bak-braind). Existing correct symlinks are
# kept; regular files or wrong-target symlinks are refused unless
# --replace. --uninstall removes only symlinks still pointing at the
# stable file, and removes the stable file only when its digest still
# matches the installed digest in the marker.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO="$(cd "$ROOT/../.." && pwd)"
SOURCE="${BRAIND_AGENTS_SOURCE:-$REPO/AGENTS.md}"
DRY=0 REPLACE=0 UNINSTALL=0
while [ $# -gt 0 ]; do
  case "$1" in
    --source) SOURCE="$2"; shift 2 ;;
    --replace) REPLACE=1; shift ;;
    --dry-run) DRY=1; shift ;;
    --uninstall) UNINSTALL=1; shift ;;
    -h|--help) sed -n '2,22p' "$0"; exit 0 ;;
    *) echo "agents install: unknown option $1" >&2; exit 2 ;;
  esac
done

STABLE_DIR="$HOME/.agents"
STABLE="$STABLE_DIR/AGENTS.md"
MARKER="$STABLE_DIR/.AGENTS.md.braind-agents"
BACKUP="$STABLE.bak-braind"
LINKS=("$HOME/.claude/CLAUDE.md" "$HOME/.codex/AGENTS.md" "$HOME/.gemini/config/AGENTS.md")

say() { printf '\033[1m[agents install]\033[0m %s\n' "$*"; }
die() { echo "agents install: $*" >&2; exit 1; }
digest() {  # digest <file> -> sha256 hex (empty if unreadable)
  if command -v sha256sum >/dev/null; then sha256sum "$1" 2>/dev/null | cut -d' ' -f1
  else shasum -a 256 "$1" 2>/dev/null | cut -d' ' -f1; fi
}
backup_once() {  # backup_once <file> <backup>: copy the first time only
  if [ -e "$2" ] || [ -L "$2" ]; then return 0; fi
  cp "$1" "$2"
  say "backed up $1 -> $2 (kept forever; delete it by hand if unwanted)"
}

if [ "$UNINSTALL" = 1 ]; then
  for path in "${LINKS[@]}"; do
    if [ -L "$path" ] && [ "$(readlink "$path")" = "$STABLE" ]; then
      if [ "$DRY" = 1 ]; then echo "  would remove link $path"; else rm -f "$path"; say "removed link $path"; fi
    elif [ -e "$path" ] || [ -L "$path" ]; then
      say "keeping $path (not a symlink to $STABLE)"
    fi
  done
  # The stable file goes only when it is provably still what we installed:
  # its digest must equal the marker's recorded digest.
  if [ -f "$STABLE" ] && [ ! -L "$STABLE" ] && [ -f "$MARKER" ] \
     && [ "$(digest "$STABLE")" = "$(cat "$MARKER")" ]; then
    if [ "$DRY" = 1 ]; then
      echo "  would remove $STABLE and $MARKER"
    else
      rm -f "$STABLE" "$MARKER"; say "removed $STABLE (digest matched the installed record)"
    fi
  elif [ -e "$STABLE" ] || [ -L "$STABLE" ]; then
    say "keeping $STABLE (missing marker or edited since install — not ours to delete)"
  fi
  exit 0
fi

[ -f "$SOURCE" ] || die "source $SOURCE not found"
SRC_DIGEST="$(digest "$SOURCE")"
[ -n "$SRC_DIGEST" ] || die "cannot hash $SOURCE (need sha256sum or shasum)"

# --- preflight: refuse everything before writing anything ------------------
STABLE_STATE=absent   # absent | same | managed | unmanaged
if [ -L "$STABLE" ]; then
  STABLE_STATE=unmanaged
elif [ -f "$STABLE" ]; then
  cur="$(digest "$STABLE")"
  if [ "$cur" = "$SRC_DIGEST" ]; then STABLE_STATE=same
  elif [ -f "$MARKER" ] && [ "$cur" = "$(cat "$MARKER")" ]; then STABLE_STATE=managed
  else STABLE_STATE=unmanaged; fi
elif [ -e "$STABLE" ]; then
  STABLE_STATE=unmanaged
fi
if [ "$STABLE_STATE" = unmanaged ] && [ "$REPLACE" = 0 ]; then
  die "$STABLE exists, differs from $SOURCE, and was not installed by this script. Rerun with --replace to replace it (the old bytes are backed up once to $BACKUP)."
fi
for path in "${LINKS[@]}"; do
  if [ -L "$path" ]; then
    if [ "$(readlink "$path")" != "$STABLE" ] && [ "$REPLACE" = 0 ]; then
      die "$path is a symlink to $(readlink "$path"), not $STABLE. Rerun with --replace to repoint it."
    fi
  elif [ -e "$path" ] && [ "$REPLACE" = 0 ]; then
    die "$path exists and is not a symlink. Rerun with --replace to replace it with a symlink to $STABLE (the old file is backed up once to $path.bak-braind)."
  fi
done

# --- stable file ------------------------------------------------------------
if [ "$DRY" = 1 ]; then
  case "$STABLE_STATE" in
    same) echo "  would keep $STABLE (already byte-identical to $SOURCE)" ;;
    *) echo "  would install $SOURCE -> $STABLE" ;;
  esac
else
  mkdir -p "$STABLE_DIR"
  if [ "$STABLE_STATE" != same ]; then
    # Back up the displaced regular file once, whichever state displaced it.
    if [ -f "$STABLE" ] && [ ! -L "$STABLE" ]; then backup_once "$STABLE" "$BACKUP"; fi
    rm -f "$STABLE"  # a --replace-approved symlink/non-file, or the backed-up file
    tmp="$(mktemp "$STABLE_DIR/.AGENTS.md.braind-XXXXXX")"
    cp "$SOURCE" "$tmp" && chmod 644 "$tmp" && mv "$tmp" "$STABLE"
    say "installed $SOURCE -> $STABLE"
  else
    say "keeping $STABLE (already byte-identical)"
  fi
  printf '%s\n' "$SRC_DIGEST" >"$MARKER"
fi

# --- harness symlinks --------------------------------------------------------
for path in "${LINKS[@]}"; do
  if [ -L "$path" ] && [ "$(readlink "$path")" = "$STABLE" ]; then
    [ "$DRY" = 1 ] && echo "  would keep link $path -> $STABLE"
    continue
  fi
  if [ "$DRY" = 1 ]; then echo "  would link $path -> $STABLE"; continue; fi
  mkdir -p "$(dirname "$path")"
  if [ -f "$path" ] && [ ! -L "$path" ]; then backup_once "$path" "$path.bak-braind"; fi
  ln -sfn "$STABLE" "$path"
  say "linked $path -> $STABLE"
done
[ "$DRY" = 1 ] || say "done"
