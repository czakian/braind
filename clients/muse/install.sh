#!/usr/bin/env bash
# Install braind's Muse client: the nine braind skills, their thirty
# conversational aliases and the serena skill, into Muse's user skills
# (~/.config/muse/skills) via `muse skills install`. Idempotent: every
# skill is reinstalled with --force, so rerun this after pulling a change
# to a skill. Aliases are then marked user-only, so the model's skill
# listing stays the nine plus serena.
#
# MCP servers are NOT registered here: the repo's root install.sh always
# registers `brains` (and `serena`) for Muse when the CLI is present.
#
# With --hooks, also merge the lifecycle hooks from hooks/hooks.json into
# Muse's user settings (~/.config/muse/settings.json). Guarantees
# (74cd review): only exact installer-owned command identities are ever
# replaced/removed — a literal, component-exact match on the absolute,
# normalized path this installer writes (a same-directory user script,
# a wrapper around a shipped script, a relative or otherwise near-miss
# path is foreign and kept); commands are built from the absolute
# script path and shell-quoted once; the settings write is atomic
# (same-directory temp + rename onto the symlink-resolved target, mode
# preserved — refreshed together with the bytes on every retry, so a
# racing writer's permission tightening survives — coordinated by
# Muse's own .settings.json.lock flock plus our advisory lock held
# across the whole read-modify-write, with a best-effort content
# recheck just before the rename that recomputes from fresh bytes if
# an uncooperative (lock-ignoring) writer raced us; the recheck
# cannot close the final compare-to-rename interval, so unlocked
# writers are only best-effort); the first pre-hooks
# backup ($SETTINGS.bak-braind-hooks, beside the resolved settings
# file) is created once under those locks and never overwritten by
# reinstalls or concurrent installers. Installing the hooks does not enable the Stop
# learn-sweep: it stays inert until a workspace opts in with
# .braind/stop-sweep.enabled (or a session sets BRAIND_STOP_SWEEP=1).
# The rustfmt-on-write PostToolUse hook is NOT part of --hooks: it is
# global dev tooling behind --rustfmt-hook. --uninstall-hooks removes
# only the managed entries (no skill work).
#
#   clients/muse/install.sh [--dry-run] [--hooks [--rustfmt-hook]]
#   clients/muse/install.sh --uninstall-hooks
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO="$(cd "$ROOT/../.." && pwd)"
DRY=0
HOOKS=0
RUSTFMT_HOOK=0
UNINSTALL_HOOKS=0
while [ $# -gt 0 ]; do
  case "$1" in
    --dry-run) DRY=1; shift ;;
    --hooks) HOOKS=1; shift ;;
    --rustfmt-hook) RUSTFMT_HOOK=1; shift ;;
    --uninstall-hooks) UNINSTALL_HOOKS=1; shift ;;
    -h|--help) sed -n '2,27p' "$0"; exit 0 ;;
    *) echo "muse install: unknown option $1" >&2; exit 2 ;;
  esac
done
if [ "$UNINSTALL_HOOKS" = 1 ] && [ "$HOOKS" = 1 ]; then
  echo "muse install: --uninstall-hooks and --hooks are mutually exclusive" >&2; exit 2
fi
if [ "$RUSTFMT_HOOK" = 1 ] && [ "$HOOKS" = 0 ]; then
  echo "muse install: --rustfmt-hook requires --hooks" >&2; exit 2
fi

say() { printf '\033[1m[muse install]\033[0m %s\n' "$*"; }

