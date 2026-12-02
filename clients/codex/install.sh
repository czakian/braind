#!/usr/bin/env bash
# Install braind's Codex client into $CODEX_HOME (default ~/.codex),
# staged exactly as the item-21 regression protocol's canary stages, so
# a regression revert is one command per stage:
#
#   stage 1 (default)   the nine skills -> $CODEX_HOME/skills/ (copies;
#                       C1 proved codex-cli 0.171.0 reads that root),
#                       plus agents/*.toml -> $CODEX_HOME/agents/ when
#                       item 26 ships them (none ship yet)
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
# --force; uninstall removes ONLY a manifest entry whose bytes match
# its recorded digest exactly, so unowned copies always survive),
# destinations are confined to skills//agents/ (manifest keys are
# validated; symlinked parents, dangling/symlink leaves and special
# files are refused by type, never followed or read), hook entries
# match literally as one supported literal shell spelling of the
# absolute normalized path under clients/codex/hooks/scripts/
# (shell expressions ($vars, globs), wrappers, relative/double-slash
# and near-miss lookalikes are foreign and kept; only identities of
# the selected stage that THIS checkout ships are ever stripped).
# hooks.json writes are atomic (same-directory temp + rename, mode
# preserved, advisory lock + content recheck; a hooks.json symlinked
# outside $CODEX_HOME is refused, never followed), the first
# pre-hooks backup (hooks.json.bak-braind-hooks) is published
# atomically (complete temp + no-overwrite link) once and never
# overwritten, and a hooks.json THIS installer created is removed
# again on revert, restoring its original absence. --dry-run: none.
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
    -h|--help) sed -n '2,55p' "$0"; exit 0 ;;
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

manifest = {}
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

def publish_manifest(files):
    payload = json.dumps({"files": dict(sorted(files.items()))}, indent=2) + "\n"
    atomic_write(manifest_path, payload.encode("utf-8"))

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
        st = lstat_or_none(dst)
        bits = st.st_mode & 0o7777 if st is not None else 0o644
        atomic_write(dst, data, bits)
        new_manifest[rel] = sha(dst)
        # Republish after EVERY file: a failure mid-loop can never
        # leave a completed copy outside the manifest (b55f F6), so a
        # retry or a staged revert always sees the written prefix.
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
        if sha(dst) == manifest[rel]:
            os.unlink(dst)
            remaining.pop(rel, None)
            d = os.path.dirname(dst)
            while d.startswith(home) and d != home:
                try: os.rmdir(d)
                except OSError: break
                d = os.path.dirname(d)
        else:
            kept.append(rel)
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
import fcntl, json, os, shlex, stat, sys, tempfile
mode, snippet_path, target_arg, repo, stage = sys.argv[1:6]
STAGE_SCRIPTS = {"2": {"braind-session-start.sh"}, "3": {"braind-stop-sweep.sh"}}
MANAGED = set().union(*STAGE_SCRIPTS.values())
MANAGED_TAIL = ["clients", "codex", "hooks", "scripts"]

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

def managed_name(command):
    """Exact installer-owned identity ONLY (b55f F9): the RAW command
    must be a supported literal spelling of one absolute normalized
    path ending clients/codex/hooks/scripts/<managed script> —
    bare-safe, shlex.quote output (what this installer writes), or a
    legacy double-quoted literal. shlex loses quoting, so the raw
    spelling is checked: $vars, globs and other shell expressions,
    wrappers/extra tokens, and //-leading paths (which POSIX
    normpath preserves) are foreign even if they would resolve here."""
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
    if not (bare_ok or quoted_ok or dq_ok):
        return None
    if not os.path.isabs(token) or token.startswith("//") \
            or os.path.normpath(token) != token:
        return None
    parts = token.split("/")
    if len(parts) >= 6 and parts[-5:-1] == MANAGED_TAIL and parts[-1] in MANAGED:
        return parts[-1]
    return None

# --- target confinement (b55f F2/F3): never silently follow a
# hooks.json symlink out of the explicitly selected CODEX_HOME, never
# read a special file, and an uninstall with no hooks.json is a no-op
# that creates nothing (no placeholder, lock, or backup).
target_path = os.path.abspath(target_arg)
home_dir = os.path.dirname(target_path)
resolved_home = os.path.realpath(home_dir)
if os.path.islink(target_path):
    resolved = os.path.realpath(target_path)
    try:
        inside = os.path.commonpath([resolved, resolved_home]) == resolved_home
    except ValueError:
        inside = False
    if not inside:
        raise SystemExit(
            f"codex install: {target_arg} is a symlink to {resolved}, outside "
            f"{home_dir}; refusing to follow it (point CODEX_HOME at that home "
            "explicitly, or replace the symlink with a regular file)")
    target_path = resolved
