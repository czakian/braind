#!/usr/bin/env bash
# Install braind's agy client: the nine braind skills and their thirty
# conversational aliases, copied into agy's probe-proven global skills
# dir (~/.gemini/config/skills, item 22). Idempotent: rerun after
# pulling a skill change; only the skill dirs this repo ships are
# (re)written, foreign skills in the destination are left alone.
#
# MCP registration is NOT written here: this installer verifies
# `brains` in $AGY_CONFIG_DIR/mcp_config.json read-only and prints the
# `agy mcp add ...` command (the same hint the root install.sh prints)
# when it is missing. mcp_config.json is never edited.
#
# With --hooks, also merge the named-hook snippet from
# hooks/hooks.json (braind-session-start and the next-item-48
# braind-bus-pointer on SessionStart, the item-29 braind-stop-sweep
# on Stop) into $AGY_CONFIG_DIR/hooks.json —
# the file agy loads hooks from. Guarantees (muse installer 74cd
# rules, agy-adapted): only EXACT managed identities are ever
# replaced/removed — a named key braind-* AND a command that is one
# shell token, an absolute normalized path whose final five
# components are clients/agy/hooks/scripts/<managed script> (a
# wrapper, extra args, a same-directory foreign script, a relative or
# double-slash or near-miss path, or that exact path under a foreign
# named key are foreign and kept — cad-mcp's eng-guard-* groups
# included); commands are built from the absolute script path and
# shell-quoted once; the hooks.json write is atomic (same-directory
# temp + fsync + rename onto the symlink-resolved target, mode
# preserved, our advisory lock held across the read-modify-write,
# best-effort (bytes, mode) recheck retried from fresh bytes if an
# unlocked writer races us); the first pre-hooks backup
# (hooks.json.bak-braind-hooks beside the resolved file) is created
# once under the lock and never overwritten. --uninstall-hooks
# removes only the managed entries (no skill work). --dry-run writes
# nothing at all.
#
# Refusals: this installer never writes settings.json (agy does not
# load hooks there) and never writes AGENTS.md/GEMINI.md anywhere
# (that delivery is a separate layer). All destinations are
# overridable for tests, which must never touch a live ~/.gemini:
# AGY_CONFIG_DIR (default ~/.gemini/config) holds hooks.json and
# mcp_config.json; AGY_SKILLS_DIR defaults to $AGY_CONFIG_DIR/skills.
#
#   clients/agy/install.sh [--dry-run] [--hooks]
#   clients/agy/install.sh [--dry-run] --uninstall-hooks
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO="$(cd "$ROOT/../.." && pwd)"
AGY_CONFIG_DIR="${AGY_CONFIG_DIR:-$HOME/.gemini/config}"
AGY_SKILLS_DIR="${AGY_SKILLS_DIR:-$AGY_CONFIG_DIR/skills}"
DRY=0
HOOKS=0
UNINSTALL_HOOKS=0
while [ $# -gt 0 ]; do
  case "$1" in
    --dry-run) DRY=1; shift ;;
    --hooks) HOOKS=1; shift ;;
    --uninstall-hooks) UNINSTALL_HOOKS=1; shift ;;
    -h|--help) sed -n '2,43p' "$0"; exit 0 ;;
    *) echo "agy install: unknown option $1" >&2; exit 2 ;;
  esac
done
if [ "$UNINSTALL_HOOKS" = 1 ] && [ "$HOOKS" = 1 ]; then
  echo "agy install: --uninstall-hooks and --hooks are mutually exclusive" >&2; exit 2
fi

say() { printf '\033[1m[agy install]\033[0m %s\n' "$*"; }