merge_hooks() { # mode(install|uninstall), with_rustfmt(0|1)
  local mode="$1" with_rustfmt="$2"
  local settings="${MUSE_SETTINGS:-$HOME/.config/muse/settings.json}"
  if [ "$DRY" = 1 ]; then
    echo "  would $mode hooks: $ROOT/hooks/hooks.json -> $settings (BRAIND_REPO=$REPO rustfmt=$with_rustfmt)"
    return 0
  fi
  mkdir -p "$(dirname "$settings")"
  # Settings creation and the once-only ORIGINAL backup happen inside
  # the python merge, under the advisory lock: a check-then-copy out
  # here would let a concurrent first install back up an already-hooked
  # file (74cd concurrent settings safety).
  python3 - "$mode" "$ROOT/hooks/hooks.json" "$settings" "$REPO" "$with_rustfmt" <<'PY'
import fcntl, json, os, shlex, sys, tempfile
mode, snippet_path, settings_path, repo, with_rustfmt = sys.argv[1:6]
MANAGED = {"braind-session-start.sh", "braind-stop-sweep.sh",
           "braind-compact-observe.sh", "braind-dispatch-guard.sh",
           "braind-dispatch-return.sh", "rustfmt-on-write.sh"}
MANAGED_TAIL = ["clients", "muse", "hooks", "scripts"]

def has_active_expansion(command):
    """True when the RAW command would expand or combine something
    at execution time — a $ or backtick outside single quotes, an
    unquoted glob character (53ca #9), or an unquoted shell
    operator / brace expansion / control character (53ca t2 #8:
    shlex.split reads `/usr/bin/true&&/work/...sh` and
    `/work/{a,b}/...sh` as ONE token each, so the raw character
    scan is the only place the compound/expanding shape is
    visible). Such a command is not the literal path this
    installer wrote, however its tokenized suffix looks. Quoted
    literals (the shlex.quote form this installer writes from a
    checkout path containing $ or spaces) stay literal: inside
    quotes the shell neither operates nor brace-expands."""
    in_single = in_double = False
    i = 0
    while i < len(command):
        ch = command[i]
        if in_single:
            if ch == "'":
                in_single = False
        elif in_double:
            if ch == '"':
                in_double = False
            elif ch == "\\":
                i += 1
            elif ch in "$`":
                return True
        else:
            if ch == "'":
                in_single = True
            elif ch == '"':
                in_double = True
            elif ch == "\\":
                i += 1
            elif ch in "$`*?[&|;()<>{}" or ord(ch) < 32:
                return True
        i += 1
    return False

def is_managed(command):
    """Exact installer-owned identity ONLY, matched literally: the whole
    command is one shell token that is an absolute, normalized path
    whose final five components are exactly
    clients/muse/hooks/scripts/<managed script> — the only shape this
    installer writes (shlex.quote of an os.path.join under the repo).
    A wrapper (`my-wrapper .../braind-stop-sweep.sh`, 2+ tokens), extra
    args, env prefixes, a relative path, a doubled slash, a near-miss
    script name, or a different script in the same directory are
    foreign and kept."""
    if not isinstance(command, str) or not command.strip():
        return False
    try:
        tokens = shlex.split(command)
    except ValueError:
        return False
    if len(tokens) != 1:
        return False
    token = tokens[0]
    # Literal absolute path only (53ca #9): POSIX normpath preserves
    # a doubled leading slash, and tokenization alone cannot see an
    # unquoted $ expansion — both are foreign, never stripped.
    if token.startswith("//") or has_active_expansion(command):
        return False
    if not os.path.isabs(token) or os.path.normpath(token) != token:
        return False
    parts = token.split("/")
    return (len(parts) >= 6 and parts[-5:-1] == MANAGED_TAIL
            and parts[-1] in MANAGED)

import time

def merged_settings(raw):
    """The full settings document with hooks merged in, computed from
    the raw on-disk bytes (so a retry starts from the freshest read)."""
    settings = json.loads(raw.decode("utf-8"))
    hooks = settings.get("hooks") or {}
    # Strip exactly the managed entries from every event; keep the rest.
    stripped = {}
    for event, groups in hooks.items():
        kept_groups = []
        for grp in groups if isinstance(groups, list) else []:
            if not isinstance(grp, dict):
                kept_groups.append(grp)
                continue
            kept = [h for h in grp.get("hooks", [])
                    if not (isinstance(h, dict) and is_managed(h.get("command", "")))]
            if kept:
                kept_groups.append({**grp, "hooks": kept})
        if kept_groups:
            stripped[event] = kept_groups
    if mode == "install":
        with open(snippet_path, encoding="utf-8") as f:
            snippet = json.load(f)["hooks"]
        for event, groups in snippet.items():
            built = []
            for grp in groups:
                hooks_out = []
                for h in grp.get("hooks", []):
                    # Snippet commands are exactly one token of the form
                    # $BRAIND_REPO/clients/muse/hooks/scripts/<script>;
                    # resolve that literal shape, nothing looser.
                    try:
                        toks = shlex.split(h.get("command", ""))
                    except ValueError:
                        toks = []
                    rel = toks[0][len("$BRAIND_REPO/"):] if len(toks) == 1 \
                        and toks[0].startswith("$BRAIND_REPO/") else ""
                    if rel.split("/")[:-1] != MANAGED_TAIL \
                            or rel.split("/")[-1:] == [] \
                            or rel.split("/")[-1] not in MANAGED:
                        raise SystemExit(f"hooks.json: unresolvable command {h.get('command')!r}")
                    # rustfmt is a separate opt-in, never rides --hooks:
                    # skip that one hook, not its whole event (item 15
                    # puts the dispatch return-check on PostToolUse too).
                    if rel.split("/")[-1] == "rustfmt-on-write.sh" \
                            and with_rustfmt != "1":
                        continue
                    absolute = os.path.join(repo, rel)
                    hooks_out.append({**h, "command": shlex.quote(absolute)})
                if hooks_out:
                    built.append({**grp, "hooks": hooks_out})
            if built:
                stripped[event] = stripped.get(event, []) + built
    settings["hooks"] = stripped
    return settings, stripped

def read_snapshot(path):
    """(bytes, mode) read together: fstat on the very descriptor the
    bytes came from, so a concurrent replacement that changes both
    contents and permissions is never merged with stale metadata
    (74cd turn 4: a retry must not undo a 0644->0600 tightening)."""
    fd = os.open(path, os.O_RDONLY)
    try:
        mode = os.fstat(fd).st_mode & 0o7777
        chunks = []
        while True:
            chunk = os.read(fd, 65536)
            if not chunk:
                break
            chunks.append(chunk)
        return b"".join(chunks), mode
    finally:
        os.close(fd)

def _merge_under_locks():
    """Read-modify-write the settings under both locks. A writer that
    takes neither lock can still change the file between our read and
    the rename; the content recheck is BEST EFFORT for such writers:
    it recomputes from fresh bytes+mode (bounded retries) when it
    sees the change, but cannot protect the final compare-to-rename
    interval. Lock-cooperating writers (native Muse included) are
    fully serialized."""
    if not os.path.exists(settings_path):
        fd = os.open(settings_path, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o644)
        with os.fdopen(fd, "w", encoding="utf-8") as f:
            f.write("{}\n")
    raw_before, cur_mode = read_snapshot(settings_path)
    # The ORIGINAL pre-hooks backup is taken once, under the locks, and
    # preserved forever: O_EXCL means a concurrent or later installer
    # can never overwrite it with an already-hooked file.
    backup_path = settings_path + ".bak-braind-hooks"
    if not os.path.exists(backup_path):
        try:
            fd = os.open(backup_path, os.O_CREAT | os.O_EXCL | os.O_WRONLY,
                         cur_mode)
        except FileExistsError:
            fd = None
        if fd is not None:
            with os.fdopen(fd, "wb") as f:
                f.write(raw_before)
                f.flush()
                os.fsync(f.fileno())
    for attempt in range(10):
        settings, stripped = merged_settings(raw_before)
        # Atomic replace: same-directory temp, fsync, preserve mode, rename.
        fd, tmp_path = tempfile.mkstemp(dir=settings_dir, prefix=".settings.braind-", suffix=".tmp")
        try:
            with os.fdopen(fd, "w", encoding="utf-8") as f:
                json.dump(settings, f, indent=2)
                f.write("\n")
                f.flush()
                os.fsync(f.fileno())
            os.chmod(tmp_path, cur_mode)
            now, now_mode = read_snapshot(settings_path)
            if now != raw_before or now_mode != cur_mode:
                # An uncooperative writer raced us (74cd turn 5: a
                # chmod-only change counts too — compare the complete
                # (bytes, mode) snapshot); recompute from its bytes
                # AND its mode (never widen tightened perms).
                raw_before, cur_mode = now, now_mode
                os.unlink(tmp_path)
                time.sleep(0.05 * (attempt + 1))
                continue
            os.replace(tmp_path, settings_path)
            dir_fd = os.open(settings_dir, os.O_RDONLY)
            try:
                os.fsync(dir_fd)
            finally:
                os.close(dir_fd)
            return stripped
        except BaseException:
            try:
                os.unlink(tmp_path)
            except OSError:
                pass
            raise
    raise SystemExit("settings kept changing on disk during merge; rerun to avoid clobbering it")

# Resolve symlinks so the atomic rename lands on the real settings file
# (a dotfiles-managed symlink must survive the install, not be replaced
# by a regular file). The locks and the backup live beside the target.
settings_path = os.path.realpath(settings_path)
settings_dir = os.path.dirname(settings_path)
# Two locks, always in this order: Muse's own settings lock
# (.<name>.lock beside the file — the flock Muse itself holds across
# its settings writes, 74cd turn 3) serializes us with Muse; our
# .braind-lock additionally serializes with older braind installers
# that predate the shared lock. The lock is derived from the RESOLVED
# path because native Muse 1.4.25 does the same (verified
# 2026-11-27 in a scratch HOME: `muse mcp add` through a settings
# symlink created .<target-name>.lock beside the TARGET, kept the
# symlink, and blocked while that flock was held; holding a
# configured-path .settings.json.lock did not block it) — so for
# symlinked settings both writers hold the same lock while the
# rename replaces the resolved target (74cd turn 4).
muse_lock_path = os.path.join(settings_dir, "." + os.path.basename(settings_path) + ".lock")
muse_lock_fd = os.open(muse_lock_path, os.O_CREAT | os.O_RDWR, 0o644)
try:
    fcntl.flock(muse_lock_fd, fcntl.LOCK_EX)
    lock_fd = os.open(settings_path + ".braind-lock", os.O_CREAT | os.O_RDWR, 0o644)
    try:
        fcntl.flock(lock_fd, fcntl.LOCK_EX)  # coordinate our read-modify-write
        stripped = _merge_under_locks()
    finally:
        os.close(lock_fd)
finally:
    os.close(muse_lock_fd)
print(f"{mode}: events now {', '.join(sorted(stripped)) or '(none)'}")
PY
  say "$mode hooks in $settings (original backup preserved beside the resolved settings file as .bak-braind-hooks)"
}

if [ "$UNINSTALL_HOOKS" = 1 ]; then
  merge_hooks uninstall 0
  exit 0
fi

command -v muse >/dev/null || { echo "muse install: the muse CLI is not on PATH" >&2; exit 1; }
run() { if [ "$DRY" = 1 ]; then echo "  would run: $*"; else "$@"; fi; }

ALIASES=()
for d in "$ROOT"/skills/*/; do
  s="$(basename "$d")"
  [ -f "$d/SKILL.md" ] || continue
  run muse skills install "$ROOT/skills/$s" --scope user --force >/dev/null
  say "installed skill $s"
  if grep -q "# generated by scripts/gen-aliases.sh" "$d/SKILL.md"; then
    ALIASES+=("$s")
  fi
done
for a in "${ALIASES[@]:-}"; do
  [ -n "$a" ] || continue
  run muse skills user-only "$a" --scope user >/dev/null
done

[ "$HOOKS" = 1 ] && merge_hooks install "$RUSTFMT_HOOK"
[ "$DRY" = 1 ] || say "done; check with: muse skills list"
