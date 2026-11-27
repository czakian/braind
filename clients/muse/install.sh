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
# replaced/removed (a same-directory user script or a wrapper around a
# shipped script is foreign and kept); commands are built from the
# absolute script path and shell-quoted once; the settings write is
# atomic (same-directory temp + rename, mode preserved, coordinated by
# an advisory lock + a changed-on-disk recheck); the first pre-hooks
# backup ($SETTINGS.bak-braind-hooks) is created once and never
# overwritten by reinstalls. The rustfmt-on-write PostToolUse hook is
# NOT part of --hooks: it is global dev tooling behind --rustfmt-hook.
# --uninstall-hooks removes only the managed entries (no skill work).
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
  [ -f "$settings" ] || { mkdir -p "$(dirname "$settings")"; printf '{}\n' > "$settings"; }
  # The ORIGINAL pre-hooks backup is taken once and preserved forever;
  # reinstalls never overwrite it with an already-hooked file.
  if [ ! -e "$settings.bak-braind-hooks" ]; then
    cp "$settings" "$settings.bak-braind-hooks"
  fi
  python3 - "$mode" "$ROOT/hooks/hooks.json" "$settings" "$REPO" "$with_rustfmt" <<'PY'
import fcntl, json, os, re, shlex, sys, tempfile
mode, snippet_path, settings_path, repo, with_rustfmt = sys.argv[1:6]
MANAGED = {"braind-session-start.sh", "braind-stop-sweep.sh",
           "braind-compact-observe.sh", "braind-dispatch-guard.sh",
           "rustfmt-on-write.sh"}
SCRIPT_RE = re.compile(
    r"^.*/clients/muse/hooks/scripts/(" + "|".join(sorted(MANAGED)) + r")$")

def is_managed(command):
    """Exact installer-owned identity ONLY: the whole command is one
    shell token (the historical double-quoted form, the shlex-quoted
    form, or a bare path with no metacharacters left) naming a managed
    script under clients/muse/hooks/scripts/. A wrapper
    (`my-wrapper .../braind-stop-sweep.sh`, 2+ tokens), extra args, env
    prefixes, or a different script in the same directory are foreign."""
    if not isinstance(command, str) or not command.strip():
        return False
    try:
        tokens = shlex.split(command)
    except ValueError:
        return False
    if len(tokens) != 1:
        return False
    return bool(SCRIPT_RE.match(tokens[0]))

settings_dir = os.path.dirname(os.path.abspath(settings_path))
lock_fd = os.open(settings_path + ".braind-lock", os.O_CREAT | os.O_RDWR, 0o644)
try:
    fcntl.flock(lock_fd, fcntl.LOCK_EX)  # coordinate our read-modify-write
    before = os.stat(settings_path)
    with open(settings_path, encoding="utf-8") as f:
        settings = json.load(f)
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
            if event == "PostToolUse" and with_rustfmt != "1":
                continue  # rustfmt is a separate opt-in, never rides --hooks
            built = []
            for grp in groups:
                hooks_out = []
                for h in grp.get("hooks", []):
                    m = re.search(r"\$BRAIND_REPO/(clients/muse/hooks/scripts/[\w.\-]+\.sh)",
                                  h.get("command", ""))
                    if not m:
                        raise SystemExit(f"hooks.json: unresolvable command {h.get('command')!r}")
                    absolute = os.path.join(repo, m.group(1))
                    hooks_out.append({**h, "command": shlex.quote(absolute)})
                built.append({**grp, "hooks": hooks_out})
            stripped[event] = stripped.get(event, []) + built
    settings["hooks"] = stripped
    # Atomic replace: same-directory temp, fsync, preserve mode, rename.
    fd, tmp_path = tempfile.mkstemp(dir=settings_dir, prefix=".settings.braind-", suffix=".tmp")
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as f:
            json.dump(settings, f, indent=2)
            f.write("\n")
            f.flush()
            os.fsync(f.fileno())
        os.chmod(tmp_path, before.st_mode & 0o7777)
        after = os.stat(settings_path)
        if (after.st_mtime_ns, after.st_size) != (before.st_mtime_ns, before.st_size):
            raise SystemExit("settings changed on disk during merge; rerun to avoid clobbering it")
        os.replace(tmp_path, settings_path)
        dir_fd = os.open(settings_dir, os.O_RDONLY)
        try:
            os.fsync(dir_fd)
        finally:
            os.close(dir_fd)
    except BaseException:
        try:
            os.unlink(tmp_path)
        except OSError:
            pass
        raise
finally:
    os.close(lock_fd)
print(f"{mode}: events now {', '.join(sorted(stripped)) or '(none)'}")
PY
  say "$mode hooks in $settings (original backup: $settings.bak-braind-hooks)"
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
