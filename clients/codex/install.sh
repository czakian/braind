#!/usr/bin/env bash
# Install braind's Codex client into $CODEX_HOME (default ~/.codex),
# staged exactly as the item-21 regression protocol's canary stages, so
# a regression revert is one command per stage:
#
#   stage 1 (default)   the nine skills -> $CODEX_HOME/skills/ (copies;
#                       C1 proved codex-cli 0.171.0 reads that root),
#                       plus the shipped braind-agent agent
#                       (agents/braind-agent.toml -> $CODEX_HOME/agents/)
#   stage 2 (--hooks)   + the SessionStart hook merged into
#                       $CODEX_HOME/hooks.json (the ONE canonical form;
#                       an inline [hooks] TOML table beside it would
#                       fire every hook twice — C1)
#   stage 3 (--hooks --stop-hook)
#                       + the Stop learn-sweep IFF item 31 shipped it.
#                       Item 31 was DROPPED as the early-learning floor
#                       (zero captures in the C5a spike), so today this
#                       is refused before anything is written.
#
#   clients/codex/install.sh [--dry-run] [--force] [--hooks [--stop-hook]]
#   clients/codex/install.sh --uninstall [--stage 1|2|3]
#
# Guarantees (muse installer 74cd rules, adapted): only exact
# installer-owned identities are replaced/removed — skill/agent copies
# are digest-tracked in $CODEX_HOME/.braind-codex-manifest.json (an
# edited or unmanaged destination is REFUSED, never clobbered, unless
# --force; a pre-existing byte-identical unowned copy is left in place
# and UNOWNED, so install+revert preserves it; ownership intent is
# recorded in the manifest's pending map BEFORE each payload becomes
# visible, so a crash before the manifest settles is recoverable by
# retry or revert; uninstall removes ONLY a manifest entry whose
# bytes match its recorded digest exactly, so unowned copies survive;
# the whole load-through-settle/uninstall sequence is serialized by a
# stable never-unlinked home manifest lock (plus a common home lock
# held across the full public operation, so phases cannot interleave),
# destinations are confined to skills//agents/ (manifest keys are
# validated; symlinked parents, dangling/symlink leaves and special
# files are refused by type, never followed or read), hook entries
# match literally as one supported literal shell spelling of the
# absolute normalized path under clients/codex/hooks/scripts/
# (shell expressions ($vars, globs), wrappers, relative/double-slash
# and near-miss lookalikes are foreign and kept; only identities of
# the selected stage that THIS checkout ships are ever stripped).
# hooks.json writes are compare-and-replace against the checked
# bytes (staged temp + no-overwrite link, a present target first
# displaced and digest-verified so a later user save wins, mode
# preserved, stable never-unlinked advisory lock opened without
# following symlinks and verified regular, with all rollback state
# read only after it is held, + content recheck; ANY hooks.json or
# lock-path symlink is refused before stage 1 publishes, never
# followed, so it can never alias or create AGENTS.md or the
# installer's own records), hook ownership comes from the install-time
# record in .braind-codex-hooks-state.json (original presence,
# published digest, recorded commands, installer-appended groups,
# registrations explicitly recorded as NOT owned (protected, per
# occurrence — retirement never reactivates the destructive path
# fallback while hooks.json exists); intent is written BEFORE
# hooks.json is published and interrupted recovery reconciles the
# prior owned entries against the surviving file; the COMPLETE
# record — pending prior state included — is validated WHOLE
# before any mutation (a partial record grants no authority); a
# recorded identity owns the ONE unprotected occurrence its
# recorded group metadata identifies — duplicates it cannot
# distinguish refuse before mutation) — never from the
# current checkout's snippet — so cross-version revert works (a v1
# marker, and an e138779-era pre-legacy_v1/backup_owed record whose
# shape proves that origin, carry creation ownership — direct
# rollback and v1-to-v2 upgrade alike — only for provably pristine
# shipped-legacy output; a missing backup_owed is owed-unknown, not
# false; otherwise preserved, limitation reported), a user
# replacement is kept, and reverting a stage that owns nothing is a
# true no-op. An installer-created file or group with
# user-authored edits stops being installer-owned at the first
# divergence from its recorded digest/group base; an absent target
# retires the reverted stage's record so a later user file starts a
# new baseline. The first pre-hooks backup
# (hooks.json.bak-braind-hooks) is published atomically (complete temp
# + no-overwrite link) once and never overwritten, only when first
# modifying a pre-existing user configuration — never for an
# installer-created file — and a hooks.json THIS installer created is
# removed again on revert, restoring its original absence. Removing
# a registration retains its empty group slot where a following
# foreign group needs its index, and removes or reuses an
# installer-appended trailing slot so cycles do not accumulate empty
# groups; an unavoidable in-group index shift names the affected
# foreign hook and the /hooks re-review step. File identity is
# content+provenance, never filename alone (1de6t8): only a
# displaced document the pending intent records (name + inode) is
# ever reconciled, ownership retires only on a verified surviving
# document, a protected registration edited into the owned form
# stays undeletable-by-us, publication failure always leaves a
# valid hooks.json in place, recovery verifies the displaced
# document before settling an exchange, and a stale protected
# record never substitutes for current template validation.
# Turn-3 (9f8ct3): a byte-identical replacement inode keeps its
# own registration; missing identity fields refuse, never
# authorize; legacy rollback obeys the same rules (historical
# bytes derived independently, edited documents preserved in
# full, ambiguous duplicates refuse); settlement is verified
# across the record write/deletion; a failed exchange persists
# its recovery copy and never settles unreconciled; staged-temp
# identity is enforced by displace-then-verify at unlink;
# stage-1 restores are renameat2 no-replace; the one-time backup
# is retracted unless a publish succeeds; directory creation
# and pruning bind identity atomically (staged mkdir + fd
# identity + no-replace place; displace-verify-rmdir prune).
# Ownership is complete-record + current-bytes + provenance only
# (9f8c): a lone command match, hook shape, a partial name-only
# record and a byte-identical replacement inode each prove
# nothing; two exact occurrences are ambiguous and refuse; an
# existing hooks.json is never unlinked without an atomic
# exchange; known-unpublished failures cancel their intent;
# recovery reconciles the displaced document on every branch;
# rollback retirement re-verifies a fresh read; and stage-1
# pruning requires the very directory inode mkdir created.
# --dry-run: none.
#
# This installer writes no AGENTS.md anywhere: ~/.codex/AGENTS.md
# symlinks the shared ~/.agents/AGENTS.md and the bootstrap item owns
# that layer. MCP registration is not duplicated here either: the
# repo root install.sh prints the `codex mcp add brains ...` line.
#
# HOOK TRUST IS HUMAN-OWNED: a merged hook is INACTIVE until the user
# reviews and trusts its definition via /hooks in an interactive
# Codex session. This installer never grants trust and never
# instructs --dangerously-bypass-hook-trust for live use (scratch
# probes only); its output ends with the /hooks step and a scratch
# verify command instead of claiming the hooks work.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO="$(cd "$ROOT/../.." && pwd)"
if [ "${CODEX_HOME+x}" = x ] && [ -z "$CODEX_HOME" ]; then
  echo "codex install: CODEX_HOME is set but empty — refusing (an empty value must never fall back to the live ~/.codex)" >&2
  exit 2
fi
CODEX_HOME="${CODEX_HOME:-$HOME/.codex}"
DRY=0; FORCE=0; HOOKS=0; STOP_HOOK=0; UNINSTALL=0; STAGE=""
while [ $# -gt 0 ]; do
  case "$1" in
    --dry-run) DRY=1; shift ;;
    --force) FORCE=1; shift ;;
    --hooks) HOOKS=1; shift ;;
    --stop-hook) STOP_HOOK=1; shift ;;
    --uninstall) UNINSTALL=1; shift ;;
    --stage) STAGE="${2:?--stage needs a number}"; shift 2 ;;
    -h|--help) sed -n '2,105p' "$0"; exit 0 ;;
    *) echo "codex install: unknown option $1" >&2; exit 2 ;;
  esac
done
case "$STAGE" in ""|1|2|3) ;; *) echo "codex install: --stage must be 1, 2 or 3" >&2; exit 2 ;; esac
if [ "$STOP_HOOK" = 1 ] && [ "$HOOKS" = 0 ]; then
  echo "codex install: --stop-hook requires --hooks" >&2; exit 2
fi
if [ "$UNINSTALL" = 1 ] && { [ "$HOOKS" = 1 ] || [ "$STOP_HOOK" = 1 ]; }; then
  echo "codex install: --uninstall does not take --hooks/--stop-hook (use --stage)" >&2; exit 2
fi
# Stage 3 exists only if item 31 shipped a Stop sweep: script on disk
# AND a Stop entry in the canonical snippet. Refuse BEFORE any write.
if { [ "$STOP_HOOK" = 1 ] || [ "$STAGE" = 3 ]; } && [ "$UNINSTALL" = 0 ]; then
  if [ ! -f "$ROOT/hooks/scripts/braind-stop-sweep.sh" ] \
     || ! grep -q '"Stop"' "$ROOT/hooks/hooks.json"; then
    echo "codex install: no Stop hook ships — item 31 closed as the early-learning floor (C5a spike: zero captures); stage 3 is unavailable" >&2
    exit 2
  fi
fi
WANT_STAGE=1
[ "$HOOKS" = 1 ] && WANT_STAGE=2
[ "$STOP_HOOK" = 1 ] && WANT_STAGE=3
[ -n "$STAGE" ] && [ "$UNINSTALL" = 0 ] && WANT_STAGE="$STAGE"

say() { printf '\033[1m[codex install]\033[0m %s\n' "$*"; }

# Combined-install preflight (b55f t2-1): a hooks.json symlink is refused
# BEFORE stage 1 publishes anything, whatever it points at — an in-home
# target could otherwise create/alias AGENTS.md or installer records.
hooks_target_preflight() {
  [ "$DRY" = 1 ] && return 0
  python3 - "$CODEX_HOME/hooks.json" "$CODEX_HOME/hooks.json.braind-lock" <<'PY'
import os, stat, sys
p = sys.argv[1]
if os.path.islink(p):
    print(f"codex install: {p} is a symlink; refusing to follow any "
          "hooks.json symlink (replace it with a regular file)", file=sys.stderr)
    raise SystemExit(1)
if os.path.lexists(p) and not stat.S_ISREG(os.lstat(p).st_mode):
    print(f"codex install: {p} is not a regular file; refusing", file=sys.stderr)
    raise SystemExit(1)
# The lock path gets the same treatment BEFORE stage 1 (b55f t3-3): a
# dangling lock symlink must never be opened with O_CREAT, or acquiring
# the lock could create its target (e.g. an absent AGENTS.md).
lock = sys.argv[2]
if os.path.islink(lock):
    print(f"codex install: {lock} is a symlink; refusing to open the "
          "hooks lock through any symlink (replace it with a regular file)",
          file=sys.stderr)
    raise SystemExit(1)
if os.path.lexists(lock) and not stat.S_ISREG(os.lstat(lock).st_mode):
    print(f"codex install: {lock} is not a regular file; refusing", file=sys.stderr)
    raise SystemExit(1)
PY
}

# Whole-operation home lock (b55f t5-4): each phase already holds its
# own lock (manifest / hooks), but a combined install and a full
# uninstall could still interleave BETWEEN phases and both succeed
# with a hooks-only residue matching neither serial order. One
# common lock is therefore held on fd 9 from before the first phase
# until this script exits — for combined AND single-stage commands
# alike, so every public operation on a home serializes as a whole.
# The lock is taken on the home DIRECTORY descriptor itself (root
# installer's pattern, b55f t6-5): opening an existing directory
# read-only creates nothing and follows no lock-path symlink, the
# descriptor bash locks is the very one validated (no reopen
# window), and a directory inode can never be hardlinked to alias a
# regular-file phase lock (the old separate home-lock file could,
# deadlocking the phase child on its parent's lock). The lock is
# taken with the flock executable when present, else Python fcntl
# on the same descriptor (b55f t6-6, root installer fallback).
# --dry-run takes no lock. An uninstall against a home that does
# not exist has no descriptor to lock and must never run its phases
# unlocked (b55f t6-4): the dispatcher makes it a terminal success
# before any phase; an existing but unusable home is refused here.
acquire_home_lock() {
  [ "$DRY" = 1 ] && return 0
  # Refuse before any phase publishes if the home path is unusable
  # (lexists, dangling symlinks included, but is not a directory).
  if { [ -e "$CODEX_HOME" ] || [ -L "$CODEX_HOME" ]; } && [ ! -d "$CODEX_HOME" ]; then
    echo "codex install: $CODEX_HOME exists and is not a directory" >&2
    exit 1
  fi
  if [ "$UNINSTALL" = 0 ]; then
    mkdir -p "$CODEX_HOME" 2>/dev/null || true
  fi
  exec 9<"$CODEX_HOME" || { echo "codex install: cannot open $CODEX_HOME for the home lock" >&2; exit 1; }
  if command -v flock >/dev/null 2>&1 && flock -x 9; then
    return 0
  fi
  python3 -c 'import fcntl; fcntl.flock(9, fcntl.LOCK_EX)' 9>&9 2>/dev/null \
    || { echo "codex install: cannot take the home lock on $CODEX_HOME (need flock or python3 fcntl)" >&2; exit 1; }
}

