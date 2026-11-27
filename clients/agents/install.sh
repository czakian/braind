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
# the sha256 of the stable file as installed or adopted. A stable file that
# differs from both the source and the recorded digest is unmanaged
# (hand-edited or foreign) and refused unless --replace; before such a
# replace the old bytes are copied once to ~/.agents/AGENTS.md.bak-braind
# (staged and verified, never overwritten). The same once-only backup
# guards a regular file replaced at a symlink path (<path>.bak-braind).
# The replacement stable file and marker are fully staged in the same
# directory and published by rename only after every step succeeds, so a
# failed install leaves the previous file and marker in place; the marker
# is never written through a symlink or hard-link alias (an aliased or
# malformed marker is refused), and the digest guarantee assumes the
# owner trusts the marker itself. Existing symlinks that resolve to the
# stable file (relative and equivalent spellings included) are kept and
# adopted; regular files or wrong-target symlinks are refused unless
# --replace; directories and other unsupported nodes at a destination are
# refused even with --replace, and all destination types and parent paths
# are preflighted before the first write. --uninstall treats links as
# owned only when a valid marker records this script's install or
# adoption (a pre-existing correct layout without a marker is left
# entirely alone); it removes only owned symlinks that still resolve to
# the stable file, and removes the stable file only when a successful
# hash still matches the marker — a failed hash or read deletes nothing.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO="$(cd "$ROOT/../.." && pwd)"
SOURCE="${BRAIND_AGENTS_SOURCE:-$REPO/AGENTS.md}"
DRY=0 REPLACE=0 UNINSTALL=0
while [ $# -gt 0 ]; do
  case "$1" in
    --source) [ $# -ge 2 ] || { echo "agents install: --source needs a file" >&2; exit 2; }
              SOURCE="$2"; shift 2 ;;
    --replace) REPLACE=1; shift ;;
    --dry-run) DRY=1; shift ;;
    --uninstall) UNINSTALL=1; shift ;;
    -h|--help) sed -n '2,34p' "$0"; exit 0 ;;
    *) echo "agents install: unknown option $1" >&2; exit 2 ;;
  esac
done

say() { printf '\033[1m[agents install]\033[0m %s\n' "$*"; }
die() { echo "agents install: $*" >&2; exit 1; }
is_digest() {  # exactly 64 lowercase hex chars
  case "$1" in *[!0-9a-f]*|'') return 1 ;; esac
  [ "${#1}" = 64 ]
}
digest() {  # digest <file> -> sha256 hex; nonzero on ANY failure
  local out
  if command -v sha256sum >/dev/null 2>&1; then out="$(sha256sum -- "$1")" || return 1
  elif command -v shasum >/dev/null 2>&1; then out="$(shasum -a 256 -- "$1")" || return 1
  else return 1; fi
  out="${out%% *}"
  is_digest "$out" || return 1
  printf '%s\n' "$out"
}
canon_path() {  # lexical/physical canonical form for path COMPARISONS
  if command -v realpath >/dev/null 2>&1; then
    realpath -m -- "$1" 2>/dev/null && return 0
  fi
  local IFS=/ part out=() p="$1"
  local parts=()
  read -ra parts <<< "$p"
  for part in ${parts[@]+"${parts[@]}"}; do
    case "$part" in
      ''|.) ;;
      ..) if [ "${#out[@]}" -gt 0 ]; then unset "out[$((${#out[@]}-1))]"; fi ;;
      *) out+=("$part") ;;
    esac
  done
  local IFS=/; printf '/%s\n' "${out[*]}"
}
nlink_of() { stat -c %h -- "$1" 2>/dev/null || stat -f %l "$1" 2>/dev/null; }