copy_skills() {
  if [ "$DRY" = 1 ]; then
    echo "  would copy skills: $ROOT/skills/* -> $AGY_SKILLS_DIR/"
    return 0
  fi
  mkdir -p "$AGY_SKILLS_DIR"
  local n=0 d s
  for d in "$ROOT"/skills/*/; do
    s="$(basename "$d")"
    [ -f "$d/SKILL.md" ] || continue
    mkdir -p "$AGY_SKILLS_DIR/$s"
    cp -R "$ROOT/skills/$s/." "$AGY_SKILLS_DIR/$s/"
    n=$((n+1))
  done
  say "copied $n skills -> $AGY_SKILLS_DIR"
}

check_mcp() {
  # Read-only: is `brains` registered in mcp_config.json? Never edits it.
  local cfg="$AGY_CONFIG_DIR/mcp_config.json"
  if [ -f "$cfg" ] && python3 - "$cfg" <<'PY' >/dev/null 2>&1
import json, sys
doc = json.load(open(sys.argv[1], encoding="utf-8"))
servers = doc.get("mcpServers") if isinstance(doc, dict) else None
found = isinstance(servers, dict) and "brains" in servers
found = found or (isinstance(doc, dict) and "brains" in doc)
sys.exit(0 if found else 1)
PY
  then
    say "brains already registered in $cfg"
    return 0
  fi
  local bin bh h b
  bin="$(command -v braind || echo braind)"
  bh="${BRAIND_HOME:-$HOME/.braind}"
  h=$(printf %q "BRAIND_HOME=$bh") b=$(printf %q "$bin")
  say "brains not registered for agy in $cfg — register it (never written here):"
  echo "  agy mcp add --env $h brains $b connect"
}

merge_hooks() { # mode(install|uninstall)
  local mode="$1"
  local target="$AGY_CONFIG_DIR/hooks.json"
  if [ "$DRY" = 1 ]; then
    echo "  would $mode hooks: $ROOT/hooks/hooks.json -> $target (BRAIND_REPO=$REPO)"
    return 0
  fi
  if [ "$mode" = uninstall ] && [ ! -e "$target" ]; then
    say "no hooks.json at $target; nothing to uninstall"
    return 0
  fi
  mkdir -p "$(dirname "$target")"
  # hooks.json creation and the once-only ORIGINAL backup happen
  # inside the python merge, under the advisory lock (muse 74cd).
  python3 - "$mode" "$ROOT/hooks/hooks.json" "$target" "$REPO" <<'PY'
import fcntl, json, os, shlex, sys, tempfile, time
mode, snippet_path, target_path, repo = sys.argv[1:5]
MANAGED = {"braind-session-start.sh", "braind-stop-sweep.sh", "braind-bus-pointer.sh"}
MANAGED_TAIL = ["clients", "agy", "hooks", "scripts"]

def is_managed(named_key, command):
    """Exact installer-owned identity ONLY: a named key braind-* AND
    a command that is one shell token — the absolute, normalized path
    whose final five components are exactly
    clients/agy/hooks/scripts/<managed script>, the only shape this
    installer writes (shlex.quote of an os.path.join under the repo).
    Wrappers, extra args, env prefixes, relative/double-slash paths,
    near-miss names, other scripts in that directory, and the exact
    path under a foreign named key are foreign and kept."""
    if not isinstance(named_key, str) or not named_key.startswith("braind-"):
        return False
    if not isinstance(command, str) or not command.strip():
        return False
    try:
        tokens = shlex.split(command)
    except ValueError:
        return False
    if len(tokens) != 1:
        return False
    token = tokens[0]
    if not os.path.isabs(token) or os.path.normpath(token) != token:
        return False
    parts = token.split("/")
    return (len(parts) >= 6 and parts[-5:-1] == MANAGED_TAIL
            and parts[-1] in MANAGED)

def merged_doc(raw):
    """The full hooks document with managed entries re-derived,
    computed from the raw on-disk bytes (a retry starts fresh)."""
    doc = json.loads(raw.decode("utf-8"))
    if not isinstance(doc, dict):
        raise SystemExit("hooks.json: top level must be a JSON object of named hooks")
    out = {}
    for name, grp in doc.items():
        if not isinstance(grp, dict):
            out[name] = grp  # foreign top-level value, kept verbatim
            continue
        new_grp, changed = {}, False
        for event, entries in grp.items():
            if not isinstance(entries, list):
                new_grp[event] = entries
                continue
            kept = [h for h in entries
                    if not (isinstance(h, dict)
                            and is_managed(name, h.get("command", "")))]
            if len(kept) != len(entries):
                changed = True
            if kept or not entries:
                new_grp[event] = kept
        if not changed:
            out[name] = grp
        elif new_grp:
            out[name] = new_grp
        # else: the group held only managed entries — drop it
    if mode == "install":
        with open(snippet_path, encoding="utf-8") as f:
            snippet = json.load(f)
        for name, events in snippet.items():
            if not isinstance(events, dict):
                raise SystemExit(f"hooks/hooks.json: {name} is not an object")
            grp = out.get(name)
            if grp is None:
                grp = {}
            elif not isinstance(grp, dict):
                raise SystemExit(f"hooks.json: {name} is not an object; refusing to clobber it")
            else:
                grp = dict(grp)
            out[name] = grp
            for event, entries in events.items():
                built = []
                for h in entries:
                    # Snippet commands: exactly one token,
                    # $BRAIND_REPO/clients/agy/hooks/scripts/<script>.
                    try:
                        toks = shlex.split(h.get("command", ""))
                    except ValueError:
                        toks = []
                    rel = toks[0][len("$BRAIND_REPO/"):] if len(toks) == 1 \
                        and toks[0].startswith("$BRAIND_REPO/") else ""
                    parts = rel.split("/")
                    if len(parts) != 5 or parts[:-1] != MANAGED_TAIL \
                            or parts[-1] not in MANAGED:
                        raise SystemExit(f"hooks/hooks.json: unresolvable command {h.get('command')!r}")
                    absolute = os.path.join(repo, rel)
                    built.append({**h, "command": shlex.quote(absolute)})
                existing = grp.get(event)
                if existing is None:
                    grp[event] = built
                elif isinstance(existing, list):
                    grp[event] = existing + built
                else:
                    raise SystemExit(f"hooks.json: {name}/{event} is not a list; refusing to clobber it")
    return out

def read_snapshot(path):
    """(bytes, mode) from one descriptor, so a racing replacement
    that changes both is never merged with stale metadata."""
    fd = os.open(path, os.O_RDONLY)
    try:
        m = os.fstat(fd).st_mode & 0o7777
        chunks = []
        while True:
            chunk = os.read(fd, 65536)
            if not chunk:
                break
            chunks.append(chunk)
        return b"".join(chunks), m
    finally:
        os.close(fd)

def _merge_under_lock():
    """Read-modify-write under the advisory lock. An unlocked writer
    can still race the read-to-rename; the (bytes, mode) recheck is
    best-effort for such writers (bounded recompute from the fresh
    snapshot); lock-cooperating installers are fully serialized."""
    if not os.path.exists(target_path):
        fd = os.open(target_path, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o644)
        with os.fdopen(fd, "w", encoding="utf-8") as f:
            f.write("{}\n")
    raw_before, cur_mode = read_snapshot(target_path)
    # The ORIGINAL pre-hooks backup: once, under the lock, O_EXCL —
    # a concurrent or later installer can never overwrite it.
    backup_path = target_path + ".bak-braind-hooks"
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
        doc = merged_doc(raw_before)
        fd, tmp_path = tempfile.mkstemp(dir=target_dir, prefix=".hooks.braind-", suffix=".tmp")
        try:
            with os.fdopen(fd, "w", encoding="utf-8") as f:
                json.dump(doc, f, indent=2)
                f.write("\n")
                f.flush()
                os.fsync(f.fileno())
            os.chmod(tmp_path, cur_mode)
            now, now_mode = read_snapshot(target_path)
            if now != raw_before or now_mode != cur_mode:
                raw_before, cur_mode = now, now_mode
                os.unlink(tmp_path)
                time.sleep(0.05 * (attempt + 1))
                continue
            os.replace(tmp_path, target_path)
            dir_fd = os.open(target_dir, os.O_RDONLY)
            try:
                os.fsync(dir_fd)
            finally:
                os.close(dir_fd)
            return doc
        except BaseException:
            try:
                os.unlink(tmp_path)
            except OSError:
                pass
            raise
    raise SystemExit("hooks.json kept changing on disk during merge; rerun to avoid clobbering it")

# Resolve symlinks so the rename lands on the real file and the link
# survives; the lock and backup live beside the resolved target.
target_path = os.path.realpath(target_path)
target_dir = os.path.dirname(target_path)
lock_fd = os.open(target_path + ".braind-lock", os.O_CREAT | os.O_RDWR, 0o644)
try:
    fcntl.flock(lock_fd, fcntl.LOCK_EX)  # serialize our read-modify-write
    doc = _merge_under_lock()
finally:
    os.close(lock_fd)
print(f"{mode} hooks: named groups now {', '.join(sorted(doc)) or '(none)'}")
PY
  say "$mode hooks in $target (original backup preserved beside the resolved file as .bak-braind-hooks)"
}

if [ "$UNINSTALL_HOOKS" = 1 ]; then
  merge_hooks uninstall
  exit 0
fi

copy_skills
[ "$HOOKS" = 1 ] && merge_hooks install
check_mcp
[ "$DRY" = 1 ] || say "done; check with: ls $AGY_SKILLS_DIR"