# ---- stage 1: digest-safe skill/agent copies -------------------------
stage1() { # mode(install|uninstall)
  local mode="$1"
  if [ "$DRY" = 1 ]; then
    echo "  would $mode stage 1: $ROOT/skills/* -> $CODEX_HOME/skills/ (digest-safe copies)"
    [ -d "$ROOT/agents" ] && echo "  would $mode stage 1: $ROOT/agents/*.toml -> $CODEX_HOME/agents/"
    return 0
  fi
  python3 - "$mode" "$ROOT" "$CODEX_HOME" "$FORCE" <<'PY'
import hashlib, json, os, re, stat, sys, tempfile
mode, root, home, force = sys.argv[1:5]
home = os.path.abspath(home)
force = force == "1"
manifest_path = os.path.join(home, ".braind-codex-manifest.json")

def sha(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()

def atomic_write(path, data, mode_bits=0o644):
    d = os.path.dirname(path)
    os.makedirs(d, exist_ok=True)
    fd, tmp = tempfile.mkstemp(dir=d, prefix=".braind-", suffix=".tmp")
    try:
        with os.fdopen(fd, "wb") as f:
            f.write(data); f.flush(); os.fsync(f.fileno())
        os.chmod(tmp, mode_bits)
        os.replace(tmp, path)
    except BaseException:
        try: os.unlink(tmp)
        except OSError: pass
        raise

def stage_payload(path, data, mode_bits=0o644, stage_dir=None):
    """Write the complete payload to a staged temp and return its
    path, still invisible at the destination name. The caller
    records the staged temp's [st_dev, st_ino] in the pending
    manifest BEFORE publishing it (1de6t6-6): the link or exchange
    below moves that very inode to the destination, so recovery
    can tell a payload this installer actually linked from an
    independently copied byte-identical file. The stage dir is the
    destination's deepest EXISTING ancestor (the caller creates
    any missing parents only after the intent is recorded, and
    directories created inside that ancestor share its filesystem,
    so the link/exchange never crosses devices)."""
    d = stage_dir or os.path.dirname(path)
    fd, tmp = tempfile.mkstemp(dir=d, prefix=".braind-", suffix=".tmp")
    try:
        with os.fdopen(fd, "wb") as f:
            f.write(data); f.flush(); os.fsync(f.fileno())
        os.chmod(tmp, mode_bits)
    except BaseException:
        try: os.unlink(tmp)
        except OSError: pass
        raise
    return tmp

def publish_staged_new(path, tmp):
    """Publish a staged temp to an expected-ABSENT destination
    (1de6t4-5): link fails if a file has appeared since the
    destination was checked — a file that races in is user
    content, never overwritten. The temp NAME is always ours to
    unlink: on success the destination hardlink keeps the inode."""
    try:
        os.link(tmp, path)
    finally:
        try: os.unlink(tmp)
        except OSError: pass

def _preserve_displaced(tmp, path, why):
    """Keep user bytes that ended up at the temp path in a named
    recovery copy (1de6t6-5): only a file verified disposable may
    ever be unlinked, so a failed restore or a newer intervening
    edit moves to <path>.braind-recovered instead of being lost."""
    rec = path + ".braind-recovered"
    _n = 1
    while os.path.lexists(rec):
        rec = f"{path}.braind-recovered.{_n}"
        _n += 1
    try:
        os.rename(tmp, rec)
    except OSError:
        rec = tmp
    print(f"codex install: {why}; the displaced user bytes are "
          f"preserved at {rec} (recovery copy — move it back to "
          f"{path} to restore them)", file=sys.stderr)
    return rec

def _renameat2_s1(a, b, flags):
    """One renameat2 call: flags 2 exchanges two pathnames, flags 1
    renames only onto an absent name — the check and the act are the
    same syscall, so no concurrent save can slip between them."""
    import ctypes, platform
    _num = {"x86_64": 316, "amd64": 316, "aarch64": 276,
            "arm64": 276, "i386": 353, "i686": 353}.get(
                platform.machine())
    if _num is None:
        raise OSError("renameat2 unavailable on this platform")
    try:
        _libc = ctypes.CDLL(None, use_errno=True)
        _libc.syscall.restype = ctypes.c_long
        _r = _libc.syscall(_num, -100, os.fsencode(a), -100,
                           os.fsencode(b), flags)
    except OSError:
        raise
    except Exception as _ex:
        raise OSError(f"renameat2 unavailable: {_ex}")
    if _r != 0:
        _e = ctypes.get_errno()
        raise OSError(_e, os.strerror(_e))

def _rename_exchange(a, b):
    """Atomically exchange two pathnames (renameat2 RENAME_EXCHANGE)."""
    _renameat2_s1(a, b, 2)

def _rename_noreplace_s1(a, b):
    _renameat2_s1(a, b, 1)  # RENAME_NOREPLACE

def _displace_to_temp(path):
    """Rename path onto a fresh displaced temp in its directory and
    return that temp: the bytes actually displaced — whatever a
    concurrent save put there — are what callers verify, never an
    earlier observation of the pathname (1de6t7-5)."""
    fd, disp = tempfile.mkstemp(dir=os.path.dirname(path),
                                 prefix=".braind-displaced-",
                                 suffix=".tmp")
    os.close(fd)  # our empty placeholder; the rename replaces it
    try:
        os.rename(path, disp)
    except BaseException:
        try: os.unlink(disp)
        except OSError: pass
        raise
    return disp

def _restore_displaced_file(disp, path, why):
    """Link displaced bytes back no-overwrite. When a newer save
    already occupies path, that save wins and the displaced bytes
    move to a reported recovery copy instead of being lost. A link
    FAILURE falls back to a renameat2 NOREPLACE rename (9f8ct3-7):
    the absence check and the rename are one syscall, so a save
    arriving in between is never overwritten the way an
    existence-check-then-rename sequence allowed. Publication
    failure must never strand the original bytes outside a
    reported pathname."""
    try:
        os.link(disp, path)
    except FileExistsError:
        _preserve_displaced(disp, path, why)
        return
    except OSError:
        try:
            _rename_noreplace_s1(disp, path)
            return
        except OSError:
            pass
        _preserve_displaced(disp, path, why)
        return
    try: os.unlink(disp)
    except OSError: pass

def _regular_sha(path):
    try:
        return sha(path) if stat.S_ISREG(
            os.lstat(path).st_mode) else None
    except OSError:
        return None

def _fallback_replace_staged(path, tmp, expected_sha):
    """No-exchange compare-and-replace (1de6t7-5): see
    atomic_replace_staged. The staged temp always holds our own
    bytes here, so the caller's cleanup may unlink it."""
    try:
        disp = _displace_to_temp(path)
    except OSError:
        return False
    if _regular_sha(disp) != expected_sha:
        _restore_displaced_file(
            disp, path,
            f"a concurrent save at {path} won over the replacement")
        return False
    try:
        os.link(tmp, path)
    except OSError:
        _restore_displaced_file(
            disp, path,
            f"publishing the replacement at {path} failed after a "
            "concurrent save took the name")
        return False
    try: os.unlink(disp)  # verified old bytes being replaced
    except OSError: pass
    return True

def cas_unlink(path, expected_sha):
    """Compare-and-delete (1de6t7-5): displace the file the
    pathname actually holds, delete it only while the DISPLACED
    bytes are the recorded ones, and restore anything else
    no-overwrite. Returns True when the recorded bytes are gone
    (deleted here, or already removed by someone else)."""
    try:
        disp = _displace_to_temp(path)
    except FileNotFoundError:
        return True
    except OSError:
        return False
    if _regular_sha(disp) == expected_sha:
        try: os.unlink(disp)
        except OSError: pass
        return True
    _restore_displaced_file(
        disp, path,
        f"a concurrent save at {path} won over the uninstall")
    return False

def atomic_replace_staged(path, tmp, data_sha, expected_sha):
    """Replace an EXPECTED-PRESENT destination with a staged temp
    only while it still holds the verified bytes (1de6t5-4): the
    staged temp is atomically EXCHANGED with the destination, the
    displaced file (now at the temp path) is digest-checked, and a
    mismatch exchanges it back and reports False. The temp path's
    CONTENTS are tracked throughout (1de6t6-5): after the first
    exchange it holds displaced destination bytes, so cleanup may
    unlink it only once it is verified disposable (the confirmed
    old bytes on success, or exactly our staged bytes after a
    clean exchange-back). A failed restore exchange, or a newer
    edit saved at the destination between the exchanges, leaves
    user bytes at the temp path — those move to a reported
    recovery copy and are never consumed by cleanup. Where
    renameat2 is unavailable the fallback is ALSO compare-and-
    replace (1de6t7-5): the destination is renamed to a displaced
    path and digest-verified THERE (never a digest check followed
    by an unconditional replace of whatever occupies the name), a
    mismatch is linked back no-overwrite, and the staged bytes
    publish only by no-overwrite link — a concurrent save wins on
    every branch and displaced user bytes are preserved."""
    _disposable = True  # tmp holds exactly our staged bytes
    try:
        try:
            _rename_exchange(tmp, path)
        except OSError:
            return _fallback_replace_staged(path, tmp, expected_sha)
        _disposable = False  # tmp now holds the displaced destination
        try:
            _displaced = sha(tmp) if stat.S_ISREG(
                os.lstat(tmp).st_mode) else None
        except OSError:
            _displaced = None
        if _displaced == expected_sha:
            _disposable = True  # confirmed old bytes being replaced
            return True
        try:
            _rename_exchange(tmp, path)  # restore the displaced bytes
        except OSError as _e:
            _preserve_displaced(
                tmp, path,
                f"restoring the displaced edit at {path} failed ({_e})")
            return False
        try:
            _back = sha(tmp) if stat.S_ISREG(
                os.lstat(tmp).st_mode) else None
        except OSError:
            _back = None
        if _back == data_sha:
            _disposable = True  # exchange-back returned our own bytes
        else:
            _preserve_displaced(
                tmp, path,
                f"a newer edit at {path} arrived while the displaced "
                "edit was being restored")
        return False
    finally:
        if _disposable:
            try: os.unlink(tmp)
            except OSError: pass

# Managed sources: every file under skills/<name>/ plus agents/*.toml.
sources = {}  # dest rel path -> source abs path
skills_dir = os.path.join(root, "skills")
for name in sorted(os.listdir(skills_dir)):
    sdir = os.path.join(skills_dir, name)
    if not os.path.isdir(sdir):
        continue
    for dirpath, _dirs, files in os.walk(sdir):
        for fn in sorted(files):
            src = os.path.join(dirpath, fn)
            rel = os.path.relpath(src, root)
            sources[rel] = src
agents_dir = os.path.join(root, "agents")
if os.path.isdir(agents_dir):
    for fn in sorted(os.listdir(agents_dir)):
        if fn.endswith(".toml"):
            sources[os.path.join("agents", fn)] = os.path.join(agents_dir, fn)

def refuse(msg):
    print(f"codex install: {msg}", file=sys.stderr)
    raise SystemExit(1)

HEX64 = re.compile(r"^[0-9a-f]{64}$")
def valid_rel(rel):
    """A managed destination key: skills/<name>/<file...> or
    agents/<name>.toml, relative, no empty/dot/dotdot components.
    Anything else (../escape, AGENTS.md, absolute) can never select a
    file this installer owns (b55f F2)."""
    if not isinstance(rel, str) or rel.startswith("/") or "\\" in rel:
        return False
    parts = rel.split("/")
    if any(p in ("", ".", "..") for p in parts):
        return False
    if parts[0] == "skills":
        return len(parts) >= 3
    if parts[0] == "agents":
        return len(parts) == 2 and parts[1].endswith(".toml")
    return False

def lstat_or_none(path):
    try:
        return os.lstat(path)
    except FileNotFoundError:
        return None

def parent_problem(rel):
    """Every existing parent component under home must be a real
    directory — a symlinked parent would redirect writes/unlinks
    outside the managed trees, a non-directory blocks the tree."""
    cur = home
    for part in rel.split("/")[:-1]:
        cur = os.path.join(cur, part)
        st = lstat_or_none(cur)
        if st is None:
            return None
        if stat.S_ISLNK(st.st_mode):
            return f"{cur} is a symlink; refusing to operate through it"
        if not stat.S_ISDIR(st.st_mode):
            return f"{cur} is not a directory"
    return None

def leaf_problem(dst):
    """A present leaf (lexists, so a dangling symlink counts) must be
    a regular file before anyone hashes or replaces it — symlinks
    and special files (FIFO &c) are user nodes, never read."""
    st = lstat_or_none(dst)
    if st is None:
        return None
    if stat.S_ISLNK(st.st_mode):
        return f"{dst} is a symlink; refusing to follow or replace it"
    if not stat.S_ISREG(st.st_mode):
        return f"{dst} is not a regular file; refusing to read or replace it"
    return None

home_st = lstat_or_none(home)
if home_st is not None and not stat.S_ISDIR(home_st.st_mode) \
        and not (stat.S_ISLNK(home_st.st_mode) and os.path.isdir(home)):
    refuse(f"{home} exists and is not a directory")
if mode == "uninstall" and home_st is None:
    print(f"stage 1: no manifest in {home}; nothing is installer-owned, removed nothing")
    sys.exit(0)

# Serialize stage 1 from manifest load through recovery, publication
# and uninstall (b55f t3-2): the pending record alone lets a second
# successful installer republish a whole manifest from a stale
# snapshot, orphaning the first installer's files. The lock is a
# stable never-unlinked file in the selected home, opened without
# following symlinks (b55f t3-3: O_CREAT through a dangling symlink
# could create its target, e.g. an absent AGENTS.md) and verified
# regular before use; it is held until this process exits.
import fcntl
if mode == "install":
    os.makedirs(home, exist_ok=True)
manifest_lock_path = os.path.join(home, ".braind-codex-manifest.lock")
try:
    manifest_lock_fd = os.open(
        manifest_lock_path,
        os.O_CREAT | os.O_RDWR | getattr(os, "O_NOFOLLOW", 0), 0o644)
except OSError as e:
    refuse(f"{manifest_lock_path} cannot be opened safely ({e}); refusing "
           "to acquire the stage-1 lock through a symlink or special file")
if not stat.S_ISREG(os.fstat(manifest_lock_fd).st_mode):
    os.close(manifest_lock_fd)
    refuse(f"{manifest_lock_path} is not a regular file; refusing to use it as the stage-1 lock")
fcntl.flock(manifest_lock_fd, fcntl.LOCK_EX)

manifest = {}
pending = {}
created_dirs = {}  # rel -> [st_dev, st_ino] of the created directory inode, or None for a legacy pathname-only record (no pruning authority, 9f8c-10)
manifest_present = False
if os.path.lexists(manifest_path):
    mst = lstat_or_none(manifest_path)
    if mst is None or not stat.S_ISREG(mst.st_mode):
        refuse(f"{manifest_path} is not a regular file; refusing to read it")
    try:
        with open(manifest_path, encoding="utf-8") as f:
            mdoc = json.load(f)
    except (OSError, ValueError) as e:
        refuse(f"{manifest_path} is unreadable/invalid JSON ({e}); refusing")
    if not isinstance(mdoc, dict) or not isinstance(mdoc.get("files"), dict):
        refuse(f"{manifest_path} has no object 'files' map; refusing")
    manifest = mdoc["files"]
    manifest_present = True
    bad = [r for r, v in manifest.items()
           if not valid_rel(r) or not (isinstance(v, str) and HEX64.match(v))]
    if bad:
        refuse("manifest keys outside the managed skills//agents/ trees "
               f"or with bad digests: {sorted(bad)} — refusing before "
               "touching anything (fix or remove the manifest)")
    _cd = mdoc.get("created_dirs", [])
    def _valid_dir(rel):
        if not isinstance(rel, str) or rel.startswith("/") or "\\" in rel:
            return False
        parts = rel.split("/")
        if any(p in ("", ".", "..") for p in parts):
            return False
        return (parts[0] == "skills" and len(parts) >= 1) \
            or parts == ["agents"]
    # Two record forms (9f8c-10): a legacy bare pathname (kept, but
    # it grants no pruning authority — creation of the original
    # directory does not prove the directory now at that name is the
    # same one) and the current form binding the pathname to the
    # [st_dev, st_ino] of the directory the mkdir actually created.
    def _cd_parse(d):
        if isinstance(d, str):
            return (d, None) if _valid_dir(d) else None
        if isinstance(d, dict) and set(d) == {"path", "id"} \
                and _valid_dir(d.get("path")) \
                and isinstance(d.get("id"), list) and len(d["id"]) == 2 \
                and all(type(x) is int and x >= 0 for x in d["id"]):
            return (d["path"], list(d["id"]))
        return None
    _cdp = [_cd_parse(d) for d in _cd] if isinstance(_cd, list) else [None]
    if any(p is None for p in _cdp) \
            or len({p[0] for p in _cdp}) != len(_cdp):
        refuse("manifest 'created_dirs' records are malformed — refusing "
               "before touching anything (fix or remove the manifest)")
    created_dirs = dict(_cdp)
    pending = mdoc.get("pending", {})
    def _pend_ok(v):
        return isinstance(v, dict) \
            and isinstance(v.get("sha256"), str) and HEX64.match(v["sha256"]) \
            and isinstance(v.get("prior_exists"), bool) \
            and (v.get("prior_sha256") is None
                 or (isinstance(v.get("prior_sha256"), str)
                     and HEX64.match(v["prior_sha256"]))) \
            and (v.get("staged_file_id") is None
                 or (isinstance(v.get("staged_file_id"), list)
                     and len(v["staged_file_id"]) == 2
                     and all(type(x) is int and x >= 0
                             for x in v["staged_file_id"])))
    if not isinstance(pending, dict) or any(
            not valid_rel(r) or not _pend_ok(v) for r, v in pending.items()):
        refuse("manifest 'pending' records are malformed — refusing before "
               "touching anything (fix or remove the manifest)")

# Ownership intent is recorded BEFORE each payload becomes visible
# (b55f t2-4): pending[rel] carries the expected digest and the prior
# state, so a crash between publishing the payload and settling the
# manifest is recoverable on the next run, whichever way it goes.
def publish_manifest(files, pending=None):
    doc = {"files": dict(sorted(files.items()))}
    if created_dirs:
        # Only directories recorded here may be pruned on rollback
        # (1de6-8): pre-existing empty directories are the user's.
        # Identity-bound entries write {path, id}; a legacy
        # pathname-only entry round-trips as a bare string and
        # never gains pruning authority (9f8c-10).
        doc["created_dirs"] = [
            {"path": r, "id": created_dirs[r]}
            if created_dirs[r] is not None else r
            for r in sorted(created_dirs)]
    if pending:
        doc["pending"] = {r: pending[r] for r in sorted(pending)}
    atomic_write(manifest_path, (json.dumps(doc, indent=2) + "\n").encode())

def create_parent_dirs(rel):
    """Create rel's parents one at a time and return ONLY the
    directories whose creation actually succeeded here (1de6t3-6):
    ownership derives from the creation act, never from having
    observed the path absent beforehand or present afterwards.
    The identity is bound atomically (9f8ct3-9): each directory is
    first created at a unique staging name in its parent, its
    [st_dev, st_ino] is taken by fstat of an opened descriptor,
    and a renameat2 NOREPLACE rename then moves exactly that
    inode to the final name — a directory swapped in at the final
    name in the old mkdir-then-lstat window can never be recorded
    as installer-created. Where no-replace rename is unavailable
    the directory is still created, but unclaimed: no identity
    proof, no pruning authority."""
    made = []
    parts = rel.split("/")[:-1]
    cur = home
    for _i, part in enumerate(parts, 1):
        _parent = cur
        cur = os.path.join(cur, part)
        _staging = None
        for _attempt in range(64):
            _cand = os.path.join(
                _parent, ".braind-dir-" + os.urandom(6).hex() + ".tmp")
            try:
                os.mkdir(_cand)
                _staging = _cand
                break
            except FileExistsError:
                continue
            except OSError:
                break
        _placed = False
        _sid = None
        if _staging is not None:
            try:
                _fd = os.open(_staging, os.O_RDONLY
                              | getattr(os, "O_DIRECTORY", 0))
                try:
                    _fst = os.fstat(_fd)
                    _sid = [_fst.st_dev, _fst.st_ino]
                finally:
                    os.close(_fd)
                _rename_noreplace_s1(_staging, cur)
                _placed = True
            except FileExistsError:
                pass
            except OSError:
                # No atomic placement: create the directory plainly
                # but claim no identity for it (never pruned).
                try:
                    os.mkdir(cur)
                except OSError:
                    pass
            if not _placed:
                try:
                    _cst = os.lstat(_staging)
                    if [_cst.st_dev, _cst.st_ino] == _sid \
                            and stat.S_ISDIR(_cst.st_mode):
                        os.rmdir(_staging)
                except OSError:
                    pass
        if _placed:
            made.append(("/".join(parts[:_i]), _sid))
            continue
        _st = lstat_or_none(cur)
        if _st is None or stat.S_ISLNK(_st.st_mode) \
                or not stat.S_ISDIR(_st.st_mode):
            refuse(f"{cur} is not a usable directory; refusing to "
                   "publish through it")
    return made

# Resolve any interrupted publish before anything else reads ownership.
_not_landed = []
for rel, pend in list(pending.items()):
    dst = os.path.join(home, rel)
    st = lstat_or_none(dst)
    cur = sha(dst) if st is not None and stat.S_ISREG(st.st_mode) else None
    # Digest equality proves CONTENT, not that this installer linked
    # the payload (1de6t6-6): interrupted after the pending record
    # but before the link, an independently copied byte-identical
    # file is the user's. Recovery claims a pending payload only
    # when the destination IS the staged inode the pending record
    # named before publication; an older record without that
    # evidence cannot distinguish the two histories and claims
    # nothing (the file is preserved as unowned on every path).
    _staged_id = pend.get("staged_file_id")
    _landed_proven = isinstance(_staged_id, list) and st is not None \
        and stat.S_ISREG(st.st_mode) \
        and [st.st_dev, st.st_ino] == list(_staged_id)
    if cur is not None and cur == pend["sha256"] and _landed_proven:
        manifest[rel] = pend["sha256"]   # payload landed: it is ours
    else:
        _not_landed.append(rel)
    # (a since-replaced payload is kept/not-ours via the recorded
    # digest rules below either way)
for rel in _not_landed:
    # The payload never landed: any created_dirs claim along its
    # path is UNCONFIRMED for THAT child (1de6t2-8) — the interrupted
    # run may have recorded the intent before creating anything, and
    # an empty directory now there may be the user's own later
    # creation. Drop the pruning authority rather than guess — but
    # only where no SETTLED owned file confirms the directory
    # (1de6t3-6): a parent a previous payload already proved (e.g.
    # skills/ for a settled skill) stays confirmed, separate from
    # this later child's pending state, so rollback still prunes it.
    _pp = rel.split("/")[:-1]
    for _i in range(1, len(_pp) + 1):
        _drel = "/".join(_pp[:_i])
        if any(_m.startswith(_drel + "/") for _m in manifest):
            continue
        created_dirs.pop(_drel, None)

if mode == "install":
    # Preflight EVERY destination before writing anything (b55f F2/F6):
    # node types along each path, then digest conflicts. An edited
    # (dest != manifest record) or unmanaged (dest exists, no record,
    # dest != source) destination refuses the whole run with nothing
    # published — a partial tree outside the manifest cannot occur.
    problems, conflicts = [], []
    for rel, src in sorted(sources.items()):
        dst = os.path.join(home, rel)
        prob = parent_problem(rel) or leaf_problem(dst)
        if prob:
            problems.append(prob)
            continue
        if lstat_or_none(dst) is None:
            continue
        cur, want = sha(dst), sha(src)
        if cur == want or cur == manifest.get(rel) or force:
            continue
        conflicts.append(rel)
    for prob in problems:
        print(f"codex install: {prob}", file=sys.stderr)
    for rel in conflicts:
        print(f"codex install: refusing to clobber edited/unmanaged {rel} "
              f"in {home} (rerun with --force to replace)", file=sys.stderr)
    if problems or conflicts:
        raise SystemExit(1)
    new_manifest = dict(manifest)
    for rel, src in sorted(sources.items()):
        dst = os.path.join(home, rel)
        with open(src, "rb") as f:
            data = f.read()
        want = hashlib.sha256(data).hexdigest()
        # Re-verify at WRITE time, not only in preflight (1de6t4-5):
        # a destination that appears or changes after preflight is
        # user content, and the managed-digest/force decision is
        # reapplied to the `prior` bytes actually observed here
        # before any intent for this file is published.
        prob = parent_problem(rel) or leaf_problem(dst)
        if prob:
            refuse(prob)
        st = lstat_or_none(dst)
        prior = sha(dst) if st is not None else None
        if st is not None and prior != want \
                and prior != manifest.get(rel) and not force:
            refuse(f"refusing to clobber edited/unmanaged {rel} in "
                   f"{home} — its current bytes appeared or changed "
                   "after preflight, or were never digest-owned "
                   "(rerun with --force to replace)")
        # A pre-existing byte-identical copy that is not digest-owned
        # is NOT ours (b55f t2-2): leave it in place and unowned so a
        # later revert preserves it. (--force explicitly claims it.)
        if prior == want and manifest.get(rel) != want and not force:
            new_manifest.pop(rel, None)
            print(f"kept pre-existing identical, unowned: {rel}")
            continue
        if prior == want and manifest.get(rel) == want:
            new_manifest[rel] = want
            continue
        bits = st.st_mode & 0o7777 if st is not None else 0o644
        # Parent directories are recorded only from mkdirs THIS run
        # actually performed (1de6t3-6): created_dirs is CONFIRMED
        # creation, never a before-absent/after-present observation,
        # and an intent published before the write must never carry
        # pruning authority over a directory another process (the
        # user) created in the window.
        # Stage the payload FIRST (invisible at the destination) and
        # record recoverable intent — the staged inode included —
        # BEFORE the payload becomes visible (b55f t2-4, 1de6t6-6),
        # then settle it after every single file (b55f F6). Missing
        # parents are still created only AFTER the intent lands
        # (the created_dirs rule above), so the temp stages in the
        # deepest directory that already exists.
        _stage_dir = os.path.dirname(dst)
        while not os.path.isdir(_stage_dir):
            _stage_dir = os.path.dirname(_stage_dir)
        _staged_tmp = stage_payload(dst, data, bits, _stage_dir)
        _tst = os.lstat(_staged_tmp)
        pend = {"sha256": want, "prior_exists": st is not None,
                "prior_sha256": prior,
                "staged_file_id": [_tst.st_dev, _tst.st_ino]}
        try:
            publish_manifest(new_manifest, {rel: pend})
        except BaseException:
            try: os.unlink(_staged_tmp)
            except OSError: pass
            raise
        _made_dirs = create_parent_dirs(rel)
        if st is None:
            # Expected-absent: publication itself fails if a file
            # raced in after the re-verification above (1de6t4-5).
            try:
                publish_staged_new(dst, _staged_tmp)
            except FileExistsError:
                # The link proves our payload never landed, so the
                # pending claim is cancelled before refusing
                # (1de6t5-6): a left-behind intent would let a later
                # revert delete the intervening (even byte-identical)
                # user file as if the installer had published it.
                publish_manifest(new_manifest)
                refuse(f"{dst} appeared while it was being "
                       "installed; refusing to overwrite the "
                       "intervening file (rerun to reconcile it)")
        else:
            # Conditional replacement (1de6t5-4): an edit saved after
            # the checks above (the pending manifest included) is
            # detected from the displaced bytes and restored, the
            # pending claim is cancelled, and the run refuses.
            if not atomic_replace_staged(dst, _staged_tmp, want, prior):
                publish_manifest(new_manifest)
                refuse(f"{dst} changed after it was verified for "
                       "replacement (an intervening edit); "
                       "preserving the current bytes and refusing "
                       "to overwrite them (rerun to reconcile, or "
                       "--force once the edit is saved elsewhere)")
        created_dirs.update(_made_dirs)
        # Settle with the INTENDED payload digest (1de6t3-5): the
        # installer knows what it published, and hashing the
        # destination here would let an intervening user edit land
        # in the manifest as installer-owned bytes. A read-back
        # that differs is reported and the edited destination is
        # preserved as the user's (its digest mismatch keeps it
        # on every later revert).
        _dst_st = lstat_or_none(dst)
        _landed = sha(dst) if _dst_st is not None \
            and stat.S_ISREG(_dst_st.st_mode) else None
        if _landed != want:
            print(f"codex install: intervening edit at {dst}: the "
                  "destination no longer holds the bytes just "
                  "published; preserving the edited file as yours "
                  "and recording only the shipped digest",
                  file=sys.stderr)
        new_manifest[rel] = want
        publish_manifest(new_manifest)
    # Settle outs (unowned identicals popped above) even when no file
    # in this run needed a publish.
    if new_manifest != manifest or pending:
        publish_manifest(new_manifest)
    n_skills = len({r.split("/")[1] for r in sources if r.startswith("skills/")})
    n_agents = sum(1 for r in sources if r.startswith("agents/"))
    print(f"stage 1: {n_skills} skills, {n_agents} agents -> {home}")
else:  # uninstall: ONLY manifest entries at their recorded digest
    # Ownership is the manifest record, never content equality with
    # this checkout (b55f F1): no manifest => nothing here is ours,
    # and a file equal to the current source but not to its recorded
    # digest is a replacement the user installed — kept either way.
    for rel in sorted(manifest):
        prob = parent_problem(rel)
        if prob:
            refuse(prob + "; refusing to unlink through it")
    kept = []
    remaining = dict(manifest)
    for rel in sorted(manifest):
        dst = os.path.join(home, rel)
        st = lstat_or_none(dst)
        if st is None:
            remaining.pop(rel, None)
            continue
        if not stat.S_ISREG(st.st_mode):
            kept.append(rel)
            continue
        if sha(dst) == manifest[rel] \
                and cas_unlink(dst, manifest[rel]):
            remaining.pop(rel, None)
        else:
            kept.append(rel)
    # Prune ONLY directories the installer recorded creating (1de6-8),
    # deepest first, and only while empty: a pre-existing empty
    # directory (skills/learn, agents, ...) is the user's and a
    # manifest without the record grants no pruning authority.
    # The directory now at the name must BE the inode the mkdir
    # created (9f8c-10): a user-created replacement at the same
    # path, and every legacy pathname-only record, is preserved.
    for _drel in sorted(created_dirs, key=lambda p: -p.count("/")):
        _did = created_dirs.get(_drel)
        if _did is None:
            continue
        _dpath = os.path.join(home, _drel)
        _dst = lstat_or_none(_dpath)
        if _dst is None or not stat.S_ISDIR(_dst.st_mode) \
                or [_dst.st_dev, _dst.st_ino] != list(_did):
            continue
        # Identity check and removal are ONE act (9f8ct3-9): the
        # directory is first displaced by rename to a fresh name
        # (that rename moves exactly the inode occupying the path
        # at that instant), the DISPLACED inode and its emptiness
        # are verified, and only then is it removed. An empty
        # replacement arriving after the check above is displaced
        # instead, fails verification, and is restored no-replace.
        _disp = None
        for _attempt in range(64):
            _cand = os.path.join(
                os.path.dirname(_dpath),
                ".braind-dir-displaced-" + os.urandom(6).hex() + ".tmp")
            if not os.path.lexists(_cand):
                _disp = _cand
                break
        if _disp is None:
            continue
        try:
            os.rename(_dpath, _disp)
        except OSError:
            continue
        _vst = lstat_or_none(_disp)
        try:
            _empty = _vst is not None and stat.S_ISDIR(_vst.st_mode) \
                and not os.listdir(_disp)
        except OSError:
            _empty = False
        if _vst is not None \
                and [_vst.st_dev, _vst.st_ino] == list(_did) and _empty:
            try:
                os.rmdir(_disp)
                created_dirs.pop(_drel, None)
                continue
            except OSError:
                pass
        try:
            _rename_noreplace_s1(_disp, _dpath)
        except OSError:
            print(f"kept displaced directory at {_disp} (the "
                  f"directory at {_dpath} was not the recorded "
                  "installer-created inode, or not empty; move it "
                  "back manually if it is yours)", file=sys.stderr)
    for rel in kept:
        print(f"kept {rel} (not the exact bytes this installer recorded)")
    if remaining:
        publish_manifest(remaining)
    elif manifest_present:
        os.unlink(manifest_path)
    if not manifest_present:
        print(f"stage 1: no manifest in {home}; nothing is installer-owned, removed nothing")
    else:
        print("stage 1: managed copies removed" + (f"; kept {len(kept)} not-digest-exact" if kept else ""))
PY
}

# ---- stages 2/3: hooks.json merge (muse merge rules, codex tail) ------
merge_hooks() { # mode(install|uninstall), stage(2|3|all-hooks)
  local mode="$1" stage="$2"
  local target="$CODEX_HOME/hooks.json"
  if [ "$DRY" = 1 ]; then
    echo "  would $mode hooks (stage $stage): $ROOT/hooks/hooks.json -> $target (BRAIND_REPO=$REPO)"
    return 0
  fi
  python3 - "$mode" "$ROOT/hooks/hooks.json" "$target" "$REPO" "$stage" <<'PY'
import fcntl, json, os, re, shlex, stat, sys, tempfile
mode, snippet_path, target_arg, repo, stage = sys.argv[1:6]
STAGE_SCRIPTS = {"2": {"braind-session-start.sh"}, "3": {"braind-stop-sweep.sh"}}
MANAGED = set().union(*STAGE_SCRIPTS.values())
MANAGED_TAIL = ["clients", "codex", "hooks", "scripts"]
EVENT_OF = {"braind-session-start.sh": "SessionStart",
            "braind-stop-sweep.sh": "Stop"}
STAGE_OF = {n: s for s, names in STAGE_SCRIPTS.items() for n in names}
# The snippet description shipped by the v1 installer at 07414d0. A v1
# record carries only created_hooks_json, so cross-version rollback can
# restore absence only for output provably pristine from that revision
# (b55f t3-6): this exact description plus the exact one-hook template.
LEGACY_07414D0_DESCRIPTION = "braind Codex hooks — install as $CODEX_HOME/hooks.json (or a trusted repo .codex/hooks.json); $BRAIND_REPO in the command names the braind checkout root and must be replaced with the shell-quoted absolute script path (checkout paths may contain spaces/$/quotes). This hooks.json is the ONE canonical form: Codex treats hooks.json and an inline [hooks] TOML table as equivalent, and having BOTH makes every hook fire twice (C1 probe, codex-cli 0.171.0) — never ship both. HOOK TRUST: non-managed hooks are silently SKIPPED until the user reviews and trusts the hook definition via /hooks; trust persists a per-hook hash of the definition (editing the script does not invalidate it, editing this definition does). Until that review this hook does not fire at all — NEVER use --dangerously-bypass-hook-trust for live use; it is for scratch probes only, and the live trust step is the user's own /hooks review. SessionStart additionalContext delivery verified against Codex 0.171.0 fired output (developer hooks.additional_context items in rollouts; salience 3/3 hook-only codewords in the C1 scratch probe — claim effectiveness only at that measured rate). No PreCompact/PostCompact hooks: Codex gives them no additionalContext channel. SessionStart sources startup and compact fired in scratch; resume is documented and handled identically to startup by the script, not fired-proven in scratch; compact gets a distinct re-injection pointer from the script."

# What THIS checkout ships, derived from the canonical snippet (read
# in every mode): desired[script] = (event, snippet group, absolute
# hook). Stripping is confined to shipped identities of the selected
# stage (b55f F8) — a Stop registration from another checkout is
# foreign here because no Stop entry ships in this snippet.
with open(snippet_path, encoding="utf-8") as f:
    snippet_doc = json.load(f)
snippet_description = snippet_doc.get("description", "")
desired = {}
for event, groups in snippet_doc["hooks"].items():
    for grp in groups:
        for h in grp.get("hooks", []):
            try:
                toks = shlex.split(h.get("command", ""))
            except ValueError:
                toks = []
            rel = toks[0][len("$BRAIND_REPO/"):] if len(toks) == 1 \
                and toks[0].startswith("$BRAIND_REPO/") else ""
            parts = rel.split("/")
            if len(parts) != 5 or parts[:-1] != MANAGED_TAIL \
                    or parts[-1] not in MANAGED:
                raise SystemExit(f"hooks.json: unresolvable command {h.get('command')!r}")
            absolute = os.path.join(repo, rel)
            desired[parts[-1]] = (event, grp, {**h, "command": shlex.quote(absolute)})
shipped = set(desired)
if mode == "install":
    add = set()
    for s in ("2", "3"):
        if int(s) <= int(stage):
            add |= STAGE_SCRIPTS[s]
    add &= shipped
    strip = set(add)
else:
    strip = (MANAGED if stage == "all-hooks" else STAGE_SCRIPTS[stage]) & shipped
    add = set()

def _literal_token(command):
    """The validated literal absolute path a RAW command names, or
    None: a supported literal spelling only — bare-safe, shlex.quote
    output (what this installer writes), or a legacy double-quoted
    literal. shlex loses quoting, so the raw spelling is checked:
    $vars, globs and other shell expressions, wrappers/extra tokens,
    and //-leading paths (which POSIX normpath preserves) name no
    literal here even if they would resolve to one. Collision checks
    compare THESE tokens, never raw spellings, so equivalent quoting
    cannot bypass them (b55f t7-4); ownership/trust identity stays
    the raw recorded command."""
    if not isinstance(command, str) or not command.strip():
        return None
    raw = command.strip()
    try:
        tokens = shlex.split(command)
    except ValueError:
        return None
    if len(tokens) != 1:
        return None
    token = tokens[0]
    specials = set("$*?[]~`\\'\" \t\n\r;|&<>(){}#")
    bare_ok = raw == token and not (set(token) & specials)
    quoted_ok = raw == shlex.quote(token)
    dq_ok = raw == '"' + token + '"' and not (set(token) & set('$`\\"'))
    # A fully single-quoted spelling is equally literal (b55f t8-4):
    # shlex.quote returns the BARE spelling for a safe path, so the
    # quoted_eq check alone let a single-quoted relocation bypass
    # the collision guard. Inside single quotes nothing expands.
    sq_ok = raw == "'" + token + "'" and "'" not in token
    if not (bare_ok or quoted_ok or dq_ok or sq_ok):
        return None
    if not os.path.isabs(token) or token.startswith("//") \
            or os.path.normpath(token) != token:
        return None
    return token

def managed_name(command):
    """Exact installer-owned identity ONLY (b55f F9): the RAW command
    must be a supported literal spelling of one absolute normalized
    path ending clients/codex/hooks/scripts/<managed script>."""
    token = _literal_token(command)
    if token is None:
        return None
    parts = token.split("/")
    if len(parts) >= 6 and parts[-5:-1] == MANAGED_TAIL and parts[-1] in MANAGED:
        return parts[-1]
    return None

# --- target confinement (b55f F2/t2-1): ANY hooks.json symlink is
# refused, never followed — an in-home target could otherwise create
# AGENTS.md or alias the installer's own records. Only lstat-level
# checks happen before the lock; ALL rollback state is read after it
# is held (b55f t2-8). An uninstall whose home does not exist is a
# no-op that creates nothing (no placeholder, lock, or backup).
target_path = os.path.abspath(target_arg)
home_dir = os.path.dirname(target_path)
target_dir = home_dir
if os.path.islink(target_path):
    raise SystemExit(
        f"codex install: {target_arg} is a symlink; refusing to follow any "
        "hooks.json symlink (replace it with a regular file)")
if mode == "install":
    os.makedirs(home_dir, exist_ok=True)
elif not os.path.isdir(home_dir):
    print("uninstall hooks: no hooks.json present; nothing to do")
    sys.exit(0)
state_path = os.path.join(home_dir, ".braind-codex-hooks-state.json")

def fsync_dir(d):
    fd = os.open(d, os.O_RDONLY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)

import hashlib
def _sha(data):
    return hashlib.sha256(data).hexdigest()

def _renameat2_file(a, b, flags):
    """One renameat2 call: flags 2 exchanges two pathnames (hooks.json
    is never absent and never holds partial bytes during a
    replacement, 1de6t7-1); flags 1 renames only onto an absent name,
    which restores displaced bytes without a link (1de6t8-4)."""
    import ctypes, platform
    _num = {"x86_64": 316, "amd64": 316, "aarch64": 276,
            "arm64": 276, "i386": 353, "i686": 353}.get(
                platform.machine())
    if _num is None:
        raise OSError("renameat2 unavailable on this platform")
    try:
        _libc = ctypes.CDLL(None, use_errno=True)
        _libc.syscall.restype = ctypes.c_long
        _r = _libc.syscall(_num, -100, os.fsencode(a), -100,
                           os.fsencode(b), flags)
    except OSError:
        raise
    except Exception as _ex:
        raise OSError(f"renameat2 unavailable: {_ex}")
    if _r != 0:
        _e = ctypes.get_errno()
        raise OSError(_e, os.strerror(_e))

def _rename_exchange_file(a, b):
    _renameat2_file(a, b, 2)  # RENAME_EXCHANGE

def _rename_noreplace_file(a, b):
    _renameat2_file(a, b, 1)  # RENAME_NOREPLACE

def _backup_regular(p):
    """The first-backup obligation is satisfied only by a REGULAR
    file at the backup path (1de6-6): a directory (or symlink,
    FIFO, ...) there holds no backup bytes and must never read as
    one. Callers that would modify hooks.json refuse on the node."""
    try:
        return stat.S_ISREG(os.lstat(p).st_mode)
    except OSError:
        return False

def _backup_unusable(p):
    return os.path.lexists(p) and not _backup_regular(p)

# Install-time ownership record (b55f t2-3/t2-4), version 2: original
# presence, the digest of the bytes this installer last published,
# and the exact recorded (script, stage, event, command) entries.
# Rollback compares against THIS, never against the current
# checkout's snippet. Intent is written unsettled (with the prior
# settled state and prior target identity) BEFORE hooks.json is
# published, then settled after, so an interruption between the two
# publications is recoverable on the next run under the lock.
STATE_KEYS = ("version", "created_hooks_json", "installed_sha256",
              "intended_exists", "installed", "settled", "prior_state",
              "prior_target_exists", "prior_target_sha256",
              "legacy_v1", "backup_owed", "protected",
              "staged_target_id", "staged_target_name",
              "displaced_target_name", "displaced_target_id",
              "published_target_id",
              "recovered_target_name", "recovered_target_id",
              "recovered_target_sha256")
# The fields every shipped v2 writer (55d1110 on, e138779 included)
# always wrote. Ownership comes only from a COMPLETE record (b55f
# t8-3): a partial record missing any of these is no writer's output
# and grants no authority — migration defaults included.
CORE_STATE_KEYS = frozenset(STATE_KEYS[:9])

def _snapshot(st):
    if st is None:
        return None
    snap = {k: st.get(k) for k in STATE_KEYS}
    # A settled snapshot never carries staged-publication evidence:
    # it describes one unsettled intent's staged temp only (1de6t5-5).
    snap.update({"version": 2, "settled": True, "prior_state": None,
                 "staged_target_id": None, "staged_target_name": None,
                 "displaced_target_name": None,
                 "displaced_target_id": None,
                 "recovered_target_name": None,
                 "recovered_target_id": None,
                 "recovered_target_sha256": None})
    if not isinstance(snap.get("protected"), list):
        snap["protected"] = []
    return snap

def write_state_obj(st):
    fd, tmp = tempfile.mkstemp(dir=home_dir, prefix=".braind-hooks-state-", suffix=".tmp")
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as f:
            json.dump(st, f, indent=2)
            f.write("\n"); f.flush(); os.fsync(f.fileno())
        os.replace(tmp, state_path)
        fsync_dir(home_dir)
    except BaseException:
        try: os.unlink(tmp)
        except OSError: pass
        raise

def delete_state():
    try: os.unlink(state_path)
    except OSError: pass
    else:
        try: fsync_dir(home_dir)
        except OSError: pass

HEX64 = re.compile(r"^[0-9a-f]{64}$")
ENTRY_KEYS = {"script", "stage", "event", "command",
              "group_created", "group_base", "hook",
              "event_created", "hooks_key_created",
              "description_added_sha256"}
def _valid_entry(e):
    """One recorded (script, stage, event, command) identity, checked
    whole (b55f t3-4): the script must be a managed name, the stage
    and event must be that script's own, and the command must be a
    literal managed spelling OF THAT SCRIPT — a record naming
    SessionStart's script while pointing at a foreign (or another
    managed) command can never steer a removal."""
    if not isinstance(e, dict) or not set(e) <= ENTRY_KEYS \
            or not {"script", "stage", "event", "command"} <= set(e):
        return False
    script = e.get("script")
    if script not in MANAGED or e.get("stage") != STAGE_OF[script] \
            or e.get("event") != EVENT_OF[script] \
            or not isinstance(e.get("command"), str) \
            or managed_name(e["command"]) != script:
        return False
    # Entry fields travel in proven writer combinations (9f8ct3-2):
    # group_created and the later metadata fields ship only from
    # writers that always wrote group_base (and, for the metadata
    # fields, hook), so an entry carrying any of them without
    # group_base — or metadata without hook — is a partial modern
    # entry whose missing identity fields were stripped, never a
    # complete historical one. It grants no authority.
    if {"group_created", "hook", "event_created",
        "hooks_key_created", "description_added_sha256"} & set(e) \
            and "group_base" not in e:
        return False
    if {"event_created", "hooks_key_created",
        "description_added_sha256"} & set(e) and "hook" not in e:
        return False
    if "group_created" in e and not isinstance(e["group_created"], bool):
        return False
    if "group_base" in e and (not isinstance(e["group_base"], dict)
                              or "hooks" in e["group_base"]
                              or not all(isinstance(k, str)
                                         for k in e["group_base"])):
        return False
    # The full published hook definition (1de6-2/4): when recorded it
    # must be an object naming exactly this entry's command.
    if "hook" in e and (not isinstance(e["hook"], dict)
                        or e["hook"].get("command") != e.get("command")
                        or e["hook"].get("type") != "command"):
        return False
    for _k in ("event_created", "hooks_key_created"):
        if _k in e and not isinstance(e[_k], bool):
            return False
    if "description_added_sha256" in e \
            and e["description_added_sha256"] is not None \
            and not (isinstance(e["description_added_sha256"], str)
                     and HEX64.match(e["description_added_sha256"])):
        return False
    return True

def _effective_hook(e):
    """The complete hook definition an entry establishes (9f8ct3-2):
    the recorded hook where present, else the plain
    {type, command} definition the pre-hook writer formats always
    published. Absence is never a wildcard: an occurrence carrying
    extra keys (a timeout, say) does not match either form."""
    if isinstance(e, dict) and isinstance(e.get("hook"), dict):
        return e["hook"]
    return {"type": "command", "command": e.get("command")}

def _valid_state(doc, allow_prior=True):
    """Whole-record validation, pending prior_state included (b55f
    t3-4): every field that later drives a mutation is type- and
    consistency-checked before anything is touched, and unknown keys
    refuse rather than ride along unexamined."""
    if not isinstance(doc, dict) or not set(doc) <= set(STATE_KEYS) \
            or not CORE_STATE_KEYS <= set(doc) \
            or doc.get("version") != 2:
        return False
    # Core booleans are always real booleans in a complete record;
    # only the later fields may be absent (pre-95546f5 era) or null.
    for key in ("created_hooks_json", "intended_exists", "settled",
                "prior_target_exists"):
        if not isinstance(doc.get(key), bool):
            return False
    for key in ("legacy_v1", "backup_owed"):
        if key in doc and doc[key] is not None \
                and not isinstance(doc[key], bool):
            return False
    # Later writer fields travel in proven combinations ONLY (1de6-5):
    # the e138779-era writer had none of legacy_v1/backup_owed/
    # protected, and every later writer always writes legacy_v1 and
    # backup_owed. A record carrying any later field but missing
    # legacy_v1/backup_owed is a partial modern record, not a
    # historical one — no migration may mint legacy authority from it.
    _later = {"legacy_v1", "backup_owed", "protected"} & set(doc)
    if _later and not {"legacy_v1", "backup_owed"} <= _later:
        return False
    for key in ("installed_sha256", "prior_target_sha256"):
        value = doc.get(key)
        if value is not None and not (isinstance(value, str)
                                      and HEX64.match(value)):
            return False
    # Staged-publication evidence (1de6t5-5): the [st_dev, st_ino]
    # of the temp an unsettled intent staged for hooks.json, or null.
    _stid = doc.get("staged_target_id")
    if _stid is not None and not (
            isinstance(_stid, list) and len(_stid) == 2
            and all(type(v) is int and v >= 0 for v in _stid)):
        return False
    # Publication provenance (1de6t8-1/5): the BASENAMES of the staged
    # temp an unsettled intent exchanged and of the displaced document
    # it recorded, each with its inode identity. A filename alone
    # never grants recovery authority over a file; these recorded
    # name+identity pairs are the only files recovery may touch.
    for key in ("staged_target_name", "displaced_target_name"):
        _nm = doc.get(key)
        if _nm is not None and not (
                isinstance(_nm, str) and _nm not in ("", ".", "..")
                and "/" not in _nm):
            return False
    _dtid = doc.get("displaced_target_id")
    if _dtid is not None and not (
            isinstance(_dtid, list) and len(_dtid) == 2
            and all(type(v) is int and v >= 0 for v in _dtid)):
        return False
    # Operation-specific combinations (9f8c-6): a displaced NAME
    # without its inode identity (or identity without a name) is a
    # partial record — a filename alone must never authorize
    # promoting or unlinking the file at that name. Both temp
    # basenames must carry the installer's generated shape, a
    # staged name requires its staged identity, and no settled
    # record carries live publication provenance.
    if (doc.get("displaced_target_name") is None) != (_dtid is None):
        return False
    _dnm = doc.get("displaced_target_name")
    if _dnm is not None and not (
            _dnm.startswith(".hooks.braind-displaced-")
            and _dnm.endswith(".tmp")):
        return False
    _snm = doc.get("staged_target_name")
    if _snm is not None and (not (
            _snm.startswith(".hooks.braind-")
            and _snm.endswith(".tmp")) or _stid is None):
        return False
    if doc.get("settled") is True and (_snm is not None
                                       or _dnm is not None):
        return False
    # The settled publication identity (9f8c-4): the [st_dev,
    # st_ino] of the hooks.json this installer's publication put
    # in place, retained past settlement so a byte-identical
    # replacement file never inherits creation ownership.
    _ptid = doc.get("published_target_id")
    if _ptid is not None and not (
            isinstance(_ptid, list) and len(_ptid) == 2
            and all(type(v) is int and v >= 0 for v in _ptid)):
        return False
    # A failed exchange's recovery copy (9f8ct3-5): name, inode
    # identity and digest travel together or not at all, and no
    # settled record carries an unreconciled recovery copy.
    _rnm = doc.get("recovered_target_name")
    _rid = doc.get("recovered_target_id")
    _rsha = doc.get("recovered_target_sha256")
    if (_rnm is None) != (_rid is None) or (_rnm is None) != (_rsha is None):
        return False
    if _rnm is not None and not (
            isinstance(_rnm, str)
            and _rnm.startswith("hooks.json.braind-recovered")
            and "/" not in _rnm):
        return False
    if _rid is not None and not (
            isinstance(_rid, list) and len(_rid) == 2
            and all(type(v) is int and v >= 0 for v in _rid)):
        return False
    if _rsha is not None and not (isinstance(_rsha, str)
                                   and HEX64.match(_rsha)):
        return False
    if doc.get("settled") is True and _rnm is not None:
        return False
    inst = doc.get("installed", [])
    if not isinstance(inst, list) or not all(_valid_entry(e) for e in inst):
        return False
    if len({(e["event"], e["command"]) for e in inst}) != len(inst):
        return False
    # Registrations explicitly recorded as NOT owned (b55f t7-1):
    # validated exactly like owned entries. A protected entry may
    # share an owned entry's (event, command) — it then names a
    # foreign OCCURRENCE of that command under its own group base
    # (b55f t8-2) — and identical protected entries may repeat, one
    # per foreign occurrence, so occurrence counts survive.
    prot = doc.get("protected", [])
    if not isinstance(prot, list) or not all(_valid_entry(e) for e in prot):
        return False
    # Complete writer formats only (1de6t2-5): the entry fields
    # hook/event_created/hooks_key_created/description_added_sha256
    # ship only from writers that ALWAYS write the top-level
    # protected list, so a record carrying any of them without
    # `protected` is a partial modern record — a missing protection
    # list is never read as an empty one.
    if "protected" not in doc and any(
            {"hook", "event_created", "hooks_key_created",
             "description_added_sha256"} & set(e) for e in inst):
        return False
    # A legacy discriminator (b55f t6-2) describes exactly the v1
    # marker's knowledge: creation flag only, no recorded entries
    # and no published digest to compare against.
    if doc.get("legacy_v1") is True and (inst or prot
                                         or doc.get("installed_sha256") is not None):
        return False
    prior = doc.get("prior_state")
    if prior is not None and (not allow_prior
                              or not _valid_state(prior, allow_prior=False)
                              or prior.get("settled") is not True):
        return False
    return True

def _migrate_pre_t6(s):
    """Migrate an e138779-era (pre-95546f5) record in place (b55f
    t7-3/t7-5). That writer had neither legacy_v1 nor backup_owed —
    key ABSENCE is its signature (the current writer always writes
    both) — so a missing field is unknown, never a trusted false.
    Legacy origin is inferred ONLY from the one shape that writer
    could persist solely as the synthetic v1 state: settled, no
    recorded entries, no published digest; its native settled
    records always carried entries. A missing backup_owed for a
    not-installer-created file is owed-unknown: that writer settled
    byte-identical upgrades by merely OBSERVING the digest, so no
    backup was minted then and the first modification still owes it
    (when its bytes really were published over a user file, a backup
    was minted at that publish and the mint check sees it)."""
    if not isinstance(s, dict) or not CORE_STATE_KEYS <= set(s):
        return  # incomplete: _valid_state refuses it; no defaults (t8-3)
    if "legacy_v1" not in s and ({"backup_owed", "protected"} & set(s)):
        return  # partial modern record: _valid_state refuses it (1de6-5)
    if "legacy_v1" not in s:
        s["legacy_v1"] = bool(
            s.get("settled") is True and not (s.get("installed") or [])
            and s.get("installed_sha256") is None
            and not (s.get("protected") or []))
    if "backup_owed" not in s:
        s["backup_owed"] = not bool(s.get("created_hooks_json"))
    if not isinstance(s.get("protected"), list):
        s["protected"] = []

def load_state():
    """(state|None, legacy). A v1 record (created flag only) has no
    published identity to compare against, so it is flagged legacy
    and confined to the conservative fallbacks below."""
    try:
        sst = os.lstat(state_path)
    except OSError:
        return None, False
    if not stat.S_ISREG(sst.st_mode):
        raise SystemExit(f"codex install: {state_path} is not a regular file; refusing")
    try:
        with open(state_path, encoding="utf-8") as f:
            doc = json.load(f)
    except (OSError, ValueError) as e:
        raise SystemExit(f"codex install: {state_path} is unreadable/invalid ({e}); "
                         "refusing to infer hook ownership without it")
    if not isinstance(doc, dict):
        raise SystemExit(f"codex install: {state_path} is not an object; refusing")
    if doc.get("version") == 2:
        if not _valid_state(doc):
            raise SystemExit(
                f"codex install: {state_path} holds an inconsistent or "
                "malformed ownership record (script/stage/event/command "
                "must describe one literal managed identity, in the "
                "record and any pending prior_state alike); refusing "
                "before touching anything (fix or remove the record)")
        doc.setdefault("settled", True)
        doc.setdefault("installed", [])
        _migrate_pre_t6(doc)
        _migrate_pre_t6(doc.get("prior_state"))
        return doc, doc.get("legacy_v1") is True
    if doc.get("version") is not None \
            or set(doc) != {"created_hooks_json"} \
            or not isinstance(doc.get("created_hooks_json"), bool):
        raise SystemExit(
            f"codex install: {state_path} is neither a v2 ownership record "
            "nor the v1 {created_hooks_json} marker; refusing to infer "
            "hook ownership from it (fix or remove the record)")
    return {"version": 2, "created_hooks_json": bool(doc.get("created_hooks_json")),
            "installed_sha256": None, "intended_exists": True, "installed": [],
            "settled": True, "prior_state": None,
            "prior_target_exists": True, "prior_target_sha256": None,
            "legacy_v1": True, "backup_owed": False, "protected": []}, True

def _reserve_protected(occs, protected_list, own_base, own_hook=None):
    """Indices in occs ([(group_base, hook, removal_effect), ...])
    that the record names as NOT owned, reserved BEFORE any owned
    occurrence is selected — the ONE selection routine recovery and
    ordinary rollback share (1de6t3-1/2). Identity is
    per-registration: exact definitions (recorded group base AND
    hook definition together) are reserved in a first pass over
    every protected entry. Two exact matches are never resolved by
    list order (1de6t4-3): they are interchangeable only when
    removing either one has the identical effect (the
    removal_effect fingerprint of the COMPLETE resulting event
    array, group and hook positions included — group-local results
    can tie while the full arrays differ, 1de6t5-3), and any
    difference — a user entry beside one copy, a different trust
    index shifted — raises ValueError so the caller refuses with
    its record retained instead of guessing. Only a protected
    entry no exact occurrence satisfies may fall back: first to
    its hook definition alone when that definition differs from
    the owned one (a matcher change on the protected registration
    makes it user-edited, never ours to delete, 1de6t4-2), then to
    its group alone (a hook-definition edit the group still
    distinguishes from the owned entry, 1de6t2-2) — each only when
    it names a UNIQUE remaining occurrence."""
    reserved = set()
    unmatched = []
    for _p in protected_list:
        _exact = [_i for _i, _o in enumerate(occs)
                  if _i not in reserved
                  and ("group_base" not in _p
                       or _o[0] == _p.get("group_base", {}))
                  and ("hook" not in _p or _o[1] == _p["hook"])]
        if _exact:
            if len(_exact) > 1 and len(
                    {occs[_i][2] if len(occs[_i]) > 2 else None
                     for _i in _exact}) > 1:
                raise ValueError(
                    "protected registration matches several "
                    "occurrences whose removals differ")
            reserved.add(_exact[-1])
        else:
            unmatched.append(_p)
    _still = []
    for _p in unmatched:
        if "hook" in _p and own_hook is not None \
                and _p.get("hook") != own_hook:
            _hb = [_i for _i, _o in enumerate(occs)
                   if _i not in reserved and _o[1] == _p["hook"]]
            if len(_hb) > 1:
                raise ValueError(
                    "protected registration matches several "
                    "occurrences by hook definition alone")
            if _hb:
                reserved.add(_hb[0])
                continue
        if "hook" in _p and own_hook is not None \
                and _p.get("hook") == own_hook \
                and "group_base" in _p and own_base is not None:
            # Both definitions are the SAME hook (1de6t5-2, the
            # plain counterpart of t4-2): an occurrence under a
            # group matching NEITHER recorded base fits both
            # matcher-edited histories — the protected registration
            # with its matcher changed, or the owned one with its
            # matcher changed and the protected copy deleted. No
            # recorded fact distinguishes them, so refuse.
            _amb = [_i for _i, _o in enumerate(occs)
                    if _i not in reserved and _o[1] == _p["hook"]
                    and _o[0] != _p.get("group_base", {})
                    and _o[0] != own_base]
            if _amb:
                raise ValueError(
                    "protected registration's hook definition fits "
                    "both histories under a group matching neither "
                    "recorded group")
        _still.append(_p)
    _unresolved = []
    for _p in _still:
        _fb = [_i for _i, _o in enumerate(occs)
               if _i not in reserved
               and "group_base" in _p
               and _o[0] == _p.get("group_base", {})
               and _p.get("group_base", {}) != own_base]
        if len(_fb) > 1:
            raise ValueError(
                "protected registration matches several occurrences "
                "by group alone")
        if _fb:
            reserved.add(_fb[0])
        else:
            _unresolved.append(_p)
    # Unresolved protected entries are evaluated against the
    # COMPLETE registration — group base (matcher) AND hook
    # definition together — at ANY pool size (1de6t7-4): the
    # shrunken-pool count below is not the only guard, because a
    # deleted owned copy plus a fresh user registration keeps the
    # count constant. A protected registration no exact, hook-alone
    # or group-alone match can account for was either deleted or
    # EDITED into one of the survivors; current bytes win over the
    # stale record, so an edited protected registration is never
    # ours to delete. Refuse when more than the one owned
    # occurrence survives unreserved (the edited protected copy
    # can be any of them), or when a survivor's complete
    # registration is not exactly the owned one (its hook alone
    # matching proves nothing once its matcher was changed).
    if _unresolved:
        _unres_surv = [_o for _i, _o in enumerate(occs)
                       if _i not in reserved]
        if len(_unres_surv) > 1:
            raise ValueError(
                "a protected registration is unresolved and "
                "several occurrences survive unreserved — the "
                "edited protected registration can be any of them")
        if own_base is not None and own_hook is not None:
            for _o in _unres_surv:
                if _o[0] != own_base or _o[1] != own_hook:
                    raise ValueError(
                        "a protected registration is unresolved "
                        "and the survivor's complete registration "
                        "(matcher and hook together) is not the "
                        "owned one")
    # Unresolved protected entries still constrain the final
    # ownership decision in a SHRUNKEN pool (1de6t6-2): the recorded
    # occurrences numbered one owned plus every protected one, and
    # fewer survive, so one of them disappeared. When the protected
    # definition is the SAME hook as the owned one, identity rested
    # on the group (matcher) alone — a survivor outside the
    # protected group fits both "protected deleted, owned survived"
    # and "owned deleted, protected matcher CLEARED/changed (a
    # user-edited hook, never ours to delete)", and no recorded fact
    # separates them. The same holds when a survivor matches
    # NEITHER recorded hook definition (matcher and hook both
    # edited on one side or the other) — and, since 1de6t8-3, when
    # the survivor matches the owned definition EXACTLY while the
    # protected definition differs: "protected deleted, owned
    # survived" and "owned deleted, protected edited on BOTH axes
    # (matcher cleared, hook extras removed) into the exact owned
    # form" produce byte-identical files and records, so edit
    # history wins over content match and the survivor is
    # undeletable-by-us either way. (This narrows the 1de6t3-2
    # allowance, whose two histories the t8 control run showed to
    # be indistinguishable.)
    if _unresolved and 0 < len(occs) < 1 + len(protected_list):
        for _p in _unresolved:
            _ph = _p.get("hook") if "hook" in _p else None
            _pb = _p.get("group_base", {}) if "group_base" in _p else None
            for _i, _o in enumerate(occs):
                if _i in reserved:
                    continue
                if _ph is not None and own_hook is not None \
                        and _ph == own_hook:
                    if _pb is None or _o[0] != _pb:
                        raise ValueError(
                            "a protected registration is unresolved "
                            "in a shrunken pool and the survivor fits "
                            "both the owned registration and the "
                            "protected one with its matcher cleared "
                            "or changed")
                elif _ph is not None and own_hook is not None:
                    if _o[1] != _ph and _o[1] != own_hook:
                        raise ValueError(
                            "a protected registration is unresolved "
                            "in a shrunken pool and the survivor "
                            "matches neither recorded hook definition")
                    if _o[1] == own_hook and (
                            own_base is None or _o[0] == own_base):
                        raise ValueError(
                            "a protected registration is unresolved "
                            "in a shrunken pool and the sole "
                            "survivor matches the owned registration "
                            "exactly — it fits both the owned "
                            "registration (protected deleted) and "
                            "the protected one edited into the "
                            "owned form (owned deleted), which no "
                            "recorded fact separates")
                elif _pb is not None and _o[0] != _pb:
                    raise ValueError(
                        "a protected registration is unresolved in "
                        "a shrunken pool and the survivor sits "
                        "outside its recorded group")
    return reserved

def recover_state(st):
    """Settle or roll back an intent record whose payload publish may
    or may not have landed. Runs under the lock."""
    cur_exists = os.path.lexists(target_path)
    cur_sha = None
    if cur_exists and stat.S_ISREG(os.lstat(target_path).st_mode):
        with open(target_path, "rb") as f:
            cur_sha = _sha(f.read())
    intended_exists = bool(st.get("intended_exists", True))
    # A failed exchange never settles while its recorded recovery
    # copy is unreconciled (9f8ct3-5): the exchange was observed to
    # displace a conflicting user save, and that save sits inactive
    # at the recorded copy. Its ABSENCE (moved back to hooks.json,
    # or removed by the user) is the reconciliation signal.
    _rnm0 = st.get("recovered_target_name")
    if isinstance(_rnm0, str):
        _rpath0 = os.path.join(target_dir, _rnm0)
        if os.path.lexists(_rpath0):
            raise SystemExit(
                "codex install: an interrupted exchange displaced "
                "a hooks document that failed its comparison, and "
                f"it is still unreconciled at {_rpath0} (recovery "
                "copy) — refusing to settle the failed exchange "
                "until you reconcile it: move the recovery copy "
                "back to hooks.json if it is the document you "
                "want kept (or remove it if not), then rerun (the "
                "intent record is retained)")
    # Staged-temp identity, enforced at the moment of unlink
    # (9f8ct3-6): a temp may be unlinked only when the inode
    # actually displaced from its name is the recorded staged
    # inode, or the exchange is proven (hooks.json IS the staged
    # inode, so the temp holds what that exchange displaced).
    _stid0 = st.get("staged_target_id")
    _cur_id0 = None
    if cur_exists:
        try:
            _cst0 = os.lstat(target_path)
            if stat.S_ISREG(_cst0.st_mode):
                _cur_id0 = [_cst0.st_dev, _cst0.st_ino]
        except OSError:
            _cur_id0 = None
    _exchange_proven0 = isinstance(_stid0, list) \
        and _cur_id0 == list(_stid0)
    def _temp_authorized0(_pid):
        return isinstance(_stid0, list) and (
            _pid == list(_stid0) or _exchange_proven0)
    def _unlink_verified_temp0(_p):
        _disp = None
        for _attempt in range(64):
            _cand = os.path.join(
                target_dir,
                ".hooks.braind-verify-" + os.urandom(6).hex() + ".tmp")
            if not os.path.lexists(_cand):
                _disp = _cand
                break
        if _disp is None:
            raise SystemExit(
                f"codex install: cannot verify the staged temp "
                f"{_p} before unlinking it — refusing to settle "
                "(the intent record is retained); inspect it, "
                "then rerun")
        try:
            os.rename(_p, _disp)
        except OSError as _re:
            raise SystemExit(
                f"codex install: displacing the staged temp {_p} "
                f"for identity verification failed ({_re}) — "
                "refusing to unlink or settle (the intent record "
                "is retained); inspect it, then rerun")
        _vid = None
        try:
            _vst = os.lstat(_disp)
            if stat.S_ISREG(_vst.st_mode):
                _vid = [_vst.st_dev, _vst.st_ino]
        except OSError:
            _vid = None
        if _vid is not None and _temp_authorized0(_vid):
            try: os.unlink(_disp)  # the displaced verified inode
            except OSError: pass
            try: fsync_dir(target_dir)
            except OSError: pass
            return
        _restored = False
        try:
            os.link(_disp, _p)
            try: os.unlink(_disp)
            except OSError: pass
            _restored = True
        except OSError:
            try:
                _rename_noreplace_file(_disp, _p)
                _restored = True
            except OSError:
                pass
        raise SystemExit(
            f"codex install: the file at the staged temp name "
            f"{_p} is not the staged (or exchange-displaced) "
            "inode the pending record establishes, so recovery "
            "has no authority to unlink it — it is preserved at "
            f"{_p if _restored else _disp} and the intent record "
            "is retained; inspect it, then rerun")
    # Reconcile the recorded staged temp BEFORE any branch restores,
    # settles or deletes this intent (9f8c-7): after an interrupted
    # exchange the temp holds the document the exchange displaced,
    # and an editor save returning hooks.json to its prior bytes
    # must not let the prior-bytes branch below forget that
    # displaced document by deleting the only record naming it.
    _sname0 = st.get("staged_target_name")
    if isinstance(_sname0, str) and st.get("prior_target_exists"):
        _spath0 = os.path.join(target_dir, _sname0)
        if os.path.lexists(_spath0):
            _sb0 = None
            try:
                if stat.S_ISREG(os.lstat(_spath0).st_mode):
                    with open(_spath0, "rb") as _f:
                        _sb0 = _f.read()
            except OSError:
                _sb0 = None
            if _sb0 is None:
                raise SystemExit(
                    f"codex install: the staged temp {_spath0} "
                    "left by an interrupted exchange is not a "
                    "readable regular file, so the document it "
                    "displaced cannot be verified — refusing to "
                    "settle or forget the exchange (the intent "
                    "record is retained); inspect it, then rerun")
            if _sha(_sb0) in (st.get("prior_target_sha256"),
                              st.get("installed_sha256")):
                _unlink_verified_temp0(_spath0)
            else:
                try:
                    _tst0 = os.lstat(_spath0)
                    _tid0 = [_tst0.st_dev, _tst0.st_ino]
                except OSError:
                    _tid0 = None
                if not _temp_authorized0(_tid0):
                    raise SystemExit(
                        "codex install: the file at the staged "
                        f"temp name {_spath0} is not the staged "
                        "(or exchange-displaced) inode the pending "
                        "record establishes, so recovery may not "
                        "move or unlink it — it is preserved in "
                        "place and the intent record retained; "
                        "inspect it, then rerun")
                _recp0 = target_path + ".braind-recovered"
                _n0 = 1
                while os.path.lexists(_recp0):
                    _recp0 = f"{target_path}.braind-recovered.{_n0}"
                    _n0 += 1
                try: os.rename(_spath0, _recp0)
                except OSError: _recp0 = _spath0
                raise SystemExit(
                    "codex install: an interrupted exchange "
                    "displaced a hooks document that is NOT the "
                    "checked prior document (an intervening "
                    f"save); it is preserved at {_recp0} "
                    "(recovery copy) and the exchange is NOT "
                    "settled or forgotten until you reconcile it "
                    "— move the recovery copy back to hooks.json "
                    "if it is the document you want kept, then "
                    "rerun")
    # A whole-file digest matching the intent proves CONTENT, not
    # that this installer published it (1de6t5-5): interrupted before
    # its replace, it could equally have been authored by the user
    # in the same formatting. Settling a NEW registration from
    # intended bytes therefore requires the staged temp's identity
    # to be the surviving file's (the replace is what moves that
    # inode into place); an older intent without staged evidence
    # over a pre-existing file leaves both histories possible and
    # refuses, preserving the registration and the intent record.
    _staged = st.get("staged_target_id")
    _staged_present = isinstance(_staged, list)
    _staged_proven = False
    if _staged_present and cur_exists \
            and stat.S_ISREG(os.lstat(target_path).st_mode):
        _tst = os.lstat(target_path)
        _staged_proven = [_tst.st_dev, _tst.st_ino] == list(_staged)
    _prior_inst_keys = {
        (e.get("event"), e.get("command"))
        for e in ((st.get("prior_state") or {}).get("installed") or [])
        if isinstance(e, dict)}
    _added_entries = [
        e for e in (st.get("installed") or [])
        if isinstance(e, dict)
        and (e.get("event"), e.get("command")) not in _prior_inst_keys]
    if intended_exists and cur_sha is not None \
            and cur_sha == st.get("installed_sha256") \
            and _added_entries and not _staged_proven:
        # No exemption for older intents over an originally ABSENT
        # target (1de6t6-7): prior absence cannot identify who
        # subsequently created the file, so an unpublished older
        # intent (no staged evidence) is exactly as ambiguous there.
        raise SystemExit(
            "codex install: an interrupted operation's intended "
            "hooks.json matches the surviving file byte-for-byte, "
            "but no staged-publication evidence ties that file to "
            "the installer's own replace — it may never have been "
            "published by the installer beside a user-authored "
            "registration with identical bytes, so recovery "
            "refuses to claim "
            + ", ".join(str(e.get("command")) for e in _added_entries)
            + " before touching anything (the intent record is "
            "retained); remove that registration, or restore "
            "hooks.json to its prior bytes, then rerun")
    if (intended_exists and cur_sha is not None
            and cur_sha == st.get("installed_sha256")) \
            or (not intended_exists and not cur_exists):
        # The staged inode at hooks.json proves the EXCHANGE
        # happened; it cannot prove the document the exchange
        # displaced passed its comparison (1de6t8-5). The displaced
        # bytes sit at the staged temp's recorded name: verify them
        # against the expected prior digest BEFORE settling. An
        # intervening user save the exchange displaced is preserved
        # at a named recovery copy and reported by this refusal —
        # the next rerun settles with that save already surfaced.
        _sname = st.get("staged_target_name")
        if intended_exists and cur_exists \
                and isinstance(_sname, str) \
                and st.get("prior_target_exists"):
            _spath = os.path.join(target_dir, _sname)
            if os.path.lexists(_spath):
                _sbytes = None
                try:
                    if stat.S_ISREG(os.lstat(_spath).st_mode):
                        with open(_spath, "rb") as _f:
                            _sbytes = _f.read()
                except OSError:
                    _sbytes = None
                if _sbytes is None:
                    raise SystemExit(
                        f"codex install: the staged temp {_spath} "
                        "left by an interrupted exchange is not a "
                        "readable regular file, so the document it "
                        "displaced cannot be verified — refusing to "
                        "settle the exchange (the intent record is "
                        "retained); inspect it, then rerun")
                if _sha(_sbytes) in (st.get("prior_target_sha256"),
                                     st.get("installed_sha256")):
                    _unlink_verified_temp0(_spath)
                else:
                    try:
                        _tst1 = os.lstat(_spath)
                        _tid1 = [_tst1.st_dev, _tst1.st_ino]
                    except OSError:
                        _tid1 = None
                    if not _temp_authorized0(_tid1):
                        raise SystemExit(
                            "codex install: the file at the staged "
                            f"temp name {_spath} is not the staged "
                            "(or exchange-displaced) inode the "
                            "pending record establishes, so recovery "
                            "may not move or unlink it — it is "
                            "preserved in place and the intent "
                            "record retained; inspect it, then rerun")
                    _recp = target_path + ".braind-recovered"
                    _n = 1
                    while os.path.lexists(_recp):
                        _recp = f"{target_path}.braind-recovered.{_n}"
                        _n += 1
                    try: os.rename(_spath, _recp)
                    except OSError: _recp = _spath
                    raise SystemExit(
                        "codex install: an interrupted exchange "
                        "displaced a hooks document that is NOT the "
                        "checked prior document (an intervening "
                        f"save); it is preserved at {_recp} "
                        "(recovery copy) and the exchange is NOT "
                        "settled until you reconcile it — move the "
                        "recovery copy back to hooks.json if it is "
                        "the document you want kept, then rerun")
        settled = _snapshot(st)  # payload landed
        # Retain the publication identity past settlement (9f8c-4):
        # only a staged inode proven to BE the surviving file ties
        # creation ownership to that file; anything else leaves it
        # unproven and the file is preserved on rollback.
        settled["published_target_id"] = list(_staged) \
            if _staged_proven else None
        if not settled.get("installed"):
            if not cur_exists:
                delete_state()
                return None
            # The file SURVIVES an ownership-empty landing (b55f
            # t7-1): retain the settled record as protection instead
            # of deleting it and reactivating the destructive path
            # fallback against registrations this installer already
            # found unowned in that file.
            settled["created_hooks_json"] = False
            write_state_obj(settled)
            return settled
        write_state_obj(settled)
        return settled
    prior_exists = st.get("prior_target_exists")
    if (prior_exists and cur_sha is not None
            and cur_sha == st.get("prior_target_sha256")) \
            or (prior_exists is False and not cur_exists):
        prior = st.get("prior_state")  # payload never landed
        if not prior:
            delete_state()
            return None
        write_state_obj(prior)
        return prior
    # Intervening change: keep recorded commands, forget the digest so
    # absence-restoration can never fire against unknown bytes.
    settled = _snapshot(st)
    settled["installed_sha256"] = None
    settled["intended_exists"] = cur_exists
    prior = st.get("prior_state") or {}
    # Protected (known-foreign) occurrences from BOTH sides of the
    # interrupted operation survive recovery, counts included.
    _pcounts, _porder, _pkeys = {}, [], set()
    for _src in (st.get("protected") or [], prior.get("protected") or []):
        _seen = {}
        for _e in _src:
            _k = json.dumps(_e, sort_keys=True, default=str)
            _seen[_k] = _seen.get(_k, 0) + 1
            if _k not in _pkeys:
                _pkeys.add(_k)
                _porder.append((_k, _e))
        for _k, _c in _seen.items():
            _pcounts[_k] = max(_pcounts.get(_k, 0), _c)
    settled["protected"] = [_e for _k, _e in _porder
                             for _ in range(_pcounts[_k])]
    if prior.get("legacy_v1") is True and not (st.get("installed") or []):
        # The interrupted operation started from a v1 marker: restore
        # its ownership semantics rather than a protective v2 shell.
        settled.update({"installed": [], "protected": [],
                        "legacy_v1": True,
                        "created_hooks_json": bool(
                            prior.get("created_hooks_json")),
                        "backup_owed": bool(prior.get("backup_owed"))})
        write_state_obj(settled)
        return settled
    # Reconcile entries the interrupted operation was REMOVING (b55f
    # t8-1): adopting the intent's smaller installed list while the
    # payload never landed discarded ownership and reported an
    # empty-stage success with the hook still registered. A prior
    # entry is resurrected only when the surviving file still holds
    # a uniquely identifiable occurrence of it (a lone unprotected
    # occurrence, or the sole one under its recorded group base);
    # no occurrence means its removal did land, and ambiguity
    # refuses recovery with the intent record retained as evidence.
    _intent = list(st.get("installed") or [])
    _intent_keys = {(e["event"], e["command"]) for e in _intent}
    _prior_keys = {(e["event"], e["command"])
                   for e in (prior.get("installed") or [])}
    _prior_only = [e for e in (prior.get("installed") or [])
                   if (e["event"], e["command"]) not in _intent_keys]
    # Entries the interrupted operation was ADDING (1de6-4): intent
    # alone never proves publication. This branch is reached only
    # when the file matches NEITHER recorded whole-file digest, so
    # ANY surviving occurrence — an exact definition match included
    # (1de6t3-3) — proves NEITHER side of the publication boundary
    # and recovery refuses; no surviving occurrence settles no claim.
    _new_only = [e for e in _intent
                 if (e["event"], e["command"]) not in _prior_keys]
    _resurrected = []
    if _prior_only or _new_only:
        _hooks_map = {}
        if cur_exists:
            if not stat.S_ISREG(os.lstat(target_path).st_mode):
                raise SystemExit(
                    f"codex install: {target_path} is not a regular file "
                    "and an interrupted operation is pending; refusing "
                    "recovery (the intent record is retained)")
            try:
                with open(target_path, encoding="utf-8") as _f:
                    _doc = json.load(_f)
            except (OSError, ValueError) as _e:
                raise SystemExit(
                    f"codex install: cannot reconcile the interrupted "
                    f"operation against an unreadable hooks.json ({_e}); "
                    "refusing recovery (the intent record is retained)")
            if isinstance(_doc, dict) and isinstance(_doc.get("hooks"), dict):
                _hooks_map = _doc["hooks"]
        for _e in _prior_only:
            _bases = []
            _gs = _hooks_map.get(_e["event"])
            if isinstance(_gs, list):
                for _gi2, _g in enumerate(_gs):
                    if not isinstance(_g, dict) \
                            or not isinstance(_g.get("hooks"), list):
                        continue
                    _b = {k: v for k, v in _g.items() if k != "hooks"}
                    for _hi2, _h in enumerate(_g["hooks"]):
                        if isinstance(_h, dict) \
                                and _h.get("command") == _e["command"]:
                            # The removal fingerprint is the COMPLETE
                            # resulting event array (1de6t5-3), never
                            # the group-local remainder.
                            _eff = json.dumps(
                                [{**_g2, "hooks": [
                                    _x for _j, _x in
                                    enumerate(_g2["hooks"])
                                    if not (_gj == _gi2
                                            and _j == _hi2)]}
                                 if isinstance(_g2, dict) and isinstance(
                                     _g2.get("hooks"), list) else _g2
                                 for _gj, _g2 in enumerate(_gs)],
                                sort_keys=True, default=str)
                            _bases.append((_b, _h, _eff))
            # The SAME shrunken-pool check as ordinary rollback
            # (1de6t2-4): subtracting protected occurrences first
            # discarded the evidence that an indistinguishable copy
            # disappeared, letting recovery clear ownership while
            # the owned hook stayed registered.
            # Destructive matching requires the COMPLETE identity
            # (9f8ct3-2): without recorded group metadata the
            # writer format cannot establish which occurrence is
            # whose, so recovery refuses instead of treating the
            # absent field as a wildcard.
            # (A partial modern entry missing group metadata was
            # refused whole by _valid_entry; a complete historical
            # 4-field entry establishes only its command plus the
            # plain published hook, matched below.)
            _own_b = _e.get("group_base") if "group_base" in _e else None
            _own_h = _effective_hook(_e)
            def _rindist(_pb2, _ph2):
                return (_own_b is None or _pb2 is None
                        or _pb2 == _own_b) \
                    and (_own_h is None or _ph2 is None
                         or _ph2 == _own_h)
            _pool = [o for o in _bases if _rindist(o[0], o[1])]
            _iprot = sum(
                1 for _p in settled["protected"]
                if _p["event"] == _e["event"]
                and _p["command"] == _e["command"]
                and _rindist(
                    _p.get("group_base") if "group_base" in _p else None,
                    _p.get("hook")))
            if _iprot and 0 < len(_pool) < 1 + _iprot:
                raise SystemExit(
                    f"codex install: an interrupted operation was "
                    f"removing {_e['command']} from {_e['event']}, "
                    f"which held {1 + _iprot} indistinguishable "
                    "registrations (one installer-owned, the rest "
                    f"recorded as not owned) but only {len(_pool)} "
                    "survive(s), and recovery cannot tell which "
                    "occurrence disappeared — refusing before touching "
                    "anything (the intent record is retained); remove "
                    "the surviving registration(s) you do not want "
                    "kept, then rerun")
            # The SAME occurrence selection as ordinary rollback
            # (1de6t3-2): exact protected definitions are reserved
            # first, so a protected timeout-17 copy that is already
            # gone cannot subtract the surviving owned default hook
            # by group metadata alone and clear its ownership.
            _rel_prot = [_p for _p in settled["protected"]
                         if _p["event"] == _e["event"]
                         and _p["command"] == _e["command"]]
            if sum(1 for _o in _bases
                   if (_own_b is None or _o[0] == _own_b)
                   and _o[1] == _own_h) > 1:
                raise SystemExit(
                    f"codex install: an interrupted operation was "
                    f"removing {_e['command']} from {_e['event']}, "
                    "and several surviving occurrences match the "
                    "complete recorded registration — recovery "
                    "cannot tell which occurrence is whose, "
                    "refusing before touching anything (the intent "
                    "record is retained); remove the duplicate "
                    "registration(s) you do not want kept, then "
                    "rerun")
            try:
                _reserved = _reserve_protected(
                    _bases, _rel_prot, _own_b, _own_h)
            except ValueError:
                raise SystemExit(
                    f"codex install: an interrupted operation was "
                    f"removing {_e['command']} from {_e['event']}, "
                    "and a registration recorded as not owned "
                    "matches several surviving occurrences it "
                    "cannot tell apart — recovery cannot tell "
                    "which occurrence is whose, refusing before "
                    "touching anything (the intent record is "
                    "retained); remove the duplicate "
                    "registration(s) you do not want kept, then "
                    "rerun")
            _bases = [_o for _i, _o in enumerate(_bases)
                      if _i not in _reserved]
            if not _bases:
                continue
            # Resurrection requires the COMPLETE recorded
            # registration (9f8c-2): the recorded group metadata
            # and hook definition, where recorded, must match the
            # sole exact survivor. A lone same-command occurrence
            # whose matcher or hook was edited is not proven to be
            # the owned one, and two exact survivors are ambiguous
            # (9f8c-5) — both refuse with the intent retained.
            _exact_r = [_o for _o in _bases
                        if (_own_b is None or _o[0] == _own_b)
                        and _o[1] == _own_h]
            if len(_exact_r) == 1:
                _resurrected.append(_e)
                continue
            raise SystemExit(
                f"codex install: an interrupted operation was removing "
                f"{_e['command']} from {_e['event']}, but the surviving "
                "hooks.json holds no occurrence matching the complete "
                "recorded registration (its group metadata and hook "
                "definition), or holds several exact occurrences "
                "recovery cannot tell apart — refusing before "
                "touching anything (the intent record is retained); "
                "remove the edited or duplicate registration(s) you "
                "do not want kept, then rerun")
        _kept = []
        for _e in _intent:
            if ( _e["event"], _e["command"]) in _prior_keys:
                _kept.append(_e)
                continue
            _occs = []
            _gs = _hooks_map.get(_e["event"])
            if isinstance(_gs, list):
                for _g in _gs:
                    if not isinstance(_g, dict) \
                            or not isinstance(_g.get("hooks"), list):
                        continue
                    _b = {k: v for k, v in _g.items() if k != "hooks"}
                    for _h in _g["hooks"]:
                        if isinstance(_h, dict) \
                                and _h.get("command") == _e["command"]:
                            _occs.append((_b, _h))
            if not _occs:
                continue  # nothing survived: no claim to settle
            # Recovery reaches here only when the surviving file
            # matches NEITHER recorded digest (the exact-digest
            # landings settled above). Any surviving occurrence —
            # even one EXACTLY matching the intended definition —
            # then arises from two byte-identical histories (1de6t3-3):
            # "never published, the user authored that very
            # registration and edited the file" and "published, the
            # user then edited only elsewhere (e.g. the description)".
            # A registration this installer may not have published
            # is never claimable on byte equality alone, so refuse
            # with the pending intent retained.
            raise SystemExit(
                f"codex install: an interrupted operation was adding "
                f"{_e['command']} to {_e['event']}, and the surviving "
                "hooks.json (matching neither the prior nor the "
                "intended recorded digest) holds a registration of "
                "that command — recovery cannot tell whether "
                "publication landed and was later edited, or never "
                "landed beside a user-authored registration, even "
                "when the surviving hook exactly matches the "
                "intended one — refusing before touching anything "
                "(the intent record is retained); remove that "
                "registration (or restore hooks.json to the "
                "intended bytes), then rerun")
        settled["installed"] = _kept + _resurrected
    if not settled.get("installed"):
        if not cur_exists:
            delete_state()
            return None
        # Unknown surviving bytes are the user's (b55f t7-1): keep a
        # protective record — never hand this same run back to the
        # path fallback with the record deleted.
        settled["created_hooks_json"] = False
        settled["backup_owed"] = not _backup_regular(
            target_path + ".bak-braind-hooks")
        write_state_obj(settled)
        return settled
    write_state_obj(settled)
    return settled

stripped = {}
removed_created = False
note = None
# Stable lock for this home (b55f t2-8): same pathname/inode forever,
# NEVER unlinked, so waiters can never end up holding different locks.
lock_path = target_path + ".braind-lock"
# Opened WITHOUT following symlinks and verified regular (b55f t3-3):
# O_CREAT through a dangling lock symlink would create its target —
# including an absent AGENTS.md — even on the uninstall path.
try:
    lock_fd = os.open(lock_path,
                      os.O_CREAT | os.O_RDWR | getattr(os, "O_NOFOLLOW", 0),
                      0o644)
except OSError as e:
    raise SystemExit(
        f"codex install: {lock_path} cannot be opened safely ({e}); "
        "refusing to acquire the hooks lock through a symlink or "
        "special file (replace it with a regular file)")
if not stat.S_ISREG(os.fstat(lock_fd).st_mode):
    os.close(lock_fd)
    raise SystemExit(f"codex install: {lock_path} is not a regular file; "
                     "refusing to use it as the hooks lock")
try:
    fcntl.flock(lock_fd, fcntl.LOCK_EX)
    # Ownership state loads FIRST (1de6t8-1): a displaced document
    # is reconciled only when the pending intent RECORDS it — its
    # basename AND the inode identity of the document displaced.
    # File identity is content+provenance, never filename alone: a
    # user backup that merely matches the displaced-temp shape
    # (empty and byte-identical ones included) is preserved
    # untouched and never promoted, deleted or refused over.
    state, legacy = load_state()
    _rec_disp_name = state.get("displaced_target_name") \
        if state is not None and not state.get("settled", True) else None
    _rec_disp_id = state.get("displaced_target_id") \
        if state is not None and not state.get("settled", True) else None
    if isinstance(_rec_disp_name, str):
        _p = os.path.join(target_dir, _rec_disp_name)
        if os.path.lexists(_p):
            try:
                _ost = os.lstat(_p)
            except OSError:
                _ost = None
            if _ost is None or not stat.S_ISREG(_ost.st_mode) \
                    or not isinstance(_rec_disp_id, list) \
                    or [_ost.st_dev, _ost.st_ino] \
                    != list(_rec_disp_id):
                raise SystemExit(
                    f"codex install: recorded displaced document "
                    f"{_p} is not the regular file the pending "
                    "operation displaced (its identity does not "
                    "match the record); refusing to reconcile or "
                    "drop it — inspect it, then rerun (the intent "
                    "record is retained)")
            if os.path.lexists(target_path):
                _cur_orphan_cmp = None
                try:
                    if stat.S_ISREG(os.lstat(target_path).st_mode):
                        with open(target_path, "rb") as _f:
                            _cur_orphan_cmp = _f.read()
                except OSError:
                    _cur_orphan_cmp = None
                try:
                    with open(_p, "rb") as _f:
                        _disp_cmp = _f.read()
                except OSError:
                    _disp_cmp = None
                # Disposable only with provenance AND content:
                # byte-identical to the surviving target, or the
                # verified prior bytes beside the intended landing.
                _disposable = _disp_cmp is not None and (
                    _cur_orphan_cmp is not None
                    and _disp_cmp == _cur_orphan_cmp
                    or _sha(_disp_cmp) == state.get(
                        "prior_target_sha256")
                    and _cur_orphan_cmp is not None
                    and _sha(_cur_orphan_cmp) == state.get(
                        "installed_sha256"))
                if _disposable:
                    # Enforce the recorded identity at the unlink
                    # itself (9f8ct3-6): displace first, verify the
                    # displaced inode, then unlink that inode.
                    _vdisp = None
                    for _attempt in range(64):
                        _cand = os.path.join(
                            target_dir, ".hooks.braind-verify-"
                            + os.urandom(6).hex() + ".tmp")
                        if not os.path.lexists(_cand):
                            _vdisp = _cand
                            break
                    _vok = False
                    if _vdisp is not None:
                        try:
                            os.rename(_p, _vdisp)
                            _vst = os.lstat(_vdisp)
                            _vok = stat.S_ISREG(_vst.st_mode) \
                                and [_vst.st_dev, _vst.st_ino] \
                                == list(_rec_disp_id)
                        except OSError:
                            _vok = False
                    if _vok:
                        try: os.unlink(_vdisp)
                        except OSError: pass
                    else:
                        if _vdisp is not None and os.path.lexists(_vdisp):
                            try:
                                os.link(_vdisp, _p)
                                try: os.unlink(_vdisp)
                                except OSError: pass
                            except OSError:
                                try: _rename_noreplace_file(_vdisp, _p)
                                except OSError: pass
                        raise SystemExit(
                            f"codex install: recorded displaced "
                            f"document {_p} is not the inode the "
                            "pending operation displaced at the "
                            "moment of unlink; refusing to drop it "
                            "— inspect it, then rerun (the intent "
                            "record is retained)")
                else:
                    raise SystemExit(
                        f"codex install: recorded displaced hooks "
                        f"document {_p} from an interrupted publish "
                        "differs from the current hooks.json; "
                        "refusing to drop either — move the "
                        "document you want kept to hooks.json "
                        "(and remove the other), then rerun")
            else:
                try:
                    with open(_p, encoding="utf-8") as _f:
                        _odoc = json.load(_f)
                    if not isinstance(_odoc, dict):
                        raise ValueError("top level is not an object")
                except (OSError, ValueError) as _e:
                    raise SystemExit(
                        f"codex install: recorded displaced hooks "
                        f"document {_p} cannot be reconciled "
                        f"({_e}); it is preserved untouched — "
                        "inspect or move it to hooks.json yourself, "
                        "then rerun")
                # No-overwrite promotion (9f8c-1): a plain rename
                # would clobber a hooks.json saved after the
                # absence check above. Link fails if the name was
                # taken; that newer save wins and recovery refuses.
                try:
                    os.link(_p, target_path)
                except FileExistsError:
                    raise SystemExit(
                        "codex install: a new hooks.json appeared "
                        "while the recorded displaced document was "
                        f"being restored from {_p}; preserving both "
                        "and retaining the intent record — move the "
                        "document you want kept to hooks.json (and "
                        "remove the other), then rerun")
                except OSError:
                    try:
                        _rename_noreplace_file(_p, target_path)
                    except OSError as _e:
                        raise SystemExit(
                            "codex install: restoring the recorded "
                            f"displaced document {_p} to hooks.json "
                            f"without overwriting failed ({_e}); it "
                            "is preserved untouched and the intent "
                            "record retained — inspect it, then rerun")
                else:
                    try: os.unlink(_p)
                    except OSError: pass
                fsync_dir(target_dir)
    _reconciled_intent = False
    if state is not None and not state.get("settled", True):
        _reconciled_intent = True
        state = recover_state(state)
        # Recovery restores the prior state's OWNERSHIP SEMANTICS,
        # legacy included (b55f t6-2): clearing it here made a
        # retried pristine-v1 rollback report success against a v2
        # shell with no recorded entries while the hook stayed live.
        legacy = bool(state.get("legacy_v1")) if state else False
    if state is not None:
        state = _snapshot(state)
    existed = os.path.lexists(target_path)
    if mode == "uninstall" and not existed:
        # An absent target retires the settled ownership of the stage
        # being reverted (b55f t3-5): retaining the creation marker
        # would make a later user-supplied hooks.json inherit it and
        # lose its first pre-hooks backup. Other stages' recorded
        # entries stay, marked absent, for their own revert.
        if state is not None:
            # Retirement binds to VERIFIED absence from a fresh
            # check, before AND after the record write (9f8c-8): a
            # hooks.json that appears in the window is a surviving
            # document the stale absence observation must not
            # retire ownership over — restore the record and refuse.
            if os.path.lexists(target_path):
                raise SystemExit(
                    "codex install: hooks.json appeared while its "
                    "absence was being retired; preserving the "
                    "surviving document and the ownership record — "
                    "rerun the rollback to reconcile it")
            _pre_absent_snap = _snapshot(state)
            _absent_acted = False
            if legacy:
                if stage in ("2", "all-hooks"):
                    delete_state()
                    _absent_acted = True
            else:
                remaining = [e for e in (state.get("installed") or [])
                             if not (stage == "all-hooks"
                                     or e.get("stage") == stage)]
                if remaining:
                    keep = _snapshot(state)
                    keep.update({"installed": remaining,
                                 "installed_sha256": None,
                                 "intended_exists": False})
                    write_state_obj(keep)
                else:
                    delete_state()
                _absent_acted = True
            if _absent_acted and os.path.lexists(target_path):
                write_state_obj(_pre_absent_snap)
                raise SystemExit(
                    "codex install: hooks.json appeared while its "
                    "absence was being retired; preserving the "
                    "surviving document and restoring the ownership "
                    "record — rerun the rollback to reconcile it")
        print("uninstall hooks: no hooks.json present; nothing to do")
        sys.exit(0)
    if mode == "uninstall" and state is None:
        # No ownership record at all (1de6-1): stage 2 was never
        # installed here, and a literal script path in the file is
        # the USER's registration, never deletion authority. A true
        # no-op — hooks.json is not even read for stripping.
        print("uninstall hooks: no install-time ownership record; "
              "stage 2 owns nothing, removed nothing")
        sys.exit(0)
    if mode == "install" and not existed:
        # A target absent at install start is a NEW baseline: hooks this
        # run creates are this run's, whatever a stale record said
        # about a file that has since been removed (b55f t3-5).
        state, legacy = None, False
    raw_before = None
    before_mode = 0o644
    backup_path = target_path + ".bak-braind-hooks"
    if existed:
        if not stat.S_ISREG(os.lstat(target_path).st_mode):
            raise SystemExit(f"codex install: {target_path} is not a regular "
                             "file; refusing to read or replace it")
        before_mode = os.lstat(target_path).st_mode & 0o7777
        with open(target_path, "rb") as f:
            raw_before = f.read()
    _cur_target_id = None
    if existed:
        try:
            _ct = os.lstat(target_path)
            _cur_target_id = [_ct.st_dev, _ct.st_ino]
        except OSError:
            _cur_target_id = None
    cur_sha = _sha(raw_before) if raw_before is not None else None
    # Original presence comes from the install-time record when one
    # exists; only a first-ever merge may derive it from the disk.
    created_flag = bool(state["created_hooks_json"]) if state else not existed
    # A settled installer-created file whose current bytes are not the
    # recorded published digest has gained user-authored content
    # (b55f t3-1): a byte digest proves WE published bytes only until
    # the user edits them — from the first observed divergence the
    # file is the user's, so creation ownership (restore-absence
    # deletion, backup suppression) is relinquished for good rather
    # than re-recorded over the edited document on reinstall.
    if state and not legacy and existed and created_flag \
            and (state.get("installed_sha256") is None
                 or cur_sha != state.get("installed_sha256")):
        created_flag = False
    # Publication identity (9f8c-4): even at the recorded digest, a
    # file that is not the very inode this installer's publication
    # put in place is an independent byte-identical replacement —
    # creation ownership does not transfer to it. A record without
    # that evidence (older writers) cannot distinguish the two
    # histories either, so it likewise preserves the file.
    if state and not legacy and existed and created_flag:
        _pub_id = state.get("published_target_id")
        if not isinstance(_pub_id, list) \
                or list(_pub_id) != _cur_target_id:
            created_flag = False
    # Publication provenance governs registration removal too
    # (9f8ct3-1): a hooks.json whose bytes are exactly the recorded
    # published bytes but whose inode is NOT the one this
    # installer's publication put in place is an independent
    # replacement file — byte equality transfers no ownership of
    # its registration or metadata to the installer, so a rollback
    # that would strip a recorded entry of the selected stage
    # refuses and leaves the replacement byte-for-byte intact.
    # (An intent reconciled by recovery THIS run is exempt: the
    # pending operation's own record, not byte equality alone,
    # ties the surviving document to the operation it interrupted.)
    if mode == "uninstall" and state and not legacy and existed \
            and not _reconciled_intent \
            and isinstance(state.get("published_target_id"), list) \
            and list(state["published_target_id"]) != _cur_target_id \
            and state.get("installed_sha256") is not None \
            and cur_sha == state.get("installed_sha256") \
            and any(stage == "all-hooks" or e.get("stage") == stage
                    for e in (state.get("installed") or [])):
        raise SystemExit(
            "codex install: hooks.json holds the recorded "
            "published bytes on a different inode than the one "
            "this installer published — an independent "
            "replacement file keeps its own registration (byte "
            "equality is not ownership), so rollback refuses "
            "before touching it and retains the ownership "
            "record; remove the registration from the "
            "replacement manually if you do not want it, then "
            "rerun")
    doc = json.loads(raw_before.decode("utf-8")) if existed else {"hooks": {}}
    if not isinstance(doc, dict):
        raise SystemExit("hooks.json: top-level value is not an object; refusing")
    hooks = doc.get("hooks") or {}
    if not isinstance(hooks, dict):
        raise SystemExit("hooks.json: 'hooks' is not an object; refusing")
    # The pre-merge document, for the formatting-only test at publish
    # time (1de6t5-1): a merge that changes no parsed content must
    # publish nothing, whatever serialization (a missing final
    # newline included) the user's bytes use.
    _doc_before_key = json.dumps(doc, sort_keys=True, default=str) \
        if existed else None
    # Provably pristine output of the shipped v1 installer (07414d0),
    # judged on the PRE-merge document (b55f t3-6): only description+
    # hooks keys, the exact 07414d0 (or this checkout's) description,
    # and exactly one SessionStart group holding exactly one literal
    # managed command hook and nothing else. Anything less exact under
    # a v1 marker is unprovable: the file is preserved and the legacy
    # rollback limitation reported.
    legacy_pristine = False
    if legacy and created_flag and set(doc) <= {"description", "hooks"} \
            and doc.get("description") in (LEGACY_07414D0_DESCRIPTION,
                                           snippet_description) \
            and set(hooks) == {"SessionStart"} \
            and isinstance(hooks.get("SessionStart"), list) \
            and len(hooks["SessionStart"]) == 1:
        _g = hooks["SessionStart"][0]
        if isinstance(_g, dict) and set(_g) == {"hooks"} \
                and isinstance(_g.get("hooks"), list) and len(_g["hooks"]) == 1:
            _h = _g["hooks"][0]
            legacy_pristine = isinstance(_h, dict) \
                and set(_h) == {"type", "command"} \
                and _h.get("type") == "command" \
                and managed_name(_h.get("command", "")) == "braind-session-start.sh"
    if legacy_pristine:
        # Exact serialization too (9f8c-3): the historical writer
        # (07414d0 install.sh:592) always emitted json.dump with
        # indent=2 and ensure_ascii, hooks key first for a
        # created file, plus a final newline. Bytes that differ
        # in any of that — a removed final newline included —
        # are bytes that writer never emitted, whatever the
        # parsed document looks like.
        # The command spelling is derived independently too
        # (9f8ct3-3): the historical writer emitted shlex.quote of
        # the absolute path, never the observed spelling copied
        # back — a user re-quoting (bare -> double-quoted) must not
        # canonicalize into pristine output.
        _observed_cmd = hooks["SessionStart"][0]["hooks"][0]["command"]
        _tok = _literal_token(_observed_cmd)
        _expected_cmd = shlex.quote(_tok) if _tok is not None else None
        _canon = {"hooks": {"SessionStart": [{"hooks": [
            {"type": "command",
             "command": _expected_cmd}]}]},
            "description": doc.get("description")}
        legacy_pristine = _expected_cmd is not None \
            and _observed_cmd == _expected_cmd \
            and raw_before == (
                json.dumps(_canon, indent=2) + "\n").encode("utf-8")
    legacy_limit = legacy and created_flag and mode == "uninstall" \
        and not legacy_pristine
    # Upgrading an edited v1 installation must not launder it into a
    # deletable v2 one (b55f t5-1): a v1 marker carries creation
    # ownership into the v2 record ONLY when the pre-merge document
    # is provably pristine shipped-legacy output. Edited legacy
    # bytes are the user's — the upgrade records created=false, so a
    # later revert removes the managed entry and keeps the file,
    # exactly as a direct v1 rollback does.
    if mode == "install" and legacy and created_flag \
            and not legacy_pristine:
        created_flag = False
    # Ownership for stripping (b55f t2-3): with a v2 record, ONLY the
    # exact recorded (event, command) entries of the selected stage
    # are ours — the current checkout's snippet proves nothing, and
    # a stage that owns no recorded entries is a true no-op. With
    # no record at all nothing is owned (9f8c-3, below); only a v1
    # legacy record uses the confined literal path-shape rule.
    recorded = list(state.get("installed") or []) if state else []
    use_recorded = state is not None and not legacy
    strip_recorded = {}   # (event, command) -> recorded entry
    strip_scripts = set(strip)
    stage_of = {}
    for _s, _names in STAGE_SCRIPTS.items():
        for _n in _names:
            stage_of[_n] = _s
    if mode == "uninstall":
        if use_recorded:
            cand = [e for e in recorded
                    if stage == "all-hooks" or e.get("stage") == stage]
            if not cand:
                print(f"uninstall hooks: stage {stage} owns no recorded "
                      "entries; nothing to do")
                sys.exit(0)
            strip_recorded = {(e["event"], e["command"]): e for e in cand}
            strip_scripts = set()
        elif not strip_scripts:
            print(f"uninstall hooks: stage {stage} ships nothing in this "
                  "checkout; nothing to do")
            sys.exit(0)
    else:
        strip_recorded = {(e["event"], e["command"]): e for e in recorded
                          if e.get("script") in add}
        if use_recorded:
            # With a v2 record, ownership on reinstall is ONLY the
            # recorded (event, command) identities (b55f t5-3): a
            # literal path match must not reach an unrecorded
            # registration the user authored under another event.
            # The path-shape rule below is for legacy merges only
            # (a first-ever merge owns nothing, 9f8c-3), and is
            # confined to each script's own event there too.
            strip_scripts = set()
    # A recorded identity owns ONE identifiable occurrence (b55f
    # t6-1/t7-2, 9f8c-2/5), decided BEFORE any mutation: exactly
    # one occurrence matching the COMPLETE recorded registration
    # (event, raw command, recorded group metadata and hook
    # definition). An edited lone occurrence is preserved and
    # refuses; two exact occurrences are ambiguous and refuse —
    # consuming the first command match removed a user's
    # registration and left the installer's own registered.
    owned_occ = set()  # (event, group index, hook index)
    protected_entries = list(state.get("protected") or []) if state else []
    for (_ev, _cmd), _entry in strip_recorded.items():
        _occ = []
        _gs = hooks.get(_ev)
        if isinstance(_gs, list):
            for _gi, _g in enumerate(_gs):
                if not isinstance(_g, dict) \
                        or not isinstance(_g.get("hooks"), list):
                    continue
                _base = {k: v for k, v in _g.items() if k != "hooks"}
                for _hi, _h in enumerate(_g["hooks"]):
                    if isinstance(_h, dict) and _h.get("command") == _cmd:
                        _occ.append((_gi, _hi, _base,
                                     json.dumps(_g, sort_keys=True,
                                                default=str), _h))
        # A SHRINKEN pool of indistinguishable occurrences is
        # ambiguous (1de6-3): the record expects its one owned
        # occurrence plus every protected occurrence it cannot tell
        # from the owned one (same group base, same hook definition
        # where recorded). Fewer surviving — but at least one — means
        # one of them disappeared and nothing says which: refuse and
        # RETAIN the record instead of reporting the owned hook gone.
        # Missing identity fields refuse, never authorize
        # (9f8ct3-2): an entry with no recorded group metadata
        # cannot establish which occurrence is the installer's, and
        # treating the absent fields as wildcards let a stripped
        # record remove a matcher- and timeout-edited hook.
        # A complete historical 4-field entry (the only format
        # _valid_entry still admits without group_base) establishes
        # its identity only within the exact published document:
        # group metadata may be treated as unspecified ONLY while
        # the surviving bytes are the recorded published bytes,
        # and the hook must still match the plain published form.
        if "group_base" not in _entry \
                and not (state.get("installed_sha256") is not None
                         and cur_sha == state.get("installed_sha256")):
            raise SystemExit(
                f"codex install: the recorded entry for {_cmd} "
                f"in {_ev} carries no group metadata, so its "
                "complete registration identity cannot be "
                "established from this record over a document "
                "that diverges from the recorded published bytes "
                "— refusing before touching anything and "
                "retaining the ownership record; restore the "
                "complete record or remove the registration "
                "manually, then rerun")
        _own_base = _entry.get("group_base") \
            if "group_base" in _entry else None
        _own_hook = _effective_hook(_entry)
        def _indist(_base, _hook):
            return (_own_base is None or _base is None
                    or _base == _own_base) \
                and (_hook is None or _hook == _own_hook)
        _pool = [o for o in _occ if _indist(o[2], o[4])]
        _indist_prot = sum(
            1 for _p in protected_entries
            if _p.get("event") == _ev and _p.get("command") == _cmd
            and _indist(_p.get("group_base") if "group_base" in _p else None,
                        _p.get("hook")))
        if _indist_prot and 0 < len(_pool) < 1 + _indist_prot:
            raise SystemExit(
                f"codex install: {_ev} held {1 + _indist_prot} "
                f"indistinguishable registrations of {_cmd} (one "
                "installer-owned, the rest recorded as not owned) "
                f"but only {len(_pool)} survive(s), and the record "
                "cannot tell which occurrence disappeared — refusing "
                "before touching anything and retaining the ownership "
                "record; remove the surviving registration(s) you do "
                "not want kept, then rerun")
        # Occurrences the record names as NOT owned (b55f t8-2) are
        # never candidates, reserved by the shared selection routine
        # (1de6t3-1): exact protected definitions (group base AND
        # hook together) are reserved BEFORE any matcher-only
        # fallback, so when two groups acquire the same matcher the
        # fallback cannot consume the installer's occurrence and
        # expose the protected timeout-17 hook as the owned one.
        # The fallback (a hook edit the group still distinguishes,
        # 1de6t2-2) applies only to a unique candidate; ambiguity
        # refuses here with the record retained.
        _rel_prot = [_p for _p in protected_entries
                     if _p.get("event") == _ev
                     and _p.get("command") == _cmd]
        # Two occurrences matching the complete recorded
        # registration are ambiguous BEFORE any reservation
        # (9f8c-5): a protected entry with the identical recorded
        # definition cannot identify which copy it names either,
        # so reservation by count or list order is no evidence.
        if sum(1 for _o in _occ
               if (_own_base is None or _o[2] == _own_base)
               and _o[4] == _own_hook) > 1:
            raise SystemExit(
                f"codex install: {_ev} registers the recorded "
                f"command {_cmd} as several occurrences matching "
                "the complete recorded registration, and no "
                "recorded evidence (a protected entry with the "
                "same definition included) identifies which ONE "
                "is the installer's — refusing before touching "
                "anything and retaining the ownership record; "
                "remove the duplicate registration(s) you do not "
                "want kept, then rerun")
        # The removal fingerprint is the COMPLETE resulting event
        # array, group and hook positions included (1de6t5-3):
        # group-local remainders can tie ([braind, audit] and
        # [audit, braind] both leaving [audit]) while removing one
        # candidate or the other changes different positions.
        def _full_effect(_gi2, _hi2):
            return json.dumps(
                [{**_g2, "hooks": [
                    _hx for _jx, _hx in enumerate(_g2["hooks"])
                    if not (_gj == _gi2 and _jx == _hi2)]}
                 if isinstance(_g2, dict) and isinstance(
                     _g2.get("hooks"), list) else _g2
                 for _gj, _g2 in enumerate(_gs)],
                sort_keys=True, default=str)
        try:
            _reserved = _reserve_protected(
                [(_o[2], _o[4], _full_effect(_o[0], _o[1]))
                 for _o in _occ],
                _rel_prot, _own_base, _own_hook)
        except ValueError:
            raise SystemExit(
                f"codex install: {_ev} holds a registration of "
                f"{_cmd} recorded as not owned whose surviving "
                "occurrence(s) it cannot tell apart from the "
                "owned one (removing one or another changes "
                "different user entries, or a matcher-only edit "
                "fits both histories), and the install-time ownership "
                "record cannot identify which occurrence it owns "
                "— refusing before touching anything and "
                "retaining the ownership record; remove the "
                "duplicate registration(s) you do not want kept, "
                "then rerun")
        _occ = [_o for _i, _o in enumerate(_occ)
                if _i not in _reserved]
        if not _occ:
            continue
        # Ownership is the COMPLETE recorded registration (9f8c-2):
        # the recorded event and raw command (already matched),
        # the recorded group metadata and the complete recorded
        # hook definition. A lone same-command occurrence whose
        # matcher or hook definition was edited is a user-edited
        # registration, never deletable on the command alone; and
        # TWO exact occurrences are ambiguous with no exceptions
        # (9f8c-5) — identical sole-hook groups and equal-removal
        # adjacent duplicates included, because neither occurrence
        # carries evidence identifying it as the installer's.
        _exact = [o for o in _occ
                  if (_own_base is None or o[2] == _own_base)
                  and o[4] == _own_hook]
        if not _exact:
            raise SystemExit(
                f"codex install: {_ev} still registers the recorded "
                f"command {_cmd}, but no surviving occurrence "
                "matches the complete recorded registration (its "
                "group metadata and hook definition were edited, "
                "e.g. a matcher or timeout was changed) — the "
                "edited registration is preserved and this "
                "operation refuses before touching anything, "
                "retaining the ownership record; restore the "
                "recorded registration or remove the edited one, "
                "then rerun")
        if len(_exact) > 1:
            raise SystemExit(
                f"codex install: {_ev} registers the recorded "
                f"command {_cmd} as {len(_exact)} occurrences "
                "matching the complete recorded registration, and "
                "no recorded evidence identifies which ONE is the "
                "installer's — refusing before touching anything "
                "and retaining the ownership record; remove the "
                "duplicate registration(s) you do not want kept, "
                "then rerun")
        owned_occ.add((_ev, _exact[0][0], _exact[0][1]))
    satisfied_unowned = set()
    if mode == "install" and use_recorded:
        # A desired registration the RECORD does not own must never
        # be claimed or duplicated (b55f t6-1): e.g. the record
        # names checkout A's command but the user already updated
        # hooks.json to this checkout B's — inserting B would run
        # the hook twice, and recording B would let a later revert
        # delete the user's own registration. Refuse the ambiguous
        # merge before anything is published; the user resolves it
        # (revert the old record or remove their duplicate) first.
        # Comparison is by validated literal path (b55f t7-4): any
        # supported quoting of B's absolute path collides. Scoped to
        # what this merge would actually introduce: an unowned copy
        # of the desired path collides unless the RECORD already
        # owns that literal path (a same-checkout refresh then
        # replaces nothing and a user duplicate stays the user's),
        # and when no owned occurrence exists to refresh in place,
        # ANY unowned managed registration of the same script in
        # the event collides — appending ours would duplicate it.
        for _nm in sorted(add):
            _ev, _tpl, _hook = desired[_nm]
            _want = _hook["command"]
            _want_tok = _literal_token(_want)
            _recorded_tok = any(
                _e.get("script") == _nm
                and _literal_token(_e["command"]) == _want_tok
                for _e in strip_recorded.values())
            _has_owned_occ = any(_o[0] == _ev for _o in owned_occ)
            # A protective record that owns NOTHING but already
            # names this literal path as protected (the older
            # description-only state, 1de6t7-6) is not a different
            # checkout's claim: the registration is known-unowned
            # and already satisfies the install, so it is kept in
            # place unclaimed instead of refusing or duplicating.
            # Satisfaction is the COMPLETE current registration
            # against the shipped template (1de6t8-6) — the event,
            # the group base (matcher) and the hook definition:
            # a stale protected record naming the command path
            # alone never substitutes for that validation, so a
            # registration since narrowed to resume-only does NOT
            # satisfy stage 2 and falls through to the collision
            # refusal below, preserved.
            _tpl_base2 = {k: v for k, v in _tpl.items()
                          if k != "hooks"}
            def _reg_satisfies(_base, _h):
                return _base == _tpl_base2 \
                    and isinstance(_h, dict) \
                    and set(_h) == set(_hook) and all(
                        _h[k] == _hook[k] for k in _hook
                        if k != "command") \
                    and _literal_token(_h.get("command")) == _want_tok
            _prot_satisfied = not recorded and any(
                _p.get("event") == _ev
                and "group_base" in _p and "hook" in _p
                and _reg_satisfies(_p.get("group_base", {}),
                                   _p.get("hook"))
                for _p in protected_entries)
            _collision = None
            _gs = hooks.get(_ev)
            if isinstance(_gs, list):
                for _gi, _g in enumerate(_gs):
                    if not isinstance(_g, dict) \
                            or not isinstance(_g.get("hooks"), list):
                        continue
                    for _hi, _h in enumerate(_g["hooks"]):
                        if not isinstance(_h, dict) \
                                or (_ev, _gi, _hi) in owned_occ:
                            continue
                        _c = _h.get("command")
                        if _literal_token(_c) is not None \
                                and _literal_token(_c) == _want_tok \
                                and not _recorded_tok \
                                and not _prot_satisfied:
                            _collision = _c
                        elif _prot_satisfied \
                                and _reg_satisfies(
                                    {k: v for k, v in _g.items()
                                     if k != "hooks"}, _h):
                            satisfied_unowned.add(_nm)
                        elif not _has_owned_occ \
                                and managed_name(_c) == _nm:
                            _collision = _c
            if _collision is not None:
                raise SystemExit(
                    f"codex install: {_ev} already registers "
                    f"{_collision} but the install-time ownership "
                    "record does not own that registration (it "
                    "records a different checkout's command) — "
                    "refusing to claim or duplicate a user-supplied "
                    "hook; revert stage 2 for the recorded checkout "
                    "first, or remove the duplicate registration, "
                    "then reinstall")
    # Without a recorded identity, hook SHAPE is never ownership
    # (9f8c-3): a matching path suffix cannot establish who
    # registered a hook. With no record at all, an existing
    # registration of a shipped script in its own event is the
    # user's — on install an exactly-satisfying one (this
    # checkout's literal path under the shipped template) is kept
    # in place UNOWNED, and every other form (a previous
    # checkout's path, a matcher/timeout variant, duplicates)
    # refuses the conflicting merge before anything is claimed,
    # emptied or duplicated. Only a v1 legacy RECORD retains the
    # historical shape rule below (the marker is its evidence,
    # confined to the shipped template's group base and hook
    # shape); on a legacy revert a user-shaped copy is kept.
    shape_claimable = set()  # (event, group index, hook index)
    for _nm in sorted(strip_scripts):
        _ev, _tpl, _htpl = desired.get(
            _nm, (EVENT_OF[_nm], {},
                  {"type": "command", "command": ""}))
        _tpl_base = {k: v for k, v in _tpl.items() if k != "hooks"}
        _occs2 = []
        _occ_tokens = []
        _claims_list = []
        _per_group_claims = []
        _claim_group_sizes = []  # hooks-list size per claimable occ
        _gs = hooks.get(_ev)
        if isinstance(_gs, list):
            for _gi, _g in enumerate(_gs):
                if not isinstance(_g, dict) \
                        or not isinstance(_g.get("hooks"), list):
                    continue
                _base = {k: v for k, v in _g.items() if k != "hooks"}
                _gclaims = 0
                for _hi, _h in enumerate(_g["hooks"]):
                    if not isinstance(_h, dict) \
                            or managed_name(_h.get("command")) != _nm:
                        continue
                    _claim = _base == _tpl_base \
                        and set(_h) == set(_htpl) and all(
                            _h[k] == _htpl[k] for k in _htpl
                            if k != "command")
                    _occs2.append(_claim)
                    _occ_tokens.append(
                        _literal_token(_h.get("command")))
                    if _claim:
                        _gclaims += 1
                        _claim_group_sizes.append(len(_g["hooks"]))
                        _claims_list.append((_ev, _gi, _hi))
                _per_group_claims.append(_gclaims)
        # A legacy record claims a shape occurrence only when it
        # is the SINGLE such occurrence (9f8c-5): several plain
        # copies cannot all be the one historical registration,
        # so none is claimable and all are preserved. Ambiguous
        # legacy duplicates REFUSE a rollback (9f8ct3-3) — the
        # same ownership rule as modern records — instead of
        # reporting a successful no-op over live registrations.
        if legacy and mode == "uninstall" and len(_claims_list) > 1:
            raise SystemExit(
                f"codex install: {_ev} holds "
                f"{len(_claims_list)} plain registrations of "
                f"{_nm} under a legacy v1 record, and the marker "
                "cannot tell which one the historical installer "
                "placed — refusing the rollback before touching "
                "anything; remove the duplicate registration(s) "
                "you do not want kept, then rerun")
        # An edited installer-created legacy document is preserved
        # IN FULL (9f8ct3-3): only provably pristine historical
        # output is claimable under a created-file marker, so any
        # divergence (a removed final newline included) means no
        # registration removal either, exactly as a modern edited
        # record stops being installer-owned.
        if legacy and len(_claims_list) == 1 \
                and not (mode == "uninstall" and created_flag
                         and not legacy_pristine):
            shape_claimable.add(_claims_list[0])
        if mode == "install" and _nm in add and state is None \
                and _occs2:
            _want_tok9 = _literal_token(_htpl.get("command"))
            if any(_t != _want_tok9 for _t in _occ_tokens):
                raise SystemExit(
                    f"codex install: {_ev} already registers "
                    f"{_nm} from a different checkout path, and no "
                    "ownership record proves that registration is "
                    "this installer's to replace — a matching path "
                    "shape is not ownership, so refusing the "
                    "conflicting relocation before changing "
                    "hooks.json, minting a backup or recording "
                    "ownership; remove that registration or revert "
                    "it from its own checkout, then rerun")
            if len(_occs2) > 1:
                raise SystemExit(
                    f"codex install: {_ev} already registers "
                    f"{len(_occs2)} occurrences of {_nm}, and no "
                    "ownership record distinguishes any of them "
                    "from user configuration — refusing before "
                    "changing hooks.json, minting a backup or "
                    "recording ownership; remove the registration(s) "
                    "you do not want kept, then rerun")
            if _occs2[0]:
                satisfied_unowned.add(_nm)
        if mode == "install" and _nm in add \
                and any(_c > 1 for _c in _per_group_claims):
            # Historical adoption is a SINGLE occurrence per group
            # (1de6t3-4): one historical installation placed one hook
            # in a group, so several plain candidates in ONE group
            # (e.g. two checkouts' commands in one unfiltered group
            # beside a user audit hook) cannot all be its
            # registration, and no record says which slot it placed.
            # Preserve the file and refuse before any is claimed,
            # deleted or recorded as owned.
            raise SystemExit(
                f"codex install: {_ev} already registers "
                f"{max(_per_group_claims)} plain occurrences of "
                f"{_nm} in a single group in the shipped form (e.g. "
                "from different checkouts), and no ownership record "
                "says which single occurrence a historical "
                "installation placed there — refusing before "
                "changing hooks.json, minting a backup or recording "
                "ownership; remove the registration(s) you do not "
                "want kept, then rerun")
        if mode == "install" and _nm in add \
                and sum(_per_group_claims) > 1:
            # No duplicate exception (9f8c-5): several plain
            # occurrences across groups — sole-hook duplicate
            # groups included — carry no evidence saying which
            # one a historical installation placed, and deduping
            # them would erase a registration (and can shift a
            # user hook's trust index), so refuse before anything
            # is claimed or changed.
            raise SystemExit(
                f"codex install: {_ev} already registers "
                f"{sum(_per_group_claims)} plain occurrences of "
                f"{_nm} across several groups, "
                "and no ownership record says which one a "
                "historical installation placed — refusing before "
                "changing hooks.json, minting a backup or recording "
                "ownership; remove the registration(s) you do not "
                "want kept, then rerun")
        if mode == "install" and _nm in add and _occs2 \
                and not all(_occs2):
            raise SystemExit(
                f"codex install: {_ev} already registers this "
                f"checkout's {_nm} in a form no shipped installer "
                "writes (e.g. under a matcher or with a timeout) "
                "and no ownership record distinguishes "
                "it from user configuration — refusing before "
                "changing hooks.json or claiming any occurrence; "
                "remove or adjust that registration, then rerun")
    # Merge in place (b55f F7/t2-6): Codex trust keys carry positional
    # indices, so a managed entry is updated at its existing position
    # and a group emptied by removing OUR entry RETAINS its empty
    # slot, keeping every following foreign group at its index. An
    # in-group removal before a foreign hook cannot retain a hook
    # slot, so those foreign commands are collected for a re-review
    # warning naming the affected hook.
    placed = set()
    placed_group_created = {}  # script -> installer appended its group
    placed_group_base = {}     # script -> that group's non-hooks keys
    placed_hook = {}           # script -> exact hook dict published
    placed_claimable = {}      # script -> merge introduced/replaced it
    # Document metadata this merge introduces into a PRE-EXISTING
    # document (1de6-7), recorded per placed entry so rollback can
    # restore the user's document exactly: an event key, the hooks
    # key itself, and an added description are installer scaffolding
    # only when absent before; an existing description — the empty
    # string included — is user-authored and never overwritten.
    _pre_hooks_key_created = bool(existed and "hooks" not in doc)
    _pre_desc_sha = None if (existed and "description" in doc) \
        else _sha(snippet_description.encode("utf-8"))
    _pre_desc_present = bool(existed and "description" in doc)
    _pre_desc_value_sha = _sha(doc["description"].encode("utf-8")) \
        if _pre_desc_present and isinstance(doc.get("description"), str) \
        else None
    _pre_events = set(hooks)
    placed_meta = {}           # script -> introduced-metadata record
    def _meta_for(rec, event_created, in_place=False):
        # Metadata ownership is computed from the CURRENT pre-merge
        # document (1de6t2-6): a historical flag describes the
        # earlier document and carries forward only for an in-place
        # refresh of the recorded occurrence while that metadata
        # still survives (hooks/event keys holding that occurrence;
        # an installer-added description only while byte-identical).
        # A fresh placement into a user replacement inherits none.
        if rec and in_place:
            if not _pre_desc_present:
                _dsha = _pre_desc_sha
            elif rec.get("description_added_sha256") is not None \
                    and rec["description_added_sha256"] \
                    == _pre_desc_value_sha:
                _dsha = rec["description_added_sha256"]
            else:
                _dsha = None
            return {"event_created": rec.get("event_created",
                                             event_created),
                    "hooks_key_created": rec.get(
                        "hooks_key_created", _pre_hooks_key_created),
                    "description_added_sha256": _dsha}
        return {"event_created": event_created,
                "hooks_key_created": _pre_hooks_key_created,
                "description_added_sha256": _pre_desc_sha}
    removed_count = 0
    found_recorded = set()
    displaced = []
    stripped = {}
    group_meta = {}  # event -> per-group {"droppable": bool}, parallel
    for event, groups in hooks.items():
        if not isinstance(groups, list):
            stripped[event] = groups
            continue
        kept_groups = []
        metas = []
        for gi, grp in enumerate(groups):
            if not isinstance(grp, dict) or not isinstance(grp.get("hooks"), list):
                kept_groups.append(grp)
                metas.append({"droppable": False})
                continue
            kept, seen_removed, removed_recs = [], False, []
            base = {k: v for k, v in grp.items() if k != "hooks"}
            for hi, h in enumerate(grp["hooks"]):
                cmd = h.get("command", "") if isinstance(h, dict) else ""
                # A recorded identity owns only the ONE occurrence
                # the pre-scan identified from its recorded group
                # metadata (b55f t6-1/t7-2): every other identical
                # copy is a registration the user duplicated
                # themselves and stays foreign, on reinstall and
                # revert alike.
                rec = strip_recorded.get((event, cmd)) \
                    if (event, gi, hi) in owned_occ else None
                name = managed_name(cmd) if isinstance(h, dict) else None
                owned = rec is not None or (name is not None
                                            and name in strip_scripts
                                            and EVENT_OF[name] == event
                                            and (event, gi, hi)
                                            in shape_claimable)
                if owned:
                    eff = (rec or {}).get("script") or name
                    if rec is not None:
                        found_recorded.add((event, cmd))
                    if mode == "install" and eff in add and eff not in placed \
                            and desired[eff][0] == event:
                        _merged = {**h, **desired[eff][2]}
                        # An EQUIVALENT existing command already
                        # satisfies the install (1de6t7-3): when the
                        # raw command names the very literal path
                        # this merge wants (trailing whitespace, a
                        # fully single-quoted spelling, any other
                        # supported literal form) and every other
                        # hook key already matches, preserve the
                        # raw spelling untouched. Normalizing it
                        # would be a rewrite this merge INTRODUCED,
                        # and placed_claimable below would read
                        # that self-made difference as deletion
                        # authority over a user registration.
                        # Separate prior-installation evidence (a
                        # record, legacy included) is the only
                        # thing that may adopt such a registration.
                        if rec is None and not legacy \
                                and _literal_token(cmd) is not None \
                                and _literal_token(cmd) \
                                == _literal_token(
                                    desired[eff][2].get("command")) \
                                and {k: v for k, v in _merged.items()
                                     if k != "command"} \
                                == {k: v for k, v in h.items()
                                    if k != "command"}:
                            _merged = h
                        kept.append(_merged)
                        placed.add(eff)
                        # Ownership follows only what this merge
                        # actually INTRODUCED or REPLACED (1de6t6-1):
                        # an in-place hook the merge leaves byte-for-
                        # value unchanged was already satisfied before
                        # we arrived, so a metadata-only publication
                        # (an added description or event key) must
                        # never convert that pre-existing registration
                        # into ours. A prior record (rec) or a legacy
                        # record is the prior-installation evidence
                        # that keeps an unchanged refresh claimable.
                        placed_claimable[eff] = bool(
                            kept[-1] != h or rec is not None or legacy)
                        placed_hook[eff] = kept[-1]
                        placed_meta[eff] = _meta_for(rec, False,
                                                      in_place=True)
                        # An in-place placement inherits group creation
                        # only from the install-time record it replaced
                        # AND only while the group's base is still the
                        # recorded one (b55f t5-2): a matcher (or any
                        # non-hooks key) the user added to an
                        # installer-appended group is user-authored, so
                        # a differing base relinquishes group ownership
                        # — the hook entry stays owned, the edited
                        # group is preserved (as an empty slot) on
                        # revert rather than dropped.
                        placed_group_created[eff] = bool(
                            rec and rec.get("group_created")
                            and rec.get("group_base", {}) == base)
                        placed_group_base[eff] = base
                    else:
                        removed_count += 1
                        seen_removed = True
                        if rec is not None:
                            removed_recs.append(rec)
                    continue
                if seen_removed and isinstance(cmd, str) and cmd \
                        and cmd not in displaced:
                    displaced.append(cmd)
                kept.append(h)
            kept_groups.append({**grp, "hooks": kept})
            # Droppable on revert only from the record (b55f t3-7):
            # emptied in this run, and every removed entry was recorded
            # in a group THIS installer appended with exactly this base.
            metas.append({"droppable": bool(
                mode == "uninstall" and not kept and removed_recs
                and all(r.get("group_created")
                        and r.get("group_base", {}) == base
                        for r in removed_recs))})
        stripped[event] = kept_groups
        group_meta[event] = metas
    _desc_suppressed = False
    if mode == "install":
        # An existing description is preserved verbatim, empty string
        # included (1de6-7); only an ABSENT key gets the snippet's.
        # A merge that will OWN nothing adds no metadata at all
        # (1de6t7-6): a description-only publication over an
        # already-satisfied user registration created a state its
        # own reinstall rejected and its rollback could not clean
        # up. Owning nothing means publishing nothing — the
        # document stays byte-identical, repeat installs are
        # idempotent, and rollback trivially restores exact prior
        # bytes. The protective record is still settled below so
        # the registration stays named as not owned.
        _will_own = any(placed_claimable.get(_n) for _n in placed) \
            or any(_n in add and _n not in placed
                   and _n not in satisfied_unowned for _n in desired) \
            or any(e.get("script") not in add for e in recorded)
        if "description" not in doc and _will_own:
            doc["description"] = snippet_description
        elif "description" not in doc:
            _desc_suppressed = True
        for name, (event, grp_tpl, hook) in desired.items():
            if name in add and name not in placed \
                    and name in satisfied_unowned and any(
                        isinstance(_g, dict)
                        and isinstance(_g.get("hooks"), list)
                        and any(isinstance(_h, dict)
                                and _literal_token(_h.get("command"))
                                == _literal_token(hook["command"])
                                for _h in _g["hooks"])
                        for _g in stripped.get(event, [])
                        if isinstance(stripped.get(event), list)):
                # Already satisfied by a known-unowned registration
                # (1de6t7-6): place nothing, claim nothing.
                placed.add(name)
                placed_claimable[name] = False
                continue
            if name in add and name not in placed:
                base = {k: v for k, v in grp_tpl.items() if k != "hooks"}
                # Reuse a pre-existing empty slot whose base is exactly
                # the installer template's before appending a new group
                # (b55f t3-7); a foreign empty group (e.g. matcher-
                # carrying) never matches and is left alone.
                slot = next((g for g in stripped.get(event, [])
                             if isinstance(g, dict) and g.get("hooks") == []
                             and {k: v for k, v in g.items()
                                  if k != "hooks"} == base), None)
                if slot is not None:
                    slot["hooks"] = [hook]
                    placed_group_created[name] = False
                else:
                    stripped.setdefault(event, []).append(
                        {**base, "hooks": [hook]})
                    placed_group_created[name] = True
                placed_group_base[name] = base
                placed_hook[name] = hook
                placed_claimable[name] = True  # this merge introduced it
                placed_meta[name] = _meta_for(
                    next((e for e in recorded
                          if e.get("script") == name), None),
                    event not in _pre_events)
                placed.add(name)
    if mode == "uninstall":
        # Remove installer-created TRAILING empty slots left by this
        # revert (b55f t3-7): no foreign group follows them, so no
        # trust index shifts, and repeated cycles stop accumulating
        # empty groups. Non-trailing emptied slots stay, keeping every
        # following foreign group at its index (b55f t2-6).
        for event, gs in stripped.items():
            metas = group_meta.get(event, [])
            while isinstance(gs, list) and gs and metas \
                    and metas[-1].get("droppable"):
                gs.pop()
                metas.pop()
        # Remove document metadata the installer itself introduced
        # (1de6-7), only for entries actually removed here and only
        # while still exactly as introduced: an installer-created
        # event key left empty, and a description the installer
        # added (digest-identical; a user edit relinquishes it).
        for (_ev, _cmd), _e in strip_recorded.items():
            if (_ev, _cmd) not in found_recorded:
                continue
            if _e.get("event_created") and stripped.get(_ev) == []:
                del stripped[_ev]
            _dsha = _e.get("description_added_sha256")
            if _dsha and isinstance(doc.get("description"), str) \
                    and _sha(doc["description"].encode("utf-8")) == _dsha:
                del doc["description"]
    doc["hooks"] = stripped
    if mode == "uninstall" and not stripped and any(
            _e.get("hooks_key_created")
            for _k, _e in strip_recorded.items()
            if _k in found_recorded):
        # The hooks key itself was installer-introduced and is now
        # empty: absent restores absent (1de6-7).
        del doc["hooks"]
    # Entries this installer will own in the published file: prior
    # recorded entries still present (never a scan that would claim
    # another checkout's Stop, b55f F8), plus what install placed.
    def present(entry):
        # Presence of the COMPLETE recorded registration (9f8c-2),
        # not of its command alone: an occurrence whose recorded
        # group metadata or hook definition was edited no longer
        # evidences the recorded entry in the published file.
        return any(isinstance(g, dict) and isinstance(g.get("hooks"), list)
                   and ("group_base" not in entry
                        or {k: v for k, v in g.items() if k != "hooks"} \
                        == entry.get("group_base", {}))
                   and any(isinstance(h, dict)
                           and h.get("command") == entry["command"]
                           and h == _effective_hook(entry)
                           for h in g["hooks"])
                   for g in stripped.get(entry["event"], [])
                   if isinstance(stripped.get(entry["event"]), list))
    final_entries = []
    if mode == "uninstall" and use_recorded:
        final_entries = [e for e in recorded
                         if (e["event"], e["command"]) not in strip_recorded
                         and present(e)]
    elif mode == "uninstall":
        _seen = set()
        for ev, gs in stripped.items():
            if not isinstance(gs, list):
                continue
            for g in gs:
                if not isinstance(g, dict) or not isinstance(g.get("hooks"), list):
                    continue
                for h in g["hooks"]:
                    nm = managed_name(h.get("command", "")) if isinstance(h, dict) else None
                    # Only ever WRITE records that pass whole-record
                    # validation on the next load (b55f t3-4): right
                    # event for the script, no duplicate identities.
                    if nm in shipped and ev == EVENT_OF[nm] \
                            and (ev, h["command"]) not in _seen:
                        _seen.add((ev, h["command"]))
                        # Records this writer emits always carry
                        # the complete identity (9f8ct3-2).
                        final_entries.append({"script": nm, "stage": stage_of[nm],
                                              "event": ev, "command": h["command"],
                                              "group_created": False,
                                              "group_base": {k: v for k, v in g.items() if k != "hooks"},
                                              "hook": h})
    else:
        final_entries = [e for e in recorded
                         if e.get("script") not in add and present(e)]
        for nm in sorted(placed):
            if not placed_claimable.get(nm, True):
                # Already-satisfied and never introduced/replaced by
                # this merge (1de6t6-1): it stays the user's, and the
                # protected scan below names it explicitly instead.
                continue
            ev, _tpl, hook = desired[nm]
            final_entries.append(
                {"script": nm, "stage": stage_of[nm], "event": ev,
                 "command": hook["command"],
                 "group_created": placed_group_created.get(nm, False),
                 "group_base": placed_group_base.get(nm, {}),
                 "hook": placed_hook.get(nm, hook),
                 **placed_meta.get(nm, {})})
    # Registrations in a hooks map this installer does NOT own,
    # recorded explicitly so retirement protects them (b55f t7-1):
    # every surviving managed-shaped occurrence in its script's
    # own event that no final entry claims as its ONE occurrence.
    def scan_protected(hmap, owned):
        # Every managed occurrence except the ONE each owned entry
        # claims (by its recorded group base, else a lone/first
        # occurrence) is foreign and named here — including extra
        # occurrences of an OWNED command under other group bases
        # (b55f t8-2: omitting those let a later rollback select a
        # user twin once the owned copy was removed). One entry per
        # occurrence: repeats carry the foreign count.
        occs = []  # (event, group idx, hook idx, script, command, base)
        for ev, gs in hmap.items():
            if not isinstance(gs, list):
                continue
            for gi, g in enumerate(gs):
                if not isinstance(g, dict) \
                        or not isinstance(g.get("hooks"), list):
                    continue
                gbase = {k: v for k, v in g.items() if k != "hooks"}
                for hi, h in enumerate(g["hooks"]):
                    if not isinstance(h, dict):
                        continue
                    nm = managed_name(h.get("command", ""))
                    if nm is None or EVENT_OF[nm] != ev:
                        continue
                    occs.append((ev, gi, hi, nm, h["command"], gbase, h))
        claimed = set()
        for e in owned:
            mine = [o for o in occs
                    if o[0] == e["event"] and o[4] == e["command"]
                    and o[:3] not in claimed]
            # Claim only a UNIQUE complete-registration match
            # (9f8c-2/5): a lone command match, a group-alone
            # match, or the first of several exact matches names
            # no identifiable owned occurrence, so every such
            # occurrence stays protected here.
            _exact_p = [o for o in mine
                        if "group_base" in e
                        and o[5] == e.get("group_base", {})
                        and o[6] == _effective_hook(e)]
            if len(_exact_p) == 1:
                claimed.add(_exact_p[0][:3])
        return [{"script": nm, "stage": stage_of[nm], "event": ev,
                 "command": cmd, "group_created": False,
                 "group_base": gbase, "hook": h}
                for ev, gi, hi, nm, cmd, gbase, h in occs
                if (ev, gi, hi) not in claimed]

    def write_retired(sha_after, hmap):
        """Ownership ended but hooks.json SURVIVES (b55f t7-1):
        settle a protective record — installed empty, surviving
        unowned registrations named in protected — instead of
        deleting the record and reactivating the destructive literal
        path fallback on the next uninstall. State deletion is
        reserved for an ABSENT hooks.json (original-absence restore
        and the absent-target baseline reset)."""
        write_state_obj({"version": 2, "created_hooks_json": False,
                         "installed_sha256": sha_after,
                         "intended_exists": True, "installed": [],
                         "protected": scan_protected(hmap, []),
                         "settled": True, "prior_state": None,
                         "prior_target_exists": True,
                         "prior_target_sha256": sha_after,
                         "legacy_v1": False,
                         "backup_owed": not _backup_regular(backup_path)})

    # Uninstall that removed nothing touches nothing — not the file
    # (not even a reformat), not the backup. Recorded entries already
    # gone from the file are dropped from the record only: the file
    # as it stands (e.g. a user {} replacement) is the user's.
    if mode == "uninstall" and removed_count == 0:
        if use_recorded:
            # Retirement binds to a FRESH read (9f8c-8): the
            # already-gone verdict came from the initial read, and
            # an editor can restore the owned registration before
            # the record write lands. Verify the surviving bytes
            # before AND after writing; on any change restore the
            # prior ownership record and refuse, never report the
            # owned hook gone from the stale read.
            def _fresh_raw9():
                try:
                    if not stat.S_ISREG(os.lstat(target_path).st_mode):
                        return b"\x00not-regular"
                    with open(target_path, "rb") as _f:
                        return _f.read()
                except OSError:
                    return None
            if _fresh_raw9() != raw_before:
                raise SystemExit(
                    "codex install: hooks.json changed after the "
                    "read that found the recorded entries gone, so "
                    "rollback cannot retire ownership from that "
                    "stale read; preserving the surviving document "
                    "and the ownership record — rerun the rollback "
                    "to reconcile it")
            _pre_retire_snap = _snapshot(state)
            if final_entries:
                keep = _snapshot(state)
                keep.update({"installed": final_entries,
                             "created_hooks_json": created_flag,
                             "installed_sha256": cur_sha,
                             "intended_exists": existed,
                             # This path also only OBSERVES cur_sha
                             # (b55f t6-3): a digest diverging from
                             # the last published one is user bytes,
                             # so the first backup stays owed.
                             "backup_owed": bool(
                                 state.get("backup_owed"))
                             or bool(not created_flag
                                     and cur_sha != state.get("installed_sha256")
                                     and not _backup_regular(backup_path)),
                             "protected": scan_protected(
                                 hooks, final_entries)})
                write_state_obj(keep)
            else:
                write_retired(cur_sha, hooks)
            if _fresh_raw9() != raw_before:
                write_state_obj(_pre_retire_snap)
                raise SystemExit(
                    "codex install: hooks.json changed while the "
                    "already-gone rollback was retiring ownership, "
                    "so that verdict came from a stale read; "
                    "preserving the surviving document and "
                    "restoring the prior ownership record — rerun "
                    "the rollback to reconcile it")
            note = ("uninstall hooks: recorded entries already gone; "
                    "hooks.json kept as-is")
        else:
            note = "uninstall hooks: no managed entries present; nothing to do"
        if legacy_limit:
            note += ("; legacy v1 record cannot prove this file is "
                     "pristine shipped-legacy output, so it is preserved "
                     "(legacy rollback limitation)")
        stripped = hooks
    else:
        if mode == "uninstall" and use_recorded:
            # Rollback may report success only on a VERIFIED post-state
            # (1de6-3): each recorded command loses exactly its one
            # found occurrence, and every other command's occurrence
            # count — foreign and protected alike — is unchanged.
            def _counts(_m):
                _c = {}
                for _ev2, _gs2 in _m.items():
                    if not isinstance(_gs2, list):
                        continue
                    for _g2 in _gs2:
                        if not isinstance(_g2, dict) \
                                or not isinstance(_g2.get("hooks"), list):
                            continue
                        for _h2 in _g2["hooks"]:
                            if isinstance(_h2, dict):
                                _k = (_ev2, _h2.get("command"))
                                _c[_k] = _c.get(_k, 0) + 1
                return _c
            _before_c, _after_c = _counts(hooks), _counts(stripped)
            for _k in set(_before_c) | set(_after_c):
                _want = _before_c.get(_k, 0) \
                    - (1 if _k in found_recorded else 0)
                if _after_c.get(_k, 0) != _want:
                    raise SystemExit(
                        "codex install: internal post-state verification "
                        f"failed for {_k} (expected {_want} occurrence(s) "
                        "after rollback) — refusing to publish an "
                        "unverified rollback")
        new_bytes = (json.dumps(doc, indent=2) + "\n").encode("utf-8")
        # Absence restoration (b55f F3/t2-3): only against the recorded
        # published digest, when this revert removes every recorded
        # entry of an installer-created file. A v1 record has no
        # digest, so it stays on the conservative remainder check and
        # still requires an actual removal in this run.
        delete_file = False
        if mode == "uninstall" and created_flag and not final_entries:
            # The remainder after stripping must be installer scaffolding
            # ALONE (no foreign hooks, no extra user keys) — a reinstall
            # may have absorbed user content into the published bytes,
            # and that content keeps the file. The description VALUE is
            # never compared to this checkout (that was the t2-3 bug).
            only_empty = all(
                isinstance(gs, list) and all(
                    isinstance(g, dict) and not g.get("hooks") for g in gs)
                for gs in stripped.values()) \
                and set(doc) <= {"description", "hooks"}
            if use_recorded:
                delete_file = only_empty \
                    and state.get("installed_sha256") is not None \
                    and cur_sha == state.get("installed_sha256") \
                    and isinstance(state.get("published_target_id"),
                                   list) \
                    and list(state["published_target_id"]) \
                    == _cur_target_id \
                    and found_recorded == set(strip_recorded)
            elif state is not None and legacy and removed_count > 0:
                # A v1 record restores absence ONLY for provably
                # pristine shipped-legacy (07414d0) output (b55f t3-6);
                # never for a value merely equal to this checkout's
                # current description on an otherwise user-shaped file.
                delete_file = only_empty and legacy_pristine
        # Formatting-only outcomes publish nothing (1de6t5-1): when
        # the parsed document is unchanged, new_bytes differing only
        # in serialization (e.g. a final newline we would add) is
        # not a publication, and the no-publish/no-claim rules below
        # govern every pre-existing registration in the file.
        modified = delete_file or not existed or (
            new_bytes != raw_before
            and json.dumps(doc, sort_keys=True, default=str)
            != _doc_before_key)
        if not modified:
            # Byte-identical outcome: publish nothing, mint no backup;
            # only settle the ownership record onto the existing bytes.
            # Settling RECORDS the observed digest but does not make
            # those bytes installer-published (b55f t6-3): when the
            # file is user-owned and no first backup exists yet, the
            # backup is still OWED to the first later operation that
            # actually modifies the file, digest match or not.
            # NO PUBLISH, NO CLAIM (1de6t4-1): with no prior record,
            # an unrecorded registration that already satisfies the
            # install was merely OBSERVED here — settling it as
            # installed would let a later revert delete a hook this
            # installer never published, so it stays unowned and no
            # state is written at all. Adoption on a byte-identical
            # outcome requires evidence of a prior installation
            # (an existing record, legacy included), below.
            if final_entries and state is not None and (
                    legacy
                    or state.get("installed") != final_entries
                    or state.get("installed_sha256") != cur_sha):
                # Publication identity carries only from evidence
                # (9f8c-4): a prior record's proven inode still in
                # place, or the inode observed at a provably
                # pristine legacy adoption. Mere observation of a
                # digest here publishes nothing and proves nothing.
                _pub_keep = state.get("published_target_id")
                if not (isinstance(_pub_keep, list)
                        and list(_pub_keep) == _cur_target_id):
                    _pub_keep = _cur_target_id if (
                        legacy and legacy_pristine and created_flag) \
                        else None
                write_state_obj({"version": 2, "created_hooks_json": created_flag,
                                 "published_target_id": _pub_keep,
                                 "installed_sha256": cur_sha,
                                 "intended_exists": True,
                                 "installed": final_entries, "settled": True,
                                 "prior_state": None,
                                 "prior_target_exists": existed,
                                 "prior_target_sha256": cur_sha,
                                 "legacy_v1": False,
                                 "protected": scan_protected(
                                     stripped, final_entries),
                                 "backup_owed": bool(
                                     existed and not created_flag
                                     and not _backup_regular(backup_path))})
            elif not final_entries and not legacy and (
                    state is not None or _desc_suppressed):
                write_retired(cur_sha, stripped)
            if legacy_limit and not delete_file:
                print("warning: legacy v1 hooks ownership record (created "
                      "flag only) cannot prove this hooks.json is pristine "
                      "shipped-legacy installer output, so it is preserved "
                      "rather than deleted — legacy rollback limitation: "
                      "remove hooks.json manually if you want the original "
                      "absence restored")
        else:
            # First pre-hooks backup (b55f F4/t2-5), only when first
            # modifying a pre-existing USER configuration: never for
            # an installer-created file, never from bytes we published,
            # never on a no-op. Published atomically by no-overwrite
            # link of a complete temp; only THIS operation's own temp
            # is ever unlinked (b55f t2-9).
            ours = use_recorded and state.get("installed_sha256") is not None \
                and cur_sha == state.get("installed_sha256")
            # A digest this installer merely OBSERVED while settling
            # a byte-identical outcome still owes the first backup
            # (b55f t6-3): backup_owed, not the digest match, decides.
            owed = bool(state and state.get("backup_owed"))
            # An unusable node at the backup path (1de6-6) can never
            # satisfy the first backup: refuse BEFORE the intent or
            # payload modifies anything, hooks.json included.
            if existed and not created_flag and (owed or not ours) \
                    and _backup_unusable(backup_path):
                raise SystemExit(
                    f"codex install: {backup_path} exists but is not a "
                    "regular file, so the first pre-hooks backup cannot "
                    "be honoured — refusing before modifying hooks.json "
                    "(remove or replace that node, then rerun)")
            # The backup is spent only by a successful publish
            # (9f8ct3-8): the inode THIS operation links is tracked,
            # and _cancel_intent retracts exactly that inode when
            # the publication outcome is known-unpublished, so a
            # refused attempt leaves the one-time name free for the
            # document a later successful retry actually replaces.
            _backup_minted_id = None
            if existed and not created_flag and (owed or not ours) \
                    and not _backup_regular(backup_path):
                fd, btmp = tempfile.mkstemp(dir=target_dir,
                                             prefix=".hooks.bak-braind-",
                                             suffix=".tmp")
                try:
                    with os.fdopen(fd, "wb") as f:
                        f.write(raw_before); f.flush(); os.fsync(f.fileno())
                    os.chmod(btmp, before_mode)
                    try:
                        os.link(btmp, backup_path)
                        _bst = os.lstat(btmp)
                        _backup_minted_id = [_bst.st_dev, _bst.st_ino]
                        fsync_dir(target_dir)
                    except FileExistsError:
                        # A publication collision satisfies the backup
                        # only if what landed there is a regular file
                        # (1de6-6) — still before any hooks.json write.
                        if not _backup_regular(backup_path):
                            raise SystemExit(
                                f"codex install: {backup_path} appeared "
                                "during the backup but is not a regular "
                                "file — refusing before modifying "
                                "hooks.json")
                finally:
                    try: os.unlink(btmp)
                    except OSError: pass
            def check_unchanged():
                if existed:
                    with open(target_path, "rb") as f:
                        if f.read() != raw_before:
                            raise SystemExit("hooks.json changed on disk during merge; rerun to avoid clobbering it")
                elif os.path.lexists(target_path):
                    raise SystemExit("hooks.json appeared on disk during merge; rerun to avoid clobbering it")
            # Final publication is COMPARE-AND-REPLACE against the
            # checked bytes (1de6t6-4): check_unchanged() and the
            # destructive op used to act on the pathname separately,
            # so an editor save between them was overwritten or
            # unlinked. Now an expected-absent target publishes by
            # no-overwrite link, and a present target is first moved
            # to a displaced path and digest-verified there — a
            # later user save is restored untouched (or kept at a
            # reported recovery path if the name was taken again)
            # and the run refuses; the later save always wins.
            def _fresh_displaced_path():
                # A fresh NON-EXISTENT displaced name (1de6t8-1): no
                # empty placeholder file is ever created, so an
                # empty displaced-named file found later is never
                # this installer's to delete.
                while True:
                    _disp = os.path.join(
                        target_dir,
                        ".hooks.braind-displaced-"
                        + os.urandom(6).hex() + ".tmp")
                    if not os.path.lexists(_disp):
                        return _disp
            def _record_displaced(_disp):
                # Provenance BEFORE displacement (1de6t8-1): the
                # pending intent records the displaced name and the
                # CURRENT target's inode identity (the inode the
                # rename/link is about to put there), so recovery
                # may touch exactly that file and no other.
                _tst2 = os.lstat(target_path)
                intent["displaced_target_name"] = \
                    os.path.basename(_disp)
                intent["displaced_target_id"] = [_tst2.st_dev,
                                                  _tst2.st_ino]
                write_state_obj(intent)
            def _displace_target():
                _disp = _fresh_displaced_path()
                _record_displaced(_disp)
                try:
                    os.rename(target_path, _disp)
                except OSError as _e:
                    raise SystemExit(
                        "codex install: hooks.json changed after the "
                        f"final check ({_e}); refusing to overwrite or "
                        "remove the current file — rerun to reconcile it")
                return _disp
            def _displaced_bytes(_disp):
                try:
                    if not stat.S_ISREG(os.lstat(_disp).st_mode):
                        return None
                    with open(_disp, "rb") as _f:
                        return _f.read()
                except OSError:
                    return None
            def _restore_displaced(_disp):
                """Restore displaced bytes at hooks.json; returns a
                recovery path when the name was taken again (the
                displaced file is retained there), else None. The
                restore itself never depends on a single primitive
                (1de6t8-4): link first, then a no-replace rename.
                There is NO plain-rename last resort (9f8c-1): a
                rename after an absence check would overwrite a
                hooks.json saved in between, so if both
                no-overwrite primitives fail the displaced file
                stays at its recorded path for recovery."""
                def _recovery():
                    _rec = target_path + ".braind-recovered"
                    _n = 1
                    while os.path.lexists(_rec):
                        _rec = f"{target_path}.braind-recovered.{_n}"
                        _n += 1
                    try: os.rename(_disp, _rec)
                    except OSError: _rec = _disp
                    return _rec
                try:
                    os.link(_disp, target_path, follow_symlinks=False)
                except FileExistsError:
                    return _recovery()
                except Exception:
                    if os.path.lexists(target_path):
                        return _recovery()
                    try:
                        _rename_noreplace_file(_disp, target_path)
                    except OSError as _ne:
                        if getattr(_ne, "errno", None) == 17 \
                                or os.path.lexists(target_path):
                            return _recovery()
                        return _disp
                    fsync_dir(target_dir)
                    return None
                try: os.unlink(_disp)
                except OSError: pass
                fsync_dir(target_dir)
                return None
            def _cas_refuse(_disp, _what):
                _rec = _restore_displaced(_disp)
                if _rec is None:
                    # Verified restoration (9f8c-9): the outcome is
                    # known unpublished, so the pending intent is
                    # cancelled rather than left to claim a
                    # registration this operation never published.
                    _cancel_intent()
                _tail = (f"the displaced bytes are preserved at {_rec} "
                         "(recovery copy)" if _rec else
                         "the current file was restored untouched")
                raise SystemExit(
                    f"codex install: hooks.json {_what} after the "
                    f"final check; refusing to overwrite or remove "
                    f"it — {_tail}; rerun to reconcile it")
            # Intent BEFORE the payload becomes visible (b55f t2-4),
            # carrying the staged temp's identity (1de6t5-5): the
            # temp is completed first (still invisible at the target
            # name), its [st_dev, st_ino] is recorded in the intent,
            # and only the publish below moves that very inode to
            # hooks.json — recovery can then tie a surviving
            # byte-identical file to THIS publication, never to a
            # user file with merely identical bytes.
            intent = {"version": 2, "created_hooks_json": created_flag,
                      "installed_sha256": None if delete_file else _sha(new_bytes),
                      "intended_exists": not delete_file,
                      "installed": final_entries, "settled": False,
                      "prior_state": _snapshot(state),
                      "prior_target_exists": existed,
                      "prior_target_sha256": cur_sha,
                      "legacy_v1": False, "backup_owed": False,
                      "staged_target_id": None,
                      "staged_target_name": None,
                      "displaced_target_name": None,
                      "displaced_target_id": None,
                      "published_target_id": None,
                      "recovered_target_name": None,
                      "recovered_target_id": None,
                      "recovered_target_sha256": None,
                      "protected": scan_protected(stripped, final_entries)}
            def _retract_minted_backup():
                # Identity-bound retraction (9f8ct3-8): displace
                # the backup name first, then unlink only the
                # displaced inode this operation minted while it
                # still holds exactly the backed-up bytes; anything
                # else is restored no-replace and left alone.
                if _backup_minted_id is None:
                    return
                _bdisp = None
                for _attempt in range(64):
                    _cand = os.path.join(
                        target_dir, ".hooks.bak-displaced-"
                        + os.urandom(6).hex() + ".tmp")
                    if not os.path.lexists(_cand):
                        _bdisp = _cand
                        break
                if _bdisp is None:
                    return
                try:
                    os.rename(backup_path, _bdisp)
                except OSError:
                    return
                _bok = False
                try:
                    _vst = os.lstat(_bdisp)
                    _bok = stat.S_ISREG(_vst.st_mode) \
                        and [_vst.st_dev, _vst.st_ino] \
                        == list(_backup_minted_id) \
                        and _displaced_bytes(_bdisp) == raw_before
                except OSError:
                    _bok = False
                if _bok:
                    try: os.unlink(_bdisp)
                    except OSError: pass
                    try: fsync_dir(target_dir)
                    except OSError: pass
                    return
                try:
                    os.link(_bdisp, backup_path)
                    try: os.unlink(_bdisp)
                    except OSError: pass
                except OSError:
                    try: _rename_noreplace_file(_bdisp, backup_path)
                    except OSError: pass
            def _cancel_intent():
                # Known-unpublished outcome (9f8c-9): restore the
                # prior settled record, or remove a first-install
                # intent, so a failed operation leaves no claim
                # for a registration it never published. The
                # one-time backup is retracted with it (9f8ct3-8):
                # it is spent only by a successful publish.
                try:
                    _retract_minted_backup()
                except Exception:
                    pass
                try:
                    if intent.get("prior_state") is not None:
                        write_state_obj(intent["prior_state"])
                    else:
                        delete_state()
                except Exception:
                    pass
            if delete_file:
                write_state_obj(intent)
                try:
                    check_unchanged()
                    _disp = _displace_target()
                except BaseException:
                    _cancel_intent()
                    raise
                if _displaced_bytes(_disp) != raw_before:
                    _cas_refuse(_disp, "was saved over")
                os.unlink(_disp)  # verified checked bytes, ours to remove
                fsync_dir(target_dir)
                # Rollback success requires a VERIFIED post-state
                # (1de6t7-2): a save that landed in the absence
                # window survives at the target, so absence was
                # NOT restored whatever the displaced file held.
                # Refuse with the intent record retained — recovery
                # on the rerun reconciles ownership against the
                # surviving document instead of retiring it.
                if os.path.lexists(target_path):
                    raise SystemExit(
                        "codex install: a new hooks.json was saved "
                        "while the installer-created file was being "
                        "removed, so the original absence was NOT "
                        "restored; preserving the surviving file "
                        "and retaining the ownership record — rerun "
                        "the rollback to reconcile it")
                removed_created = True
            else:
                fd, tmp_path = tempfile.mkstemp(dir=target_dir, prefix=".hooks.braind-", suffix=".tmp")
                _tmp_disposable = True  # tmp holds only our staged bytes
                _pub_landed = False   # staged inode reached hooks.json
                _pub_restored = False  # a landed exchange was verifiably exchanged back
                try:
                    with os.fdopen(fd, "wb") as f:
                        f.write(new_bytes); f.flush(); os.fsync(f.fileno())
                    os.chmod(tmp_path, before_mode)
                    _tst = os.lstat(tmp_path)
                    intent["staged_target_id"] = [_tst.st_dev,
                                                  _tst.st_ino]
                    # The temp's NAME too (1de6t8-5): after an
                    # exchange it holds the displaced document, and
                    # recovery must verify THAT document before
                    # settling — possible only if intent names it.
                    intent["staged_target_name"] = \
                        os.path.basename(tmp_path)
                    write_state_obj(intent)
                    check_unchanged()
                    if existed:
                        # Atomic compare-and-replace (1de6t7-1): the
                        # staged temp is EXCHANGED with the target,
                        # so hooks.json is never absent and a failed
                        # exchange leaves the original bytes in
                        # place. The displaced bytes (now at the
                        # temp path) are verified against the
                        # checked document; a mismatch exchanges
                        # back and refuses. Where renameat2 is
                        # unavailable there is no safe replacement
                        # operation for an existing target, so the
                        # run refuses before unlinking it (9f8c-1).
                        try:
                            _rename_exchange_file(tmp_path, target_path)
                            _exchanged = True
                        except OSError:
                            _exchanged = False
                        if _exchanged:
                            _tmp_disposable = False
                            _pub_landed = True
                            if _displaced_bytes(tmp_path) != raw_before:
                                _rec_note = ("the current file was "
                                             "restored untouched")
                                try:
                                    _rename_exchange_file(
                                        tmp_path, target_path)
                                except OSError as _e:
                                    _recp = target_path + ".braind-recovered"
                                    _n = 1
                                    while os.path.lexists(_recp):
                                        _recp = (f"{target_path}"
                                                 f".braind-recovered.{_n}")
                                        _n += 1
                                    try: os.rename(tmp_path, _recp)
                                    except OSError: _recp = tmp_path
                                    # Persist the failed comparison
                                    # and the recovery copy's identity
                                    # (9f8ct3-5): without it a retry
                                    # reads only hooks.json (which
                                    # now holds the staged bytes) and
                                    # settles the failed exchange as a
                                    # claim while the displaced save
                                    # sits inactive.
                                    if _recp != tmp_path:
                                        try:
                                            _rb = _displaced_bytes(_recp)
                                            _rst = os.lstat(_recp)
                                            if _rb is not None:
                                                intent["recovered_target_name"] = \
                                                    os.path.basename(_recp)
                                                intent["recovered_target_id"] = \
                                                    [_rst.st_dev, _rst.st_ino]
                                                intent["recovered_target_sha256"] = \
                                                    _sha(_rb)
                                                write_state_obj(intent)
                                        except Exception:
                                            pass
                                    raise SystemExit(
                                        "codex install: hooks.json "
                                        "was saved over after the "
                                        f"final check and restoring "
                                        f"it failed ({_e}); the "
                                        f"displaced bytes are "
                                        f"preserved at {_recp} "
                                        "(recovery copy) — rerun to "
                                        "reconcile it")
                                if _displaced_bytes(tmp_path) == new_bytes:
                                    _tmp_disposable = True
                                else:
                                    _recp = target_path + ".braind-recovered"
                                    _n = 1
                                    while os.path.lexists(_recp):
                                        _recp = (f"{target_path}"
                                                 f".braind-recovered.{_n}")
                                        _n += 1
                                    try: os.rename(tmp_path, _recp)
                                    except OSError: _recp = tmp_path
                                    _rec_note = (f"a newer intervening "
                                                 f"edit is preserved "
                                                 f"at {_recp} (recovery "
                                                 "copy)")
                                _pub_restored = True
                                raise SystemExit(
                                    "codex install: hooks.json was "
                                    "saved over after the final "
                                    "check; refusing to overwrite "
                                    f"it — {_rec_note}; rerun to "
                                    "reconcile it")
                            os.unlink(tmp_path)  # verified old bytes
                            _tmp_disposable = True
                            _pub_landed = True
                        else:
                            # No safe replacement operation on this
                            # filesystem (9f8c-1): without an atomic
                            # exchange, freeing the hooks.json name
                            # for the staged link would require
                            # unlinking whatever occupies it at that
                            # moment — an editor's atomic save after
                            # the inode/byte verification would be
                            # deleted unseen. Refuse BEFORE unlinking
                            # the existing target; the intent is
                            # cancelled as known-unpublished (9f8c-9).
                            raise SystemExit(
                                "codex install: replacing hooks.json "
                                "safely needs an atomic exchange "
                                "(renameat2), which is unavailable on "
                                "this filesystem — refusing before "
                                "unlinking the existing hooks.json, "
                                "whose current bytes are untouched; "
                                "rerun on a filesystem with exchange "
                                "support")
                    else:
                        try:
                            os.link(tmp_path, target_path)
                            _pub_landed = True
                        except FileExistsError:
                            raise SystemExit(
                                "codex install: hooks.json appeared "
                                "after the final check; preserving "
                                "the intervening file and refusing "
                                "to overwrite it — rerun to "
                                "reconcile it")
                    if _tmp_disposable:
                        try: os.unlink(tmp_path)
                        except OSError: pass
                    fsync_dir(target_dir)
                except BaseException:
                    # The staged temp may hold displaced user bytes
                    # after an exchange: only a verified disposable
                    # temp is ever unlinked by cleanup.
                    if _tmp_disposable:
                        try: os.unlink(tmp_path)
                        except OSError: pass
                    # Known outcomes leave no intent (9f8c-9):
                    # failures before publication, and failures
                    # after a verified exchange-back restoration,
                    # restore the prior record (or remove a
                    # first-install intent). A landed exchange
                    # that was not restored retains its intent
                    # for recovery to reconcile.
                    if not _pub_landed or _pub_restored:
                        _cancel_intent()
                    raise
            if not delete_file:
                # Ownership settles only on a VERIFIED surviving
                # document (1de6t8-2): an editor save that lands
                # after the exchange (restoring its prior document,
                # managed registration included) must not let a
                # replacement rollback retire ownership while the
                # owned registration survives. The surviving file
                # must BE the staged inode holding the published
                # bytes; anything else preserves the document and
                # retains the pending intent for the rerun.
                _post_ok = False
                try:
                    _pst = os.lstat(target_path)
                    if stat.S_ISREG(_pst.st_mode) \
                            and intent.get("staged_target_id") \
                            == [_pst.st_dev, _pst.st_ino]:
                        with open(target_path, "rb") as _f:
                            _post_ok = _f.read() == new_bytes
                except OSError:
                    _post_ok = False
                if not _post_ok:
                    raise SystemExit(
                        "codex install: hooks.json was saved over "
                        "after publication, so the surviving "
                        "document is not the one this operation "
                        "published; preserving it and retaining "
                        "the pending ownership record (nothing was "
                        "retired) — rerun to reconcile it")
            if final_entries or not delete_file:
                settled = dict(intent)
                settled.update({"settled": True, "prior_state": None,
                                # Retain publication identity as
                                # published_target_id (9f8c-4): the
                                # post-check above proved the
                                # surviving hooks.json IS this inode.
                                "published_target_id":
                                    intent.get("staged_target_id"),
                                "staged_target_id": None,
                                "staged_target_name": None,
                                "displaced_target_name": None,
                                "displaced_target_id": None,
                                "recovered_target_name": None,
                                "recovered_target_id": None,
                                "recovered_target_sha256": None,
                                "prior_target_exists": not delete_file,
                                "prior_target_sha256": intent["installed_sha256"]})
                if not final_entries:
                    # Protective retirement (b55f t7-1): the file
                    # survives with nothing owned — it is the
                    # user's, and its unowned registrations stay
                    # named in intent's protected scan.
                    settled.update({
                        "created_hooks_json": False,
                        "backup_owed": not _backup_regular(backup_path)})
                write_state_obj(settled)
                if mode == "uninstall" and not delete_file:
                    # Verify ACROSS settlement (9f8ct3-4): the
                    # pre-settle check above cannot see an editor
                    # save that lands during write_state_obj, and
                    # retiring ownership over it reported success
                    # while the owned hook survived. If the
                    # surviving target is no longer the published
                    # staged inode with the published bytes, restore
                    # the pending intent and refuse.
                    _settle_ok = False
                    try:
                        _sst = os.lstat(target_path)
                        if stat.S_ISREG(_sst.st_mode) \
                                and intent.get("staged_target_id") \
                                == [_sst.st_dev, _sst.st_ino]:
                            with open(target_path, "rb") as _f:
                                _settle_ok = _f.read() == new_bytes
                    except OSError:
                        _settle_ok = False
                    if not _settle_ok:
                        write_state_obj(intent)
                        raise SystemExit(
                            "codex install: hooks.json changed "
                            "while the rollback was settling, so "
                            "the retired ownership was computed "
                            "from a document that no longer "
                            "survives; preserving the surviving "
                            "document and restoring the pending "
                            "ownership record (nothing was retired) "
                            "— rerun the rollback to reconcile it")
            else:
                delete_state()
                if mode == "uninstall" and delete_file \
                        and os.path.lexists(target_path):
                    # Same cross-settlement check for the deletion
                    # path (9f8ct3-4): ownership retires only on
                    # verified absence AFTER the record deletion.
                    write_state_obj(intent)
                    raise SystemExit(
                        "codex install: a hooks.json was saved "
                        "while the installer-created file's "
                        "absence was being settled, so absence "
                        "was NOT restored; preserving the "
                        "surviving file and restoring the pending "
                        "ownership record — rerun the rollback "
                        "to reconcile it")
            for cmd in displaced:
                print(f"warning: removing a managed hook shifted foreign "
                      f"hook {cmd} within its group, changing its "
                      "positional trust key — re-review that hook via "
                      "/hooks in an interactive Codex session")
            if legacy_limit and not delete_file:
                print("warning: legacy v1 hooks ownership record (created "
                      "flag only) cannot prove this hooks.json is pristine "
                      "shipped-legacy installer output, so it is preserved "
                      "rather than deleted — legacy rollback limitation: "
                      "remove hooks.json manually if you want the original "
                      "absence restored")
finally:
    os.close(lock_fd)  # the lock file itself is never unlinked (t2-8)
if removed_created:
    print("uninstall hooks: removed installer-created hooks.json (original absence restored)")
elif note:
    print(note)
else:
    print(f"{mode} hooks: events now {', '.join(sorted(stripped)) or '(none)'}")
PY
  say "$mode hooks handled for $target"
}

trust_next_steps() {
  # Double-fire warning from the PARSED TOML (b55f F11): any inline
  # event definition under [hooks] — plain, indented, dotted, or
  # [[hooks.<Event>]] array-of-tables spelling — fires alongside
  # hooks.json. [hooks.state] trust hashes are state, not definitions.
  if [ -f "$CODEX_HOME/config.toml" ] && python3 - "$CODEX_HOME/config.toml" <<'PY'
import sys
path = sys.argv[1]
try:
    import tomllib
    with open(path, "rb") as f:
        hooks = tomllib.load(f).get("hooks")
except ImportError:
    import re
    text = open(path, encoding="utf-8").read()
    named = re.findall(r"(?m)^\s*\[\[?hooks\.([A-Za-z0-9_-]+)", text)
    bare = re.search(r"(?m)^\s*\[hooks\]\s*$", text) and \
        re.search(r"(?m)^\s*(SessionStart|Stop|PreCompact|PostCompact)\s*=", text)
    sys.exit(0 if (any(n != "state" for n in named) or bare) else 1)
except Exception:
    sys.exit(1)
if not isinstance(hooks, dict):
    sys.exit(1)
defs = {k: v for k, v in hooks.items() if k != "state"}
sys.exit(0 if any(v not in (None, [], {}) for v in defs.values()) else 1)
PY
  then
    say "WARNING: $CODEX_HOME/config.toml has inline [hooks] event definitions — Codex treats them as equivalent to hooks.json and fires BOTH, so hooks would run twice; remove one form"
  fi
  local q_lifecycle q_install q_script
  q_lifecycle=$(printf '%q' "$ROOT/hooks/tests/test_lifecycle_hooks.sh")
  q_install=$(printf '%q' "$ROOT/install.sh")
  q_script=$(printf '%q' "$ROOT/hooks/scripts/braind-session-start.sh")
  cat <<EOF
$(say "hooks merged but INACTIVE until trusted — they will NOT fire yet")
  Human trust step (never done by this installer): start Codex
  interactively (codex), run /hooks, review the braind-session-start
  definition, and trust it there. Trust records a per-hook hash of
  the hook DEFINITION: editing the script does not invalidate it,
  but editing the definition (hooks.json entry or command — e.g.
  reinstalling from a different checkout path) requires /hooks
  re-review before it fires again. Never use
  --dangerously-bypass-hook-trust for live use (scratch probes only).
  Verify in scratch instead of trusting this output. The sentinel
  below parses THIS RUN's rollout JSONL under sessions/ (files newer
  than the pre-run marker only) and prints HOOK-SENTINEL-OK only if
  a TOP-LEVEL response_item carries a developer message payload
  whose payload.internal_chat_message_metadata_passthrough
  content_item_kinds names hooks.additional_context at an index
  whose CORRESPONDING payload.content text EQUALS EXACTLY the
  startup pointer this checkout's shipped script emits (computed
  live below by running that script — braind strings elsewhere in
  the record, an unrelated sentence that merely contains its
  phrases, a nested or tool-result copy of a hook record, a probe
  codeword, an assistant message merely mentioning the kind, an
  older rollout, or the model's reply prove nothing):
    bash $q_lifecycle
    tmp=\$(mktemp -d) && [ -n "\$tmp" ] && CODEX_HOME="\$tmp" bash $q_install --hooks >/dev/null && touch "\$tmp/.braind-sentinel-marker" && sleep 1 && CODEX_HOME="\$tmp" codex exec --dangerously-bypass-hook-trust 'reply with exactly: ok' >/dev/null && exp=\$(printf '%s' '{"hook_event_name":"SessionStart","source":"startup"}' | bash $q_script | python3 -c 'import json,sys; print(json.load(sys.stdin)["hookSpecificOutput"]["additionalContext"],end="")') && [ -n "\$exp" ] && python3 -c 'import glob,json,os,sys; root=os.path.join(sys.argv[1],"sessions"); mark=os.path.getmtime(os.path.join(sys.argv[1],".braind-sentinel-marker")); files=[p for p in glob.glob(root+"/**/*.jsonl",recursive=True) if os.path.getmtime(p)>=mark]; hit=lambda e: isinstance(e,dict) and e.get("type")=="response_item" and isinstance(e.get("payload"),dict) and e["payload"].get("type")=="message" and e["payload"].get("role")=="developer" and isinstance(e["payload"].get("internal_chat_message_metadata_passthrough"),dict) and isinstance(e["payload"].get("content"),list) and any(k=="hooks.additional_context" and i<len(e["payload"]["content"]) and isinstance(e["payload"]["content"][i],dict) and (e["payload"]["content"][i].get("text") or "")==sys.argv[2] for i,k in enumerate(e["payload"]["internal_chat_message_metadata_passthrough"].get("content_item_kinds") or [])); found=any(hit(e) for p in files for line in open(p) for e in [json.loads(line)] if line.strip()); sys.exit(0 if found else 1)' "\$tmp" "\$exp" && echo HOOK-SENTINEL-OK # scratch CODEX_HOME only, never live
  Negative control: run it in a SEPARATE fresh scratch home
  (a new mktemp -d, a fresh rollout) WITHOUT --hooks:
  HOOK-SENTINEL-OK must NOT print there. Never reuse the positive
  run's scratch home for the control — an earlier rollout in it
  would fool a whole-tree search, not prove firing.
EOF
}