target_dir = os.path.dirname(target_path)
state_path = os.path.join(home_dir, ".braind-codex-hooks-state.json")
state_created = False
try:
    _sst = os.lstat(state_path)
except OSError:
    _sst = None
if _sst is not None and stat.S_ISREG(_sst.st_mode):
    try:
        with open(state_path, encoding="utf-8") as f:
            state_created = bool(json.load(f).get("created_hooks_json"))
    except (OSError, ValueError, AttributeError):
        state_created = False
if mode == "uninstall" and not os.path.lexists(target_path):
    print("uninstall hooks: no hooks.json present; nothing to do")
    sys.exit(0)
if os.path.lexists(target_path) \
        and not stat.S_ISREG(os.lstat(target_path).st_mode):
    raise SystemExit(f"codex install: {target_path} is not a regular file; "
                     "refusing to read or replace it")
if mode == "install":
    os.makedirs(target_dir, exist_ok=True)
    os.makedirs(home_dir, exist_ok=True)

def fsync_dir(d):
    fd = os.open(d, os.O_RDONLY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)

def write_state():
    fd, tmp = tempfile.mkstemp(dir=home_dir, prefix=".braind-hooks-state-", suffix=".tmp")
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as f:
            json.dump({"created_hooks_json": True}, f)
            f.write("\n"); f.flush(); os.fsync(f.fileno())
        os.replace(tmp, state_path)
        fsync_dir(home_dir)
    except BaseException:
        try: os.unlink(tmp)
        except OSError: pass
        raise

