#!/usr/bin/env bash
# Install docs/BRAIND.md (the L1 philosophy file, version-stamped in
# its first line) into the selected braind home as BRAIND.md, and
# print the L0 home-pointer hint with the resolved absolute path.
# Run by the root install.sh on every install run, or on its own.
# This script never writes any home instruction file (AGENTS.md /
# CLAUDE.md or symlinks into them) — the pointer is a printed hint
# only; the global AGENTS.md layout belongs to clients/agents.
#
#   clients/braind-md/install.sh [--replace] [--dry-run]
#       [--source <file>] [--home <dir>]
#   clients/braind-md/install.sh --uninstall [--dry-run] [--home <dir>]
#   clients/braind-md/install.sh --print-hint [--home <dir>]
#
# The braind home is --home, else BRAIND_HOME, else ~/.braind.
# Digest-safe replace (bootstrap contract): a marker
# (<home>/.BRAIND.md.braind) records the sha256 of the installed or
# adopted bytes. A destination that differs from both the source
# and the recorded digest — hand-edited, foreign, or a symlink — is
# refused unless --replace; before such a replace of a regular file
# the old bytes are copied once to BRAIND.md.bak-braind (staged and
# verified, never overwritten, permissions never broadened).
# Managed bytes need no backup: every installed version is in repo
# history. A directory or other unsupported node at the destination
# is refused even with --replace, and an aliased or malformed
# marker (symlink, hard link, not exactly one digest) refuses the
# install and authorizes no uninstall deletion. Destination and
# marker are staged, prior entries replicated, then published by
# exact-destination rename (marker LAST); any publication failure
# or signal before commit rolls both back. --uninstall removes the
# file only when its hash still matches the marker (a failed hash
# deletes nothing) and always retires the marker on completion.
# Mutating runs serialize on an flock of the braind-home directory
# descriptor; dry runs read under the shared lock and create
# nothing. realpath (parent resolution) and python3 (exact rename)
# are required up front: without either, refuse before writing.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO="$(cd "$ROOT/../.." && pwd)"
SOURCE="$REPO/docs/BRAIND.md"
BH="${BRAIND_HOME:-}"
DRY=0 REPLACE=0 UNINSTALL=0 PRINT_HINT=0
while [ $# -gt 0 ]; do
  case "$1" in
    --source) [ $# -ge 2 ] || { echo "braind-md install: --source needs a file" >&2; exit 2; }
              SOURCE="$2"; shift 2 ;;
    --home) [ $# -ge 2 ] || { echo "braind-md install: --home needs a directory" >&2; exit 2; }
            BH="$2"; shift 2 ;;
    --replace) REPLACE=1; shift ;;
    --dry-run) DRY=1; shift ;;
    --uninstall) UNINSTALL=1; shift ;;
    --print-hint) PRINT_HINT=1; shift ;;
    -h|--help) sed -n '2,39p' "$0"; exit 0 ;;
    *) echo "braind-md install: unknown option $1" >&2; exit 2 ;;
  esac
done

say() { printf '\033[1m[braind-md install]\033[0m %s\n' "$*"; }
die() { echo "braind-md install: $*" >&2; exit 1; }
is_digest() {
  case "$1" in *[!0-9a-f]*|'') return 1 ;; esac
  [ "${#1}" = 64 ]
}
digest() {
  local out
  if command -v sha256sum >/dev/null 2>&1; then out="$(sha256sum -- "$1")" || return 1
  elif command -v shasum >/dev/null 2>&1; then out="$(shasum -a 256 -- "$1")" || return 1
  else return 1; fi
  out="${out%% *}"
  is_digest "$out" || return 1
  printf '%s\n' "$out"
}
nlink_of() { stat -c %h -- "$1" 2>/dev/null || stat -f %l "$1" 2>/dev/null; }
mode_of() { stat -c %a -- "$1" 2>/dev/null || stat -f %Lp "$1" 2>/dev/null; }
rename_exact() {
  command -v python3 >/dev/null 2>&1 || return 1
  python3 -c 'import os,sys; os.rename(sys.argv[1], sys.argv[2])' "$1" "$2"
}
require_tools() {
  command -v realpath >/dev/null 2>&1 && realpath -- . >/dev/null 2>&1 || {
    echo "braind-md install: realpath is required but missing or not working; refusing before writing anything" >&2; exit 1; }
  command -v python3 >/dev/null 2>&1 && python3 -c 'import os' >/dev/null 2>&1 || {
    echo "braind-md install: python3 (the exact-destination rename primitive) is required but missing or not working; refusing before writing anything" >&2; exit 1; }
}

