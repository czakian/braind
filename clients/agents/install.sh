#!/usr/bin/env bash
# Install the repo-root AGENTS.md as the shared global instruction file:
# the stable copy at ~/.agents/AGENTS.md, symlinked into every harness —
#   ~/.claude/CLAUDE.md          (Muse + Claude Code)
#   ~/.codex/AGENTS.md           (Codex)
#   ~/.gemini/config/AGENTS.md   (agy)
#   $PI_CODING_AGENT_DIR/AGENTS.md (pi, defaults to ~/.pi/agent)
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
# (staged and verified, never overwritten, permissions never broadened).
# The same once-only backup guards a regular file replaced at a symlink
# path (<path>.bak-braind). The stable file, every harness symlink and
# the marker are fully staged before anything is published, then moved
# into place by exact-destination rename (stable, links, marker LAST —
# ownership is committed only once every path is in place); prior
# entries are replicated first, so any publication failure rolls the
# whole layout back. The marker holds the digest and, for redirected Pi
# profiles, their managed paths. It is never written through a symlink or
# hard-link alias (an aliased or malformed marker is refused); the
# digest guarantee assumes the owner trusts the marker itself. Existing
# symlinks whose chain passes through the stable path itself (relative
# and equivalent spellings included) are kept and adopted; regular files
# or wrong-target symlinks are refused unless --replace; directories and
# other unsupported nodes at a destination are refused even with
# --replace, two destinations resolving to the same directory entry
# (aliased parents) are refused, and all destination types and parent
# paths are preflighted before the first write. --uninstall treats links
# as owned only when a valid marker records this script's install or
# adoption (a pre-existing correct layout without a marker is left
# entirely alone) AND the link's chain reaches the stable path itself
# (sharing a referent is not ownership); the stable file is hashed
# before anything is unlinked (a failed hash deletes nothing), it is
# removed only when that hash still matches the marker, and a completed
# uninstall always retires the marker, even when an edited stable file
# is kept. Physical-parent resolution (realpath) and the exact rename
# primitive (python3) are required up front: without either, the
# installer refuses before writing anything rather than degrading its
# guarantees. Mutating installs and uninstalls serialize on an flock
# of the stable directory itself (never a truncating lock file), held
# from the ownership check through commit or rollback; dry runs read
# under the shared lock, and signals are ignored once committed so
# post-commit cleanup always finishes. A TERM/INT/HUP or unexpected
# exit between the first publication rename and commit rolls the prior
# layout back before the staged replicas are cleaned up.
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
    -h|--help) sed -n '2,51p' "$0"; exit 0 ;;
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
mode_of() { stat -c %a -- "$1" 2>/dev/null || stat -f %Lp "$1" 2>/dev/null; }
rename_exact() {  # rename $1 onto the exact directory entry $2: a symlink
  # destination (even a symlink to a directory) is replaced itself, never
  # followed and never pre-unlinked, so a failed rename leaves it intact.
  # There is NO unlink-first fallback: require_tools has already refused
  # to run without python3, and its absence here fails closed.
  command -v python3 >/dev/null 2>&1 || return 1
  python3 -c 'import os,sys; os.rename(sys.argv[1], sys.argv[2])' "$1" "$2"
}
entry_identity() {  # resolved (symlink-free) parent + basename; the final
  # component is NOT followed, so two spellings of one directory entry
  # compare equal while distinct entries to one referent do not.
  local dir base anc rest resolved
  dir="$(dirname "$1")"; base="$(basename "$1")"
  anc="$dir"; rest=
  while [ ! -e "$anc" ] && [ ! -L "$anc" ]; do
    rest="/$(basename "$anc")$rest"; anc="$(dirname "$anc")"
  done
  # Fail closed when the physical parent cannot be resolved: falling
  # back to the unresolved spelling would let an aliased parent compare
  # unequal to itself. require_tools refuses up front without realpath.
  resolved="$(realpath -- "$anc" 2>/dev/null)" || return 1
  [ -n "$resolved" ] || return 1
  # Append the rest lexically: canonicalizing the full path would follow
  # a final symlink and collapse distinct entries to one referent.
  printf '%s%s/%s\n' "${resolved%/}" "$rest" "$base"
}