stripped = {}
removed_created = False
lock_path = target_path + ".braind-lock"
lock_fd = os.open(lock_path, os.O_CREAT | os.O_RDWR, 0o644)
try:
    fcntl.flock(lock_fd, fcntl.LOCK_EX)
    for name in os.listdir(target_dir):
        if name.startswith(".hooks.bak-braind-") and name.endswith(".tmp"):
            try: os.unlink(os.path.join(target_dir, name))
            except OSError: pass
    existed = os.path.lexists(target_path)
    if mode == "uninstall" and not existed:
        print("uninstall hooks: no hooks.json present; nothing to do")
        sys.exit(0)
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
        # First pre-hooks backup, published atomically (b55f F4): the
        # final name appears only via a no-overwrite link of a
        # complete, fsynced temp, so an interrupted copy can never
        # consume the name with a partial file. No backup is minted
        # for an originally-absent target (b55f F3).
        if not os.path.lexists(backup_path):
            fd, btmp = tempfile.mkstemp(dir=target_dir,
                                         prefix=".hooks.bak-braind-",
                                         suffix=".tmp")
            try:
                with os.fdopen(fd, "wb") as f:
                    f.write(raw_before); f.flush(); os.fsync(f.fileno())
                os.chmod(btmp, before_mode)
                try:
                    os.link(btmp, backup_path)
                    fsync_dir(target_dir)
                except FileExistsError:
                    pass
            finally:
                try: os.unlink(btmp)
                except OSError: pass
    created_now = mode == "install" and not existed
    doc = json.loads(raw_before.decode("utf-8")) if existed else {"hooks": {}}
    if not isinstance(doc, dict):
        raise SystemExit("hooks.json: top-level value is not an object; refusing")
    hooks = doc.get("hooks") or {}
    if not isinstance(hooks, dict):
        raise SystemExit("hooks.json: 'hooks' is not an object; refusing")
    # Merge in place (b55f F7): Codex trust keys carry positional
    # indices, so a managed entry is updated at its existing
    # group/hook position, groups with no managed entry (including
    # pre-existing empty groups) keep their exact position and value,
    # and only a group emptied by removing OUR entry is dropped.
    placed = set()
    stripped = {}
    for event, groups in hooks.items():
        if not isinstance(groups, list):
            stripped[event] = groups
            continue
        kept_groups = []
        for grp in groups:
            if not isinstance(grp, dict) or not isinstance(grp.get("hooks"), list):
                kept_groups.append(grp)
                continue
            kept, removed_any = [], False
            for h in grp["hooks"]:
                name = managed_name(h.get("command", "")) if isinstance(h, dict) else None
                if name is not None and name in strip:
                    if mode == "install" and name in add and name not in placed \
                            and desired[name][0] == event:
                        kept.append({**h, **desired[name][2]})
                        placed.add(name)
                    else:
                        removed_any = True
                    continue
                kept.append(h)
            if kept:
                kept_groups.append({**grp, "hooks": kept})
            elif not removed_any:
                kept_groups.append(grp)
        if kept_groups or not groups:
            stripped[event] = kept_groups
    if mode == "install":
        if not doc.get("description"):
            doc["description"] = snippet_description
        for name, (event, grp_tpl, hook) in desired.items():
            if name in add and name not in placed:
                base = {k: v for k, v in grp_tpl.items() if k != "hooks"}
                stripped.setdefault(event, []).append({**base, "hooks": [hook]})
                placed.add(name)
    doc["hooks"] = stripped
    # b55f F3: reverting an installer-created hooks.json with no
    # intervening user change removes the file, restoring absence.
    pristine = stripped == {} and set(doc) <= {"description", "hooks"} \
        and doc.get("description", snippet_description) == snippet_description
    def check_unchanged():
        if existed:
            with open(target_path, "rb") as f:
                if f.read() != raw_before:
                    raise SystemExit("hooks.json changed on disk during merge; rerun to avoid clobbering it")
        elif os.path.lexists(target_path):
            raise SystemExit("hooks.json appeared on disk during merge; rerun to avoid clobbering it")
    if mode == "uninstall" and state_created and pristine:
        check_unchanged()
        os.unlink(target_path)
        fsync_dir(target_dir)
        removed_created = True
        try: os.unlink(state_path)
        except OSError: pass
    else:
        fd, tmp_path = tempfile.mkstemp(dir=target_dir, prefix=".hooks.braind-", suffix=".tmp")
        try:
            with os.fdopen(fd, "w", encoding="utf-8") as f:
                json.dump(doc, f, indent=2)
                f.write("\n"); f.flush(); os.fsync(f.fileno())
            os.chmod(tmp_path, before_mode)
            check_unchanged()
            os.replace(tmp_path, target_path)
            fsync_dir(target_dir)
        except BaseException:
            try:
                os.unlink(tmp_path)
            except OSError:
                pass
            raise
        if created_now:
            write_state()
        elif mode == "uninstall" and state_created:
            # User changed the installer-created file: it is theirs
            # now; drop our creation record and keep the file.
            try: os.unlink(state_path)
            except OSError: pass
finally:
    os.close(lock_fd)
    if removed_created:
        try: os.unlink(lock_path)
        except OSError: pass
if removed_created:
    print("uninstall hooks: removed installer-created hooks.json (original absence restored)")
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
  local q_lifecycle q_install
  q_lifecycle=$(printf '%q' "$ROOT/hooks/tests/test_lifecycle_hooks.sh")
  q_install=$(printf '%q' "$ROOT/install.sh")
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
  below prints HOOK-SENTINEL-OK only if the SCRATCH ROLLOUT under
  sessions/ contains the hook's hooks.additional_context item —
  i.e. SessionStart actually fired; the model's reply proves nothing:
    bash $q_lifecycle
    tmp=\$(mktemp -d) && [ -n "\$tmp" ] && CODEX_HOME="\$tmp" bash $q_install --hooks >/dev/null && CODEX_HOME="\$tmp" codex exec --dangerously-bypass-hook-trust 'reply with exactly: ok' >/dev/null && grep -rq 'hooks.additional_context' "\$tmp/sessions" && echo HOOK-SENTINEL-OK # scratch CODEX_HOME only, never live
  Negative control: rerun that scratch sequence WITHOUT --hooks in
  the scratch home (or after deleting its hooks.json): the grep
  must find nothing and HOOK-SENTINEL-OK must NOT print. If it
  prints there too, the check is being fooled, not the hook firing.
EOF
}

if [ "$UNINSTALL" = 1 ]; then
  case "$STAGE" in
    "") merge_hooks uninstall all-hooks; stage1 uninstall ;;
    1) stage1 uninstall ;;
    2|3) merge_hooks uninstall "$STAGE" ;;
  esac
  [ "$DRY" = 1 ] || say "uninstall done (stage ${STAGE:-all})"
  exit 0
fi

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