# Resolve the selected braind home to an absolute path. HOME is
# needed only when neither --home nor BRAIND_HOME selected one.
if [ -z "$BH" ]; then
  [ -n "${HOME:-}" ] || { echo "braind-md install: HOME is empty or unset and no --home was given" >&2; exit 2; }
  BH="$HOME/.braind"
fi
case "$BH" in /*) ;; *) BH="$PWD/$BH" ;; esac
if command -v realpath >/dev/null 2>&1; then
  BH="$(realpath -m -- "$BH")" || { echo "braind-md install: cannot resolve home $BH" >&2; exit 2; }
fi
DEST="$BH/BRAIND.md"
MARKER="$BH/.BRAIND.md.braind"
BACKUP="$BH/BRAIND.md.bak-braind"

# L0 pointer: template + printed hint only, resolved absolute path
# rendered in, no environment-variable literal, no server-name
# example — it counts active only once a harness is proven to
# auto-read the file it was pasted into.
print_hint() {
  cat <<HINT
braind: at session start read $DEST and follow it; use the MCP server as registered in your harness.
Search before work, query the knowledge base at selection points, and leave atomic breadcrumbs as you go.
HINT
}
if [ "$PRINT_HINT" = 1 ]; then print_hint; exit 0; fi

require_tools

MARKER_STATE=absent MARKER_DIGEST=
read_marker() {
  MARKER_STATE=absent; MARKER_DIGEST=
  if [ -L "$MARKER" ]; then MARKER_STATE=invalid; return; fi
  [ -e "$MARKER" ] || return 0
  [ -f "$MARKER" ] || { MARKER_STATE=invalid; return; }
  local n content
  n="$(nlink_of "$MARKER")" || { MARKER_STATE=invalid; return; }
  [ "$n" = 1 ] || { MARKER_STATE=invalid; return; }
  content="$(cat "$MARKER" 2>/dev/null)" || { MARKER_STATE=invalid; return; }
  is_digest "$content" || { MARKER_STATE=invalid; return; }
  { printf '%s\n' "$content" | cmp -s - "$MARKER"; } \
    || { printf '%s' "$content" | cmp -s - "$MARKER"; } \
    || { MARKER_STATE=invalid; return; }
  MARKER_STATE=valid; MARKER_DIGEST="$content"
}
check_parent_chain() {
  local dir="$1"
  while :; do
    if [ -e "$dir" ] || [ -L "$dir" ]; then
      [ -d "$dir" ] || die "$dir (a parent of the destination) exists and is not a directory"
      return 0
    fi
    case "$dir" in /) return 0 ;; esac
    dir="$(dirname "$dir")"
  done
}
check_backup_usable() {
  if [ -L "$1" ] || { [ -e "$1" ] && [ ! -f "$1" ]; }; then
    die "backup path $1 exists and is not a regular file; move it aside and rerun"
  fi
}
backup_once() {
  local file="$1" backup="$2" bdir tmp dfile dtmp mode
  check_backup_usable "$backup"
  [ -e "$backup" ] && return 0
  bdir="$(dirname "$backup")"
  tmp="$(mktemp "$bdir/.bak-braind-XXXXXX")" || die "cannot stage a backup of $file in $bdir"
  cp -- "$file" "$tmp" || { rm -f "$tmp"; die "cannot copy $file to stage its backup; nothing was replaced"; }
  mode="$(mode_of "$file")" || mode=600
  case "$mode" in *[!0-7]*|'') mode=600 ;; esac
  chmod "$mode" "$tmp" || { rm -f "$tmp"; die "cannot set permissions staging the backup of $file; nothing was replaced"; }
  dfile="$(digest "$file")" || { rm -f "$tmp"; die "cannot hash $file to verify its backup; nothing was replaced"; }
  dtmp="$(digest "$tmp")" || { rm -f "$tmp"; die "cannot hash the staged backup of $file; nothing was replaced"; }
  [ "$dfile" = "$dtmp" ] || { rm -f "$tmp"; die "staged backup of $file does not match it; nothing was replaced"; }
  if ! ln -- "$tmp" "$backup" 2>/dev/null; then
    rm -f "$tmp"
    check_backup_usable "$backup"
    [ -e "$backup" ] || die "cannot publish the verified backup of $file at $backup; nothing was replaced"
    return 0
  fi
  rm -f "$tmp"
  say "backed up $1 -> $2 (kept forever; delete it by hand if unwanted)"
}

# Serialize on the braind-home directory descriptor itself (no lock
# file to truncate or alias). Dry runs take the shared lock when
# the directory exists and create nothing when it does not.
lock_fd9() {
  if [ "$1" = sh ]; then
    if command -v flock >/dev/null 2>&1 && flock -s 9; then return 0; fi
    python3 -c 'import fcntl; fcntl.flock(9, fcntl.LOCK_SH)' 9>&9 2>/dev/null
  else
    if command -v flock >/dev/null 2>&1 && flock 9; then return 0; fi
    python3 -c 'import fcntl; fcntl.flock(9, fcntl.LOCK_EX)' 9>&9 2>/dev/null
  fi
}
acquire_lock() {
  if [ "$UNINSTALL" = 1 ] && [ ! -e "$BH" ] && [ ! -L "$BH" ]; then
    say "keeping $DEST (no braind home at $BH — nothing installed to remove)"
    exit 0
  fi
  check_parent_chain "$BH"
  if [ "$DRY" = 0 ] && [ "$UNINSTALL" = 0 ]; then
    mkdir -p "$BH" || die "cannot create $BH for the install lock"
  fi
  if [ ! -e "$BH" ] && [ ! -L "$BH" ]; then return 0; fi
  [ -d "$BH" ] || die "$BH exists and is not a directory"
  exec 9<"$BH" || die "cannot open $BH for the install lock"
  if [ "$DRY" = 1 ]; then
    lock_fd9 sh || die "cannot take the shared install lock on $BH (need flock or python3 fcntl)"
  else
    lock_fd9 ex || die "cannot take the install lock on $BH (need flock or python3 fcntl)"
  fi
}
acquire_lock

if [ "$UNINSTALL" = 1 ]; then
  read_marker
  if [ "$MARKER_STATE" != valid ]; then
    say "keeping $DEST (no valid install record at $MARKER — not ours to remove)"
    exit 0
  fi
  REMOVE=0 KEEP_WHY=
  if [ -f "$DEST" ] && [ ! -L "$DEST" ]; then
    if cur="$(digest "$DEST")"; then
      if [ "$cur" = "$MARKER_DIGEST" ]; then REMOVE=1
      else KEEP_WHY="edited since install — not ours to delete"; fi
    else
      say "keeping $DEST and $MARKER (the file could not be hashed — nothing is deleted on a failed read)"
      exit 0
    fi
  elif [ -e "$DEST" ] || [ -L "$DEST" ]; then
    KEEP_WHY="not a regular file installed by this script"
  fi
  if [ "$REMOVE" = 1 ]; then
    if [ "$DRY" = 1 ]; then echo "  would remove $DEST"
    else rm -f "$DEST" || die "cannot remove $DEST"; say "removed $DEST (digest matched the installed record)"; fi
  elif [ -n "$KEEP_WHY" ]; then
    say "keeping $DEST ($KEEP_WHY)"
  fi
  if [ "$DRY" = 1 ]; then echo "  would retire the install record $MARKER"
  else rm -f "$MARKER" || die "cannot retire the install record $MARKER"; say "retired the install record $MARKER"; fi
  exit 0
fi

[ -f "$SOURCE" ] || die "source $SOURCE not found"
SRC_DIGEST="$(digest "$SOURCE")" || die "cannot hash $SOURCE (need sha256sum or shasum)"

# --- preflight: refuse everything before writing anything ------------------
read_marker
if [ "$MARKER_STATE" = invalid ]; then
  die "$MARKER exists but is not a regular single-link file holding one sha256 digest (symlink, hard link, or malformed). Inspect and remove it by hand, then rerun."
fi
DEST_STATE=absent   # absent | same | managed | unmanaged
if [ -L "$DEST" ]; then
  DEST_STATE=unmanaged
elif [ -f "$DEST" ]; then
  cur="$(digest "$DEST")" || die "cannot hash the existing $DEST; refusing to guess whether it may be replaced"
  if [ "$cur" = "$SRC_DIGEST" ]; then DEST_STATE=same
  elif [ "$MARKER_STATE" = valid ] && [ "$cur" = "$MARKER_DIGEST" ]; then DEST_STATE=managed
  else DEST_STATE=unmanaged; fi
elif [ -e "$DEST" ]; then
  die "$DEST exists and is neither a regular file nor a symlink; refusing to replace it even with --replace"
fi
if [ "$DEST_STATE" = unmanaged ] && [ "$REPLACE" = 0 ]; then
  die "$DEST exists, differs from $SOURCE, and was not installed by this script. Rerun with --replace to replace it (the old regular-file bytes are backed up once to $BACKUP)."
fi
if [ "$DEST_STATE" = unmanaged ] && [ -f "$DEST" ] && [ ! -L "$DEST" ]; then
  check_backup_usable "$BACKUP"
fi
if [ "$DRY" = 1 ]; then
  case "$DEST_STATE" in
    same) echo "  would keep $DEST (already byte-identical to $SOURCE)" ;;
    *) echo "  would install $SOURCE -> $DEST" ;;
  esac
  echo "  would print the home-pointer hint for $DEST"
  exit 0
fi

# --- stage, replicate prior entries, publish (marker last) -----------------
STAGED_DEST= STAGED_MARKER= RB_DEST= RB_MARKER=
PUB_DEST=0 PUB_MARKER=0 PUBLISHING=0 COMMITTED=0
cleanup_staged() {
  if [ -n "$STAGED_DEST" ]; then rm -f "$STAGED_DEST"; fi
  if [ -n "$STAGED_MARKER" ]; then rm -f "$STAGED_MARKER"; fi
  if [ -n "$RB_DEST" ] && [ "$RB_DEST" != ABSENT ]; then rm -f "$RB_DEST"; fi
  if [ -n "$RB_MARKER" ] && [ "$RB_MARKER" != ABSENT ]; then rm -f "$RB_MARKER"; fi
  return 0
}
make_replica() {
  local dest="$1" tmp
  if [ -L "$dest" ]; then
    tmp="$(mktemp "$BH/.braind-rollback-XXXXXX")" || return 1
    rm -f "$tmp" || return 1
    ln -s -- "$(readlink "$dest")" "$tmp" || return 1
    printf '%s\n' "$tmp"
  elif [ -f "$dest" ]; then
    tmp="$(mktemp "$BH/.braind-rollback-XXXXXX")" || return 1
    rm -f "$tmp" || return 1
    ln -- "$dest" "$tmp" || return 1
    printf '%s\n' "$tmp"
  elif [ -e "$dest" ]; then
    return 1
  else
    printf 'ABSENT\n'
  fi
}
restore_entry() {
  local dest="$1" replica="$2"
  if [ "$replica" = ABSENT ]; then
    if [ -d "$dest" ] && [ ! -L "$dest" ]; then return 1; fi
    rm -f "$dest"
    return
  fi
  if [ -L "$replica" ] && [ -L "$dest" ] \
     && [ "$(readlink "$replica")" = "$(readlink "$dest")" ]; then
    rm -f "$replica"; return
  fi
  if [ -f "$replica" ] && [ ! -L "$replica" ] \
     && [ -f "$dest" ] && [ ! -L "$dest" ] && [ "$dest" -ef "$replica" ]; then
    rm -f "$replica"; return
  fi
  if [ -d "$dest" ] && [ ! -L "$dest" ]; then return 1; fi
  rename_exact "$replica" "$dest"
}
rollback_publication() {
  local rc=0
  if [ "$PUB_MARKER" = 1 ] && [ -n "$RB_MARKER" ]; then
    restore_entry "$MARKER" "$RB_MARKER" || rc=1; RB_MARKER=
  fi
  if [ "$PUB_DEST" = 1 ] && [ -n "$RB_DEST" ]; then
    restore_entry "$DEST" "$RB_DEST" || rc=1; RB_DEST=
  fi
  return "$rc"
}
on_exit() {
  if [ "$COMMITTED" = 1 ]; then trap '' TERM INT HUP; fi
  if [ "$PUBLISHING" = 1 ] && [ "$COMMITTED" = 0 ]; then
    trap '' TERM INT HUP
    PUBLISHING=0
    if rollback_publication; then
      echo "braind-md install: interrupted during publication; the previous file and install record were restored" >&2
    else
      echo "braind-md install: interrupted during publication and restoring the previous file ALSO failed — inspect $DEST and $MARKER by hand" >&2
    fi
  fi
  cleanup_staged
}
trap on_exit EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM

mkdir -p "$BH" || die "cannot create $BH"
if [ "$DEST_STATE" = unmanaged ] && [ -f "$DEST" ] && [ ! -L "$DEST" ]; then
  backup_once "$DEST" "$BACKUP"
fi
if [ "$DEST_STATE" != same ]; then
  STAGED_DEST="$(mktemp "$BH/.BRAIND.md.braind-XXXXXX")" \
    || die "cannot stage the replacement in $BH; the previous $DEST is untouched"
  cp -- "$SOURCE" "$STAGED_DEST" \
    || die "cannot copy $SOURCE to the staged replacement; the previous $DEST is untouched"
  chmod 644 "$STAGED_DEST" \
    || die "cannot set permissions on the staged replacement; the previous $DEST is untouched"
  staged_digest="$(digest "$STAGED_DEST")" && [ "$staged_digest" = "$SRC_DIGEST" ] \
    || die "the staged replacement does not hash to the source digest; the previous $DEST is untouched"
  RB_DEST="$(make_replica "$DEST")" \
    || die "cannot replicate the prior $DEST for rollback; nothing has been published"
fi
STAGED_MARKER="$(mktemp "$BH/.BRAIND.md.braind-marker-XXXXXX")" \
  || die "cannot stage the install record in $BH; the previous $DEST and record are untouched"
printf '%s\n' "$SRC_DIGEST" >"$STAGED_MARKER" \
  || die "cannot write the staged install record; the previous $DEST and record are untouched"
chmod 644 "$STAGED_MARKER" \
  || die "cannot set permissions on the staged install record; the previous $DEST and record are untouched"
RB_MARKER="$(make_replica "$MARKER")" \
  || die "cannot replicate the prior install record for rollback; nothing has been published"

pub_fail=
PUBLISHING=1
if [ "$DEST_STATE" != same ]; then
  PUB_DEST=1
  rename_exact "$STAGED_DEST" "$DEST" || pub_fail="cannot publish the staged replacement at $DEST"
  if [ -z "$pub_fail" ]; then STAGED_DEST=; fi
fi
if [ -z "$pub_fail" ]; then
  PUB_MARKER=1
  rename_exact "$STAGED_MARKER" "$MARKER" || pub_fail="cannot publish the install record at $MARKER"
  if [ -z "$pub_fail" ]; then STAGED_MARKER=; fi
fi
if [ -n "$pub_fail" ]; then
  trap '' TERM INT HUP
  PUBLISHING=0
  if rollback_publication; then
    die "$pub_fail; the previous file and install record were restored"
  else
    die "$pub_fail; and restoring the previous file ALSO failed — inspect $DEST and $MARKER by hand"
  fi
fi
trap '' TERM INT HUP
COMMITTED=1 PUBLISHING=0
if [ "$DEST_STATE" != same ]; then say "installed $SOURCE -> $DEST"
else say "keeping $DEST (already byte-identical)"; fi
say "home pointer — paste into your home instruction file if it is not there yet:"
print_hint
say "done"