if [ "$UNINSTALL" = 1 ]; then
  # A genuinely absent home is a terminal successful uninstall,
  # decided BEFORE either phase dispatches (b55f t6-4): there is no
  # directory descriptor to lock, and running the phases unlocked
  # let a concurrent first install interleave into a hooks-only
  # residue no serial ordering produces. An existing but unusable
  # path is NOT this case — acquire_home_lock refuses it.
  if [ "$DRY" = 0 ] && [ ! -e "$CODEX_HOME" ] && [ ! -L "$CODEX_HOME" ]; then
    say "uninstall done (stage ${STAGE:-all}): $CODEX_HOME does not exist; nothing is installer-owned, removed nothing"
    exit 0
  fi
  acquire_home_lock
  case "$STAGE" in
    "") merge_hooks uninstall all-hooks; stage1 uninstall ;;
    1) stage1 uninstall ;;
    2|3) merge_hooks uninstall "$STAGE" ;;
  esac
  [ "$DRY" = 1 ] || say "uninstall done (stage ${STAGE:-all})"
  exit 0
fi

[ "$WANT_STAGE" -ge 2 ] && hooks_target_preflight
acquire_home_lock
stage1 install
if [ "$WANT_STAGE" -ge 2 ]; then
  merge_hooks install "$WANT_STAGE"
fi
[ "$DRY" = 1 ] || say "done (stage $WANT_STAGE); check skills with: ls $CODEX_HOME/skills"
# Hooks output ends with the human trust step + scratch verify, not a
# success claim: merged-but-untrusted hooks do not fire at all.
if [ "$WANT_STAGE" -ge 2 ] && [ "$DRY" = 0 ]; then
  trust_next_steps
fi
