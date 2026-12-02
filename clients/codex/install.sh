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
# --force; uninstall keeps edited copies), hook entries match
# literally as one shell token that is the absolute, normalized path
# under clients/codex/hooks/scripts/ (same-directory foreign scripts,
# wrappers, relative/double-slash/near-miss lookalikes are kept);
# hooks.json writes are atomic (same-directory temp + rename onto the
# symlink-resolved target, mode preserved, advisory lock + content
# recheck) and the first pre-hooks backup ($CODEX_HOME/hooks.json
# .bak-braind-hooks) is created once under that lock and never
# overwritten. --dry-run writes nothing at all.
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
    -h|--help) sed -n '2,51p' "$0"; exit 0 ;;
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
import hashlib, json, os, sys, tempfile
mode, root, home, force = sys.argv[1:5]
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

manifest = {}
if os.path.exists(manifest_path):
    manifest = json.load(open(manifest_path, encoding="utf-8")).get("files", {})

if mode == "install":
    # Precheck every destination before writing anything: an edited
    # (dest != manifest record) or unmanaged (dest exists, no record,
    # dest != source) destination refuses the whole run.
    conflicts = []
    for rel, src in sorted(sources.items()):
        dst = os.path.join(home, rel)
        if not os.path.exists(dst):
            continue
        cur, want = sha(dst), sha(src)
        if cur == want or cur == manifest.get(rel) or force:
            continue
        conflicts.append(rel)
    if conflicts:
        for rel in conflicts:
            print(f"codex install: refusing to clobber edited/unmanaged {rel} "
                  f"in {home} (rerun with --force to replace)", file=sys.stderr)
        raise SystemExit(1)
    new_manifest = dict(manifest)
    for rel, src in sorted(sources.items()):
        dst = os.path.join(home, rel)
        data = open(src, "rb").read()
        bits = os.stat(dst).st_mode & 0o7777 if os.path.exists(dst) else 0o644
        atomic_write(dst, data, bits)
        new_manifest[rel] = sha(dst)
    payload = json.dumps({"files": dict(sorted(new_manifest.items()))}, indent=2) + "\n"
    atomic_write(manifest_path, payload.encode("utf-8"))
    n_skills = len({r.split("/")[1] for r in sources if r.startswith("skills/")})
    n_agents = sum(1 for r in sources if r.startswith("agents/"))
    print(f"stage 1: {n_skills} skills, {n_agents} agents -> {home}")
else:  # uninstall: remove only digest-exact managed copies
    kept = []
    remaining = dict(manifest)
    for rel in sorted(manifest):
        dst = os.path.join(home, rel)
        if not os.path.exists(dst):
            remaining.pop(rel, None)
            continue
        src = sources.get(rel)
        if sha(dst) == manifest[rel] or (src and sha(dst) == sha(src)):
            os.unlink(dst)
            remaining.pop(rel, None)
            d = os.path.dirname(dst)
            while d.startswith(home) and d != home:
                try: os.rmdir(d)
                except OSError: break
                d = os.path.dirname(d)
        else:
            kept.append(rel)
    # No-manifest fallback: a dest byte-identical to its repo source is
    # still exactly ours; anything else is foreign and kept.
    if not manifest:
        for rel, src in sorted(sources.items()):
            dst = os.path.join(home, rel)
            if os.path.exists(dst) and sha(dst) == sha(src):
                os.unlink(dst)
    for rel in kept:
        print(f"kept edited {rel} (not the bytes this installer wrote)")
    if remaining:
        payload = json.dumps({"files": dict(sorted(remaining.items()))}, indent=2) + "\n"
        atomic_write(manifest_path, payload.encode("utf-8"))
    elif os.path.exists(manifest_path):
        os.unlink(manifest_path)
    print("stage 1: managed copies removed" + (f"; kept {len(kept)} edited" if kept else ""))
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
  mkdir -p "$CODEX_HOME"
  python3 - "$mode" "$ROOT/hooks/hooks.json" "$target" "$REPO" "$stage" <<'PY'
import fcntl, json, os, shlex, sys, tempfile
mode, snippet_path, target_path, repo, stage = sys.argv[1:6]
STAGE_SCRIPTS = {"2": {"braind-session-start.sh"}, "3": {"braind-stop-sweep.sh"}}
MANAGED = set().union(*STAGE_SCRIPTS.values())
MANAGED_TAIL = ["clients", "codex", "hooks", "scripts"]
if mode == "install":
    # Installing a stage re-derives ALL managed entries (a stage-2
    # reinstall therefore also removes a managed stage-3 entry).
    strip = MANAGED
    add = set()
    for s in ("2", "3"):
        if int(s) <= int(stage):
            add |= STAGE_SCRIPTS[s]