# The two primitives the guarantees below are built on, required BEFORE
# anything is written: physical-parent resolution (realpath, used by
# entry_identity) and the exact-destination rename (python3 os.rename).
# A missing or non-working tool is an early refusal, never a fallback.
require_tools() {
  command -v realpath >/dev/null 2>&1 && realpath -- . >/dev/null 2>&1 || {
    echo "agents install: realpath (physical parent resolution) is required but missing or not working; refusing before writing anything" >&2; exit 1; }
  command -v python3 >/dev/null 2>&1 && python3 -c 'import os' >/dev/null 2>&1 || {
    echo "agents install: python3 (the exact-destination rename primitive) is required but missing or not working; refusing before writing anything" >&2; exit 1; }
}
require_tools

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
# Match Pi's getAgentDir for default, redirected and tilde paths.
PI_AGENT_DIR_EFF="${PI_CODING_AGENT_DIR:-$HOME/.pi/agent}"
case "$PI_AGENT_DIR_EFF" in
  '~') PI_AGENT_DIR_EFF="$HOME" ;;
  '~/'*) PI_AGENT_DIR_EFF="$HOME/${PI_AGENT_DIR_EFF:2}" ;;
  /*) ;;
  *) PI_AGENT_DIR_EFF="$PWD/$PI_AGENT_DIR_EFF" ;;
esac
LINKS=("$HOME/.claude/CLAUDE.md" "$HOME/.codex/AGENTS.md" "$HOME/.gemini/config/AGENTS.md")
DEFAULT_PI_LINK="$HOME/.pi/agent/AGENTS.md"
PI_LINKS=()

# A digest alone records the original default profile. Store every adopted
# Pi entry in the same transaction as the digest once profiles diverge.
write_marker() {
  printf '%s\n' "$1" || return 1
  if [ "${#PI_LINKS[@]}" -ne 1 ] || [ "${PI_LINKS[0]}" != "$DEFAULT_PI_LINK" ]; then
    printf 'pi-v1=%s\n' "${PI_LINKS[@]}"
  fi
}
remember_pi_link() {
  local link
  for link in ${PI_LINKS[@]+"${PI_LINKS[@]}"}; do
    if [ "$link" = "$1" ]; then return 0; fi
  done
  PI_LINKS+=("$1")
}

# Validate the original marker bytes before collapsing legacy aliases.
# Resolve only the parent. All managed links have the same final referent.
normalize_pi_links() {
  local prior=("${PI_LINKS[@]}") link id
  PI_LINKS=()
  for link in "${prior[@]}"; do
    id="$(entry_identity "$link")" || die "cannot resolve the Pi destination $link"
    case "$id" in *$'\n'*) die "Pi profile paths cannot contain newlines" ;; esac
    remember_pi_link "$id"
  done
}

MARKER_STATE=absent MARKER_DIGEST=
read_marker() {  # sets MARKER_STATE=absent|valid|invalid (+ MARKER_DIGEST)
  MARKER_STATE=absent; MARKER_DIGEST=
  if [ -L "$MARKER" ]; then MARKER_STATE=invalid; return; fi
  [ -e "$MARKER" ] || return 0
  [ -f "$MARKER" ] || { MARKER_STATE=invalid; return; }
  local n content line
  n="$(nlink_of "$MARKER")" || { MARKER_STATE=invalid; return; }
  [ "$n" = 1 ] || { MARKER_STATE=invalid; return; }
  content="$(cat "$MARKER" 2>/dev/null)" || { MARKER_STATE=invalid; return; }
  MARKER_STATE=invalid
  if is_digest "$content"; then
    PI_LINKS=("$DEFAULT_PI_LINK")
    MARKER_DIGEST="$content"
    if printf '%s' "$content" | cmp -s - "$MARKER"; then MARKER_STATE=valid; return; fi
  else
    {
      IFS= read -r MARKER_DIGEST || return 0
      is_digest "$MARKER_DIGEST" || return 0
      while IFS= read -r line; do
        case "$line" in
          pi-v1=/*/AGENTS.md) remember_pi_link "${line#pi-v1=}" ;;
          *) return 0 ;;
        esac
      done
    } < "$MARKER"
    [ "${#PI_LINKS[@]}" -gt 0 ] || return 0
  fi
  # Compare exact bytes too. Shell reads can strip NULs, duplicates or
  # trailing newlines, none of which are valid ownership records.
  write_marker "$MARKER_DIGEST" | cmp -s - "$MARKER" || return 0
  MARKER_STATE=valid
}
link_points_to_stable() {  # the symlink CHAIN must reach the stable PATH
  # itself (an entry identity), not merely a shared final referent: a link
  # straight to the file the stable symlink points at is not ours.
  [ -L "$1" ] || return 1
  local cur="$1" target abs stable_id i=0
  stable_id="$(entry_identity "$STABLE" 2>/dev/null)" || return 1
  while [ "$i" -lt 40 ]; do
    i=$((i+1))
    [ -L "$cur" ] || return 1
    target="$(readlink "$cur")" || return 1
    [ -n "$target" ] || return 1
    case "$target" in /*) abs="$target" ;; *) abs="$(dirname "$cur")/$target" ;; esac
    [ "$(entry_identity "$abs" 2>/dev/null)" = "$stable_id" ] && return 0
    cur="$abs"
  done
  return 1
}
check_destination_collisions() {  # no two destinations may be one entry
  local dests=("$STABLE" "$MARKER" "$BACKUP") ids=() p i j id
  for p in "${LINKS[@]}" "$@"; do dests+=("$p" "$p.bak-braind"); done
  for p in "${dests[@]}"; do
    id="$(entry_identity "$p" 2>/dev/null)" \
      || die "cannot resolve the physical parent of $p; refusing before writing anything"
    ids+=("$id")
  done
  for ((i=0; i<${#dests[@]}; i++)); do
    for ((j=i+1; j<${#dests[@]}; j++)); do
      if [ -n "${ids[i]}" ] && [ "${ids[i]}" = "${ids[j]}" ]; then
        die "destinations ${dests[i]} and ${dests[j]} resolve to the same directory entry (${ids[i]}); an aliased harness directory would make one planned write clobber another — refusing"
      fi
    done
  done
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
  local file="$1" backup="$2" bdir tmp dfile dtmp mode
  check_backup_usable "$backup"
  [ -e "$backup" ] && return 0
  bdir="$(dirname "$backup")"
  tmp="$(mktemp "$bdir/.bak-braind-XXXXXX")" || die "cannot stage a backup of $file in $bdir"
  cp -- "$file" "$tmp" || { rm -f "$tmp"; die "cannot copy $file to stage its backup; nothing was replaced"; }
  # The backup carries the original's permissions exactly (0600 stays
  # 0600); an unreadable mode falls back to owner-only, never broader.
  mode="$(mode_of "$file")" || mode=600
  case "$mode" in *[!0-7]*|'') mode=600 ;; esac
  chmod "$mode" "$tmp" || { rm -f "$tmp"; die "cannot set permissions staging the backup of $file; nothing was replaced"; }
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

# Serialize operations on this layout by flocking the EXISTING stable
# directory's own descriptor, opened read-only: acquiring the lock can
# never truncate a file or follow a lock-path alias to one (there is no
# lock file at all). The lock is taken here, BEFORE the ownership
# (marker) check, and the fd stays open until the process exits — so it
# covers preflight, publication and rollback (the EXIT trap's rollback
# runs while the lock is still held), an install through the root
# script just as much as a standalone run, and an install against an
# uninstall. Two overlapping updates can therefore never interleave a
# stable rename with another run's marker rename. A dry run takes the
# SHARED lock instead, so it reads a consistent layout (never a marker
# mid-replication) while creating nothing; an ancestor that already
# holds the exclusive lock (the root installer, across AGENTS and
# reviewer publication) says so via BRAIND_AGENTS_LOCK_HELD. An
# uninstall whose stable directory does not exist has nothing owned to
# remove and creates nothing getting there.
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
# wait otherwise. Exclusive even for a preview: a shared flock on an
# inherited descriptor could DOWNGRADE an ancestor's exclusive lock.
# A stale flag with fd 9 closed, or open on another directory, falls
# through to ordinary acquisition below.
inherited_lock_ok() {
  [ "${BRAIND_AGENTS_LOCK_HELD:-}" = 1 ] || return 1
  fd9_is_dir "$STABLE_DIR" || return 1
  lock_fd9 ex
}
acquire_lock() {
  if inherited_lock_ok; then return 0; fi
  if [ "$UNINSTALL" = 1 ] && [ ! -e "$STABLE_DIR" ] && [ ! -L "$STABLE_DIR" ]; then
    say "keeping $STABLE and every harness link (no valid install record at $MARKER — not ours to remove)"
    exit 0
  fi
  if [ "$DRY" = 0 ] && [ "$UNINSTALL" = 0 ]; then
    mkdir -p "$STABLE_DIR" || die "cannot create $STABLE_DIR for the install lock"
  fi
  if [ ! -e "$STABLE_DIR" ] && [ ! -L "$STABLE_DIR" ]; then return 0; fi
  exec 9<"$STABLE_DIR" || die "cannot open $STABLE_DIR for the install lock"
  if [ "$DRY" = 1 ]; then
    lock_fd9 sh \
      || die "cannot take the shared install lock on $STABLE_DIR (need flock or python3 fcntl)"
  else
    lock_fd9 ex \
      || die "cannot take the install lock on $STABLE_DIR (need flock or python3 fcntl)"
  fi
}
acquire_lock

if [ "$UNINSTALL" = 1 ]; then
  # Ownership comes from the marker alone: without a valid record of an
  # install or adoption by this script, even perfectly correct links are
  # the owner's own layout and stay untouched.
  read_marker
  if [ "$MARKER_STATE" != valid ]; then
    say "keeping $STABLE and every harness link (no valid install record at $MARKER — not ours to remove)"
    exit 0
  fi
  normalize_pi_links
  LINKS+=("${PI_LINKS[@]}")
  check_destination_collisions
  # The owned set and the stable file's fate are BOTH settled before
  # anything is unlinked: a failed hash deletes nothing at all, links
  # included, and leaves the marker recording that.
  OWNED_LINKS=()
  for path in "${LINKS[@]}"; do
    if link_points_to_stable "$path"; then OWNED_LINKS+=("$path"); fi
  done
  REMOVE_STABLE=0 KEEP_STABLE_WHY=
  if [ -f "$STABLE" ] && [ ! -L "$STABLE" ]; then
    if cur="$(digest "$STABLE")"; then
      if [ "$cur" = "$MARKER_DIGEST" ]; then REMOVE_STABLE=1
      else KEEP_STABLE_WHY="edited since install — not ours to delete"; fi
    else
      say "keeping $STABLE, every harness link and $MARKER (the stable file could not be hashed — nothing is deleted on a failed read)"
      exit 0
    fi
  elif [ -e "$STABLE" ] || [ -L "$STABLE" ]; then
    KEEP_STABLE_WHY="not a regular file installed by this script"
  fi
  for path in "${LINKS[@]}"; do
    owned=0
    for op in ${OWNED_LINKS[@]+"${OWNED_LINKS[@]}"}; do [ "$op" = "$path" ] && owned=1; done
    if [ "$owned" = 1 ]; then
      if [ "$DRY" = 1 ]; then echo "  would remove link $path"
      else rm -f "$path" || die "cannot remove link $path"; say "removed link $path"; fi
    elif [ -e "$path" ] || [ -L "$path" ]; then
      say "keeping $path (its chain does not reach $STABLE itself)"
    fi
  done
  if [ "$REMOVE_STABLE" = 1 ]; then
    if [ "$DRY" = 1 ]; then echo "  would remove $STABLE"
    else rm -f "$STABLE" || die "cannot remove $STABLE"; say "removed $STABLE (digest matched the installed record)"; fi
  elif [ -n "$KEEP_STABLE_WHY" ]; then
    say "keeping $STABLE ($KEEP_STABLE_WHY)"
  fi
  # Retire the ownership record on every completed uninstall — even one
  # that kept an edited stable file — so it can never claim links the
  # owner creates later.
  if [ "$DRY" = 1 ]; then echo "  would retire the install record $MARKER"
  else rm -f "$MARKER" || die "cannot retire the install record $MARKER"; say "retired the install record $MARKER"; fi
  exit 0
fi

[ -f "$SOURCE" ] || die "source $SOURCE not found"
SRC_DIGEST="$(digest "$SOURCE")" || die "cannot hash $SOURCE (need sha256sum or shasum)"

# --- preflight: refuse everything before writing anything ------------------
read_marker
if [ "$MARKER_STATE" = invalid ]; then
  die "$MARKER exists but is not a regular single-link file holding a sha256 digest and valid profile inventory (symlink, hard link, or malformed). Inspect and remove it by hand, then rerun."
fi
case "$PI_AGENT_DIR_EFF" in *$'\n'*) die "Pi profile paths cannot contain newlines" ;; esac
pi_parent="$(canon_path "$PI_AGENT_DIR_EFF")" || die "cannot resolve Pi profile directory"
case "$pi_parent" in *$'\n'*) die "Pi profile paths cannot contain newlines" ;; esac
pi_link="${pi_parent%/}/AGENTS.md"
remember_pi_link "$pi_link"
normalize_pi_links
# Preflight every owned destination, but write only to the active one.
check_destination_collisions "${PI_LINKS[@]}"
LINKS+=("$pi_link")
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

# --- stage everything, replicate prior entries, then publish ----------------
# Publication order is stable, links, marker LAST: the marker commits
# ownership, so it lands only once every other path is in place. Each
# destination's prior entry is replicated beside it beforehand (hard
# link for a regular file, a twin symlink, or an ABSENT record), and any
# publication failure restores every attempted entry from its replica.
STAGED_STABLE= STAGED_MARKER=
NEEDED_LINKS=() STAGED_LINKS=() RB_LINKS=() ATTEMPTED_LINKS=()
RB_STABLE= RB_MARKER= PUB_STABLE=0 PUB_MARKER=0 PUBLISHING=0 COMMITTED=0
cleanup_staged() {
  local p
  if [ -n "$STAGED_STABLE" ]; then rm -f "$STAGED_STABLE"; fi
  if [ -n "$STAGED_MARKER" ]; then rm -f "$STAGED_MARKER"; fi
  for p in ${STAGED_LINKS[@]+"${STAGED_LINKS[@]}"}; do [ -n "$p" ] && rm -f "$p"; done
  if [ -n "$RB_STABLE" ] && [ "$RB_STABLE" != ABSENT ]; then rm -f "$RB_STABLE"; fi
  if [ -n "$RB_MARKER" ] && [ "$RB_MARKER" != ABSENT ]; then rm -f "$RB_MARKER"; fi
  for p in ${RB_LINKS[@]+"${RB_LINKS[@]}"}; do
    if [ -n "$p" ] && [ "$p" != ABSENT ]; then rm -f "$p"; fi
  done
  return 0
}
on_exit() {  # rollback BEFORE cleanup discards the replicas: a
  # catchable termination or unexpected exit after the first
  # publication rename but before commit restores the prior layout,
  # instead of leaving new bytes under the old marker. Signals are
  # ignored during that rollback so it runs to completion — and once
  # committed, during the replica cleanup below, so a signal there can
  # neither leave replicas behind nor turn success into failure.
  if [ "$COMMITTED" = 1 ]; then trap '' TERM INT HUP; fi
  if [ "$PUBLISHING" = 1 ] && [ "$COMMITTED" = 0 ]; then
    trap '' TERM INT HUP
    PUBLISHING=0
    if rollback_publication; then
      echo "agents install: interrupted during publication; the previous stable file, install record and links were restored" >&2
    else
      echo "agents install: interrupted during publication and restoring the previous layout ALSO failed — inspect $STABLE, $MARKER and the harness links by hand" >&2
    fi
  fi
  cleanup_staged
}
trap on_exit EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM
make_replica() {  # make_replica <dest> -> replica path on stdout, or ABSENT
  local dest="$1" parent tmp
  if [ -L "$dest" ]; then
    parent="$(dirname "$dest")"
    tmp="$(mktemp "$parent/.braind-rollback-XXXXXX")" || return 1
    rm -f "$tmp" || return 1
    ln -s -- "$(readlink "$dest")" "$tmp" || return 1
    printf '%s\n' "$tmp"
  elif [ -f "$dest" ]; then
    parent="$(dirname "$dest")"
    tmp="$(mktemp "$parent/.braind-rollback-XXXXXX")" || return 1
    rm -f "$tmp" || return 1
    ln -- "$dest" "$tmp" || return 1
    printf '%s\n' "$tmp"
  elif [ -e "$dest" ]; then
    return 1   # preflight refused every other node type at a destination
  else
    printf 'ABSENT\n'
  fi
}
restore_entry() {  # restore_entry <dest> <replica|ABSENT>; consumes replica
  local dest="$1" replica="$2"
  if [ "$replica" = ABSENT ]; then
    if [ -d "$dest" ] && [ ! -L "$dest" ]; then return 1; fi
    rm -f "$dest"
    return
  fi
  # A failed (atomic) rename left the destination untouched: if it is
  # still exactly the replicated entry, dropping the replica restores it.
  if [ -L "$replica" ] && [ -L "$dest" ] \
     && [ "$(readlink "$replica")" = "$(readlink "$dest")" ]; then
    rm -f "$replica"; return
  fi
  # -ef follows a destination SYMLINK, so the shortcut is sound only
  # when the destination itself is a regular, non-symlink entry: a
  # just-published symlink to the unchanged stable file is -ef a
  # replica hard-linked to it, yet is not the prior entry.
  if [ -f "$replica" ] && [ ! -L "$replica" ] \
     && [ -f "$dest" ] && [ ! -L "$dest" ] && [ "$dest" -ef "$replica" ]; then
    rm -f "$replica"; return
  fi
  if [ -d "$dest" ] && [ ! -L "$dest" ]; then return 1; fi
  rename_exact "$replica" "$dest"
}
rollback_publication() {  # restore every attempted entry; nonzero if any fails
  local rc=0 i
  if [ "$PUB_MARKER" = 1 ] && [ -n "$RB_MARKER" ]; then
    restore_entry "$MARKER" "$RB_MARKER" || rc=1; RB_MARKER=
  fi
  for i in ${ATTEMPTED_LINKS[@]+"${ATTEMPTED_LINKS[@]}"}; do
    restore_entry "${NEEDED_LINKS[i]}" "${RB_LINKS[i]}" || rc=1; RB_LINKS[i]=
  done
  if [ "$PUB_STABLE" = 1 ] && [ -n "$RB_STABLE" ]; then
    restore_entry "$STABLE" "$RB_STABLE" || rc=1; RB_STABLE=
  fi
  return "$rc"
}
for path in "${LINKS[@]}"; do
  link_points_to_stable "$path" || NEEDED_LINKS+=("$path")
done
if [ "$DRY" = 1 ]; then
  case "$STABLE_STATE" in
    same) echo "  would keep $STABLE (already byte-identical to $SOURCE)" ;;
    *) echo "  would install $SOURCE -> $STABLE" ;;
  esac
  for path in "${LINKS[@]}"; do
    needed=0
    for np in ${NEEDED_LINKS[@]+"${NEEDED_LINKS[@]}"}; do [ "$np" = "$path" ] && needed=1; done
    if [ "$needed" = 1 ]; then echo "  would link $path -> $STABLE"
    else echo "  would keep link $path -> $STABLE"; fi
  done
  exit 0
fi
mkdir -p "$STABLE_DIR" || die "cannot create $STABLE_DIR"
for path in "${LINKS[@]}"; do
  mkdir -p "$(dirname "$path")" || die "cannot create $(dirname "$path")"
done
# Back up every displaced regular file once, before staging anything: a
# backup failure leaves the old layout exactly as it was.
if [ "$STABLE_STATE" != same ] && [ -f "$STABLE" ] && [ ! -L "$STABLE" ]; then
  backup_once "$STABLE" "$BACKUP"
fi
for path in ${NEEDED_LINKS[@]+"${NEEDED_LINKS[@]}"}; do
  if [ -f "$path" ] && [ ! -L "$path" ]; then backup_once "$path" "$path.bak-braind"; fi
done
if [ "$STABLE_STATE" != same ]; then
  STAGED_STABLE="$(mktemp "$STABLE_DIR/.AGENTS.md.braind-XXXXXX")" \
    || die "cannot stage the replacement in $STABLE_DIR; the previous $STABLE is untouched"
  cp -- "$SOURCE" "$STAGED_STABLE" \
    || die "cannot copy $SOURCE to the staged replacement; the previous $STABLE is untouched"
  chmod 644 "$STAGED_STABLE" \
    || die "cannot set permissions on the staged replacement; the previous $STABLE is untouched"
  staged_digest="$(digest "$STAGED_STABLE")" && [ "$staged_digest" = "$SRC_DIGEST" ] \
    || die "the staged replacement does not hash to the source digest; the previous $STABLE is untouched"
fi
# The marker is staged before anything is published and published by
# same-directory rename, so no failure can truncate the old marker or
# its aliases — install already refused an aliased marker in preflight.
STAGED_MARKER="$(mktemp "$STABLE_DIR/.AGENTS.md.braind-marker-XXXXXX")" \
  || die "cannot stage the install record in $STABLE_DIR; the previous $STABLE and record are untouched"
write_marker "$SRC_DIGEST" >"$STAGED_MARKER" \
  || die "cannot write the staged install record; the previous $STABLE and record are untouched"
chmod 644 "$STAGED_MARKER" \
  || die "cannot set permissions on the staged install record; the previous $STABLE and record are untouched"
for path in ${NEEDED_LINKS[@]+"${NEEDED_LINKS[@]}"}; do
  parent="$(dirname "$path")"
  staged_link="$(mktemp "$parent/.braind-link-XXXXXX")" \
    || die "cannot stage a link in $parent; nothing has been published"
  STAGED_LINKS+=("$staged_link")
  rm -f "$staged_link" || die "cannot clear the staged link name in $parent; nothing has been published"
  ln -s -- "$STABLE" "$staged_link" || die "cannot stage the symlink for $path; nothing has been published"
done
if [ "$STABLE_STATE" != same ]; then
  RB_STABLE="$(make_replica "$STABLE")" \
    || die "cannot replicate the prior $STABLE for rollback; nothing has been published"
fi
RB_MARKER="$(make_replica "$MARKER")" \
  || die "cannot replicate the prior install record for rollback; nothing has been published"
for path in ${NEEDED_LINKS[@]+"${NEEDED_LINKS[@]}"}; do
  replica="$(make_replica "$path")" \
    || die "cannot replicate the prior $path for rollback; nothing has been published"
  RB_LINKS+=("$replica")
done
# --- publish: stable, links, marker last; any failure rolls back -------------
pub_fail=
PUBLISHING=1   # until COMMITTED (or the rollback below), on_exit owns rollback
if [ "$STABLE_STATE" != same ]; then
  PUB_STABLE=1
  rename_exact "$STAGED_STABLE" "$STABLE" || pub_fail="cannot publish the staged replacement at $STABLE"
  if [ -z "$pub_fail" ]; then STAGED_STABLE=; fi
fi
if [ -z "$pub_fail" ]; then
  for ((i=0; i<${#NEEDED_LINKS[@]}; i++)); do
    path="${NEEDED_LINKS[i]}"
    ATTEMPTED_LINKS+=("$i")
    if [ -d "$path" ] && [ ! -L "$path" ]; then
      pub_fail="$path became a directory during install; refusing to replace it"; break
    fi
    if rename_exact "${STAGED_LINKS[i]}" "$path"; then STAGED_LINKS[i]=
    else pub_fail="cannot publish the symlink at $path"; break; fi
  done
fi
if [ -z "$pub_fail" ]; then
  PUB_MARKER=1
  rename_exact "$STAGED_MARKER" "$MARKER" || pub_fail="cannot publish the install record at $MARKER"
  if [ -z "$pub_fail" ]; then STAGED_MARKER=; fi
fi
if [ -n "$pub_fail" ]; then
  trap '' TERM INT HUP
  PUBLISHING=0   # this rollback runs once; on_exit must not repeat it
  if rollback_publication; then
    die "$pub_fail; the previous stable file, install record and links were restored"
  else
    die "$pub_fail; and restoring the previous layout ALSO failed — inspect $STABLE, $MARKER and the harness links by hand"
  fi
fi
# Committed: on_exit only drops the rollback replicas from here (the
# success messages below stay past the point of no return). Ignore
# catchable signals from this point, so the short post-commit cleanup
# in on_exit always removes every replica and this run reports the
# success it already published rather than exiting 143/130/129. The
# ignore is installed BEFORE the committed mark: publication has
# already succeeded, so a signal in that gap must not be able to turn
# this success into a reported failure either.
trap '' TERM INT HUP
COMMITTED=1 PUBLISHING=0
if [ "$STABLE_STATE" != same ]; then say "installed $SOURCE -> $STABLE"
else say "keeping $STABLE (already byte-identical)"; fi
for path in ${NEEDED_LINKS[@]+"${NEEDED_LINKS[@]}"}; do say "linked $path -> $STABLE"; done
say "done"