# HOME must be nonempty; a relative HOME is explicitly resolved against
# the current directory and canonicalized, so symlink targets are always
# the absolute stable path they must resolve to.
[ -n "${HOME:-}" ] || { echo "agents install: HOME is empty or unset" >&2; exit 2; }
case "$HOME" in /*) ;; *) HOME="$PWD/$HOME" ;; esac
HOME="$(canon_path "$HOME")" || { echo "agents install: cannot resolve HOME $HOME" >&2; exit 2; }

STABLE_DIR="$HOME/.agents"
STABLE="$STABLE_DIR/AGENTS.md"
MARKER="$STABLE_DIR/.AGENTS.md.braind-agents"
BACKUP="$STABLE.bak-braind"
LINKS=("$HOME/.claude/CLAUDE.md" "$HOME/.codex/AGENTS.md" "$HOME/.gemini/config/AGENTS.md")

MARKER_STATE=absent MARKER_DIGEST=
read_marker() {  # sets MARKER_STATE=absent|valid|invalid (+ MARKER_DIGEST)
  MARKER_STATE=absent; MARKER_DIGEST=
  if [ -L "$MARKER" ]; then MARKER_STATE=invalid; return; fi
  [ -e "$MARKER" ] || return 0
  [ -f "$MARKER" ] || { MARKER_STATE=invalid; return; }
  local n content
  n="$(nlink_of "$MARKER")" || { MARKER_STATE=invalid; return; }
  [ "$n" = 1 ] || { MARKER_STATE=invalid; return; }
  content="$(cat "$MARKER" 2>/dev/null)" || { MARKER_STATE=invalid; return; }
  is_digest "$content" || { MARKER_STATE=invalid; return; }
  MARKER_STATE=valid; MARKER_DIGEST="$content"
}
link_points_to_stable() {  # symlink resolved against its containing dir
  [ -L "$1" ] || return 1
  local target
  target="$(readlink "$1")" || return 1
  [ -n "$target" ] || return 1
  case "$target" in /*) ;; *) target="$(dirname "$1")/$target" ;; esac
  [ "$(canon_path "$target" 2>/dev/null)" = "$(canon_path "$STABLE" 2>/dev/null)" ]
}
check_parent_chain() {  # every existing ancestor of $1 must be a directory
  local dir="$1"
  while :; do
    if [ -e "$dir" ] || [ -L "$dir" ]; then
      [ -d "$dir" ] || die "$dir (a parent of a destination) exists and is not a directory"
      return 0
    fi
    case "$dir" in /) return 0 ;; esac
    dir="$(dirname "$dir")"
  done
}
check_backup_usable() {  # an existing backup entry must be a regular file
  if [ -L "$1" ] || { [ -e "$1" ] && [ ! -f "$1" ]; }; then
    die "backup path $1 exists and is not a regular file; move it aside and rerun"
  fi
}
backup_once() {  # backup_once <file> <backup>: staged, verified, once only
  local file="$1" backup="$2" bdir tmp dfile dtmp
  check_backup_usable "$backup"
  [ -e "$backup" ] && return 0
  bdir="$(dirname "$backup")"
  tmp="$(mktemp "$bdir/.bak-braind-XXXXXX")" || die "cannot stage a backup of $file in $bdir"
  cp -- "$file" "$tmp" || { rm -f "$tmp"; die "cannot copy $file to stage its backup; nothing was replaced"; }
  chmod 644 "$tmp" || { rm -f "$tmp"; die "cannot set permissions staging the backup of $file; nothing was replaced"; }
  dfile="$(digest "$file")" || { rm -f "$tmp"; die "cannot hash $file to verify its backup; nothing was replaced"; }
  dtmp="$(digest "$tmp")" || { rm -f "$tmp"; die "cannot hash the staged backup of $file; nothing was replaced"; }
  [ "$dfile" = "$dtmp" ] || { rm -f "$tmp"; die "staged backup of $file does not match it; nothing was replaced"; }
  # Publish by hard link: creation fails rather than overwriting a backup
  # that appeared in the meantime (one that is now usable is kept).
  if ! ln -- "$tmp" "$backup" 2>/dev/null; then
    rm -f "$tmp"
    check_backup_usable "$backup"
    [ -e "$backup" ] || die "cannot publish the verified backup of $file at $backup; nothing was replaced"
    return 0
  fi
  rm -f "$tmp"
  say "backed up $1 -> $2 (kept forever; delete it by hand if unwanted)"
}

if [ "$UNINSTALL" = 1 ]; then
  # Ownership comes from the marker alone: without a valid record of an
  # install or adoption by this script, even perfectly correct links are
  # the owner's own layout and stay untouched.
  read_marker
  if [ "$MARKER_STATE" != valid ]; then
    say "keeping $STABLE and every harness link (no valid install record at $MARKER — not ours to remove)"
    exit 0
  fi
  for path in "${LINKS[@]}"; do
    if link_points_to_stable "$path"; then
      if [ "$DRY" = 1 ]; then echo "  would remove link $path"
      else rm -f "$path" || die "cannot remove link $path"; say "removed link $path"; fi
    elif [ -e "$path" ] || [ -L "$path" ]; then
      say "keeping $path (not a symlink to $STABLE)"
    fi
  done
  # The stable file goes only when a successful hash proves it is still
  # what the marker recorded; any hash/read failure deletes nothing.
  if [ -f "$STABLE" ] && [ ! -L "$STABLE" ]; then
    if cur="$(digest "$STABLE")" && [ "$cur" = "$MARKER_DIGEST" ]; then
      if [ "$DRY" = 1 ]; then
        echo "  would remove $STABLE and $MARKER"
      else
        rm -f "$STABLE" || die "cannot remove $STABLE"
        rm -f "$MARKER" || die "cannot remove $MARKER"
        say "removed $STABLE (digest matched the installed record)"
      fi
    else
      say "keeping $STABLE (edited since install or could not be hashed — not ours to delete)"
    fi
  elif [ -e "$STABLE" ] || [ -L "$STABLE" ]; then
    say "keeping $STABLE (not a regular file installed by this script)"
  fi
  exit 0
fi

[ -f "$SOURCE" ] || die "source $SOURCE not found"
SRC_DIGEST="$(digest "$SOURCE")" || die "cannot hash $SOURCE (need sha256sum or shasum)"

# --- preflight: refuse everything before writing anything ------------------
read_marker
if [ "$MARKER_STATE" = invalid ]; then
  die "$MARKER exists but is not a regular single-link file holding one sha256 digest (symlink, hard link, or malformed). Inspect and remove it by hand, then rerun."
fi
check_parent_chain "$STABLE_DIR"
for path in "${LINKS[@]}"; do check_parent_chain "$(dirname "$path")"; done

STABLE_STATE=absent   # absent | same | managed | unmanaged
if [ -L "$STABLE" ]; then
  STABLE_STATE=unmanaged
elif [ -f "$STABLE" ]; then
  cur="$(digest "$STABLE")" || die "cannot hash the existing $STABLE; refusing to guess whether it may be replaced"
  if [ "$cur" = "$SRC_DIGEST" ]; then STABLE_STATE=same
  elif [ "$MARKER_STATE" = valid ] && [ "$cur" = "$MARKER_DIGEST" ]; then STABLE_STATE=managed
  else STABLE_STATE=unmanaged; fi
elif [ -e "$STABLE" ]; then
  die "$STABLE exists and is neither a regular file nor a symlink; refusing to replace it even with --replace"
fi
if [ "$STABLE_STATE" = unmanaged ] && [ "$REPLACE" = 0 ]; then
  die "$STABLE exists, differs from $SOURCE, and was not installed by this script. Rerun with --replace to replace it (the old bytes are backed up once to $BACKUP)."
fi
# A backup this run may need must be usable before the first write.
if [ "$STABLE_STATE" != same ] && [ -f "$STABLE" ] && [ ! -L "$STABLE" ]; then
  check_backup_usable "$BACKUP"
fi
for path in "${LINKS[@]}"; do
  if [ -L "$path" ]; then
    if ! link_points_to_stable "$path" && [ "$REPLACE" = 0 ]; then
      die "$path is a symlink to $(readlink "$path"), which does not resolve to $STABLE. Rerun with --replace to repoint it."
    fi
  elif [ -f "$path" ]; then
    if [ "$REPLACE" = 0 ]; then
      die "$path exists and is not a symlink. Rerun with --replace to replace it with a symlink to $STABLE (the old file is backed up once to $path.bak-braind)."
    fi
    check_backup_usable "$path.bak-braind"
  elif [ -e "$path" ]; then
    die "$path exists and is neither a regular file nor a symlink; refusing to replace it even with --replace"
  fi
done

# --- stable file + marker: stage both fully, then publish by rename ---------
STAGED_STABLE= STAGED_MARKER= STAGED_LINK=
cleanup_staged() {
  if [ -n "$STAGED_STABLE" ]; then rm -f "$STAGED_STABLE"; fi
  if [ -n "$STAGED_MARKER" ]; then rm -f "$STAGED_MARKER"; fi
  if [ -n "$STAGED_LINK" ]; then rm -f "$STAGED_LINK"; fi
  return 0
}
trap cleanup_staged EXIT
if [ "$DRY" = 1 ]; then
  case "$STABLE_STATE" in
    same) echo "  would keep $STABLE (already byte-identical to $SOURCE)" ;;
    *) echo "  would install $SOURCE -> $STABLE" ;;
  esac
else
  mkdir -p "$STABLE_DIR" || die "cannot create $STABLE_DIR"
  if [ "$STABLE_STATE" != same ]; then
    # Back up the displaced regular file once, before staging anything:
    # a backup failure leaves the old stable file exactly as it was.
    if [ -f "$STABLE" ] && [ ! -L "$STABLE" ]; then backup_once "$STABLE" "$BACKUP"; fi
    STAGED_STABLE="$(mktemp "$STABLE_DIR/.AGENTS.md.braind-XXXXXX")" \
      || die "cannot stage the replacement in $STABLE_DIR; the previous $STABLE is untouched"
    cp -- "$SOURCE" "$STAGED_STABLE" \
      || die "cannot copy $SOURCE to the staged replacement; the previous $STABLE is untouched"
    chmod 644 "$STAGED_STABLE" \
      || die "cannot set permissions on the staged replacement; the previous $STABLE is untouched"
    staged_digest="$(digest "$STAGED_STABLE")" && [ "$staged_digest" = "$SRC_DIGEST" ] \
      || die "the staged replacement does not hash to the source digest; the previous $STABLE is untouched"
  fi
  # The marker is staged BEFORE anything is published and itself
  # published by same-directory rename (after the stable file), so no
  # failure here can truncate the old marker or its aliases — install
  # already refused an aliased marker in preflight.
  STAGED_MARKER="$(mktemp "$STABLE_DIR/.AGENTS.md.braind-marker-XXXXXX")" \
    || die "cannot stage the install record in $STABLE_DIR; the previous $STABLE and record are untouched"
  printf '%s\n' "$SRC_DIGEST" >"$STAGED_MARKER" \
    || die "cannot write the staged install record; the previous $STABLE and record are untouched"
  chmod 644 "$STAGED_MARKER" \
    || die "cannot set permissions on the staged install record; the previous $STABLE and record are untouched"
  if [ "$STABLE_STATE" != same ]; then
    # A symlink destination is unlinked first (the replacement is already
    # staged and verified): mv onto a symlink-to-directory would move
    # the staged file INTO that directory instead of replacing the link.
    if [ -L "$STABLE" ]; then rm -f "$STABLE" || die "cannot unlink the symlink at $STABLE"; fi
    mv -- "$STAGED_STABLE" "$STABLE" \
      || die "cannot publish the staged replacement at $STABLE; the previous file and record are untouched"
    STAGED_STABLE=
    say "installed $SOURCE -> $STABLE"
  else
    say "keeping $STABLE (already byte-identical)"
  fi
  mv -- "$STAGED_MARKER" "$MARKER" \
    || die "cannot publish the install record at $MARKER"
  STAGED_MARKER=
fi

# --- harness symlinks --------------------------------------------------------
for path in "${LINKS[@]}"; do
  if link_points_to_stable "$path"; then
    [ "$DRY" = 1 ] && echo "  would keep link $path -> $STABLE"
    continue
  fi
  if [ "$DRY" = 1 ]; then echo "  would link $path -> $STABLE"; continue; fi
  parent="$(dirname "$path")"
  mkdir -p "$parent" || die "cannot create $parent"
  if [ -f "$path" ] && [ ! -L "$path" ]; then backup_once "$path" "$path.bak-braind"; fi
  # Exact-destination replacement: stage the symlink beside its target
  # path and rename it over that path — never ln into a directory.
  STAGED_LINK="$(mktemp "$parent/.braind-link-XXXXXX")" || die "cannot stage a link in $parent"
  rm -f "$STAGED_LINK" || die "cannot clear the staged link name in $parent"
  ln -s -- "$STABLE" "$STAGED_LINK" || die "cannot stage the symlink for $path"
  if [ -d "$path" ] && [ ! -L "$path" ]; then
    die "$path became a directory during install; refusing to replace it"
  fi
  # Same mv hazard as the stable file: unlink a symlink destination
  # (the new link is already staged) so the rename lands exactly on $path.
  if [ -L "$path" ]; then rm -f "$path" || die "cannot unlink the symlink at $path"; fi
  mv -- "$STAGED_LINK" "$path" || die "cannot publish the symlink at $path"
  STAGED_LINK=
  say "linked $path -> $STABLE"
done
[ "$DRY" = 1 ] || say "done"