else:
    strip = MANAGED if stage == "all-hooks" else STAGE_SCRIPTS[stage]
    add = set()

def managed_name(command):
    """Exact installer-owned identity ONLY, matched literally (muse
    rule): one shell token, absolute normalized path, final five
    components clients/codex/hooks/scripts/<managed script>."""
    if not isinstance(command, str) or not command.strip():
        return None
    try:
        tokens = shlex.split(command)
    except ValueError:
        return None
    if len(tokens) != 1:
        return None
    token = tokens[0]
    if not os.path.isabs(token) or os.path.normpath(token) != token:
        return None
    parts = token.split("/")
    if len(parts) >= 6 and parts[-5:-1] == MANAGED_TAIL and parts[-1] in MANAGED:
        return parts[-1]
    return None

target_path = os.path.realpath(target_path)
target_dir = os.path.dirname(target_path)
lock_fd = os.open(target_path + ".braind-lock", os.O_CREAT | os.O_RDWR, 0o644)
try:
    fcntl.flock(lock_fd, fcntl.LOCK_EX)
    if not os.path.exists(target_path):
        fd = os.open(target_path, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o644)
        with os.fdopen(fd, "w", encoding="utf-8") as f:
            f.write('{"hooks": {}}\n')
    before = os.stat(target_path)
    with open(target_path, "rb") as f:
        raw_before = f.read()
    backup_path = target_path + ".bak-braind-hooks"
    if not os.path.exists(backup_path):
        try:
            fd = os.open(backup_path, os.O_CREAT | os.O_EXCL | os.O_WRONLY,
                         before.st_mode & 0o7777)
        except FileExistsError:
            fd = None
        if fd is not None:
            with os.fdopen(fd, "wb") as f:
                f.write(raw_before); f.flush(); os.fsync(f.fileno())
    doc = json.loads(raw_before.decode("utf-8"))
    hooks = doc.get("hooks") or {}
    stripped = {}
    for event, groups in hooks.items():
        kept_groups = []
        for grp in groups if isinstance(groups, list) else []:
            if not isinstance(grp, dict):
                kept_groups.append(grp)
                continue
            kept = [h for h in grp.get("hooks", [])
                    if not (isinstance(h, dict)
                            and managed_name(h.get("command", "")) in strip)]
            if kept:
                kept_groups.append({**grp, "hooks": kept})
        if kept_groups:
            stripped[event] = kept_groups
    if mode == "install":
        with open(snippet_path, encoding="utf-8") as f:
            snippet_doc = json.load(f)
        if not doc.get("description"):
            doc["description"] = snippet_doc.get("description", "")
        for event, groups in snippet_doc["hooks"].items():
            built = []
            for grp in groups:
                hooks_out = []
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
                    if parts[-1] not in add:
                        continue
                    absolute = os.path.join(repo, rel)
                    hooks_out.append({**h, "command": shlex.quote(absolute)})
                if hooks_out:
                    built.append({**grp, "hooks": hooks_out})
            if built:
                stripped[event] = stripped.get(event, []) + built
    doc["hooks"] = stripped
    fd, tmp_path = tempfile.mkstemp(dir=target_dir, prefix=".hooks.braind-", suffix=".tmp")
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as f:
            json.dump(doc, f, indent=2)
            f.write("\n"); f.flush(); os.fsync(f.fileno())
        os.chmod(tmp_path, before.st_mode & 0o7777)
        with open(target_path, "rb") as f:
            if f.read() != raw_before:
                raise SystemExit("hooks.json changed on disk during merge; rerun to avoid clobbering it")
        os.replace(tmp_path, target_path)
        dir_fd = os.open(target_dir, os.O_RDONLY)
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
print(f"{mode} hooks: events now {', '.join(sorted(stripped)) or '(none)'}")
PY
  say "$mode hooks in $target (original backup preserved beside it as .bak-braind-hooks)"
}

trust_next_steps() {
  if [ -f "$CODEX_HOME/config.toml" ] && grep -q '^\[hooks\]' "$CODEX_HOME/config.toml"; then
    say "WARNING: $CODEX_HOME/config.toml has an inline [hooks] table — Codex treats it as equivalent to hooks.json and fires BOTH, so hooks would run twice; remove one form"
  fi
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
  Verify in scratch instead of trusting this output:
    bash $ROOT/hooks/tests/test_lifecycle_hooks.sh
    tmp=\$(mktemp -d); CODEX_HOME=\$tmp bash $ROOT/install.sh --hooks >/dev/null && CODEX_HOME=\$tmp codex exec --dangerously-bypass-hook-trust 'reply with exactly: HOOK-SENTINEL-OK' # scratch CODEX_HOME only, never live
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
