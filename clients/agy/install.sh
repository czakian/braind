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
# hooks/hooks.json (braind-session-start and braind-bus-pointer on
# SessionStart, braind-stop-sweep on Stop) into
# $AGY_CONFIG_DIR/hooks.json — the file agy loads hooks from.
# Guarantees (muse installer 74cd rules, agy-adapted + item 53 F1):
# only EXACT managed identities are ever replaced/removed:
# - legacy identity: named key braind-* AND a command that is one
#   shell token, an absolute normalized path with no active shell
#   expansion whose final five components are
#   clients/agy/hooks/scripts/<managed script>;
# - Rust Stop identity: named key EXACTLY `braind-stop-sweep` AND event
#   EXACTLY `Stop` AND `<quoted braind> hook stop --harness agy` (no
#   active expansion, absolute normalized path whose basename is
#   `braind`). Anywhere else (another key or another event) it is
#   foreign and kept.
# `$BRAIND_BIN` resolves from env BRAIND_BIN, else `command -v braind`,
# else refuses. Test seam: BRAIND_HOOKS_SNIPPET overrides the snippet
# path (tests only).
#
# Locked Stop-only operations (each runs ONLY the locked
# read-modify-write on $AGY_CONFIG_DIR/hooks.json and exits; no skills
# copy, no snippet merge, no other key/event touched; prints one-line
# JSON record with slice_before_sha256 and slice_after_sha256;
# mutually exclusive with each other, --hooks and --uninstall-hooks):
#   --replace-stop-hook rust|legacy=<cmd>
#   --remove-stop-hook
#   --reinsert-stop-hook FILE
# Common modifiers for Stop-only ops:
#   --dry-run           compute and print the exact record; write nothing
#   --expect-sha256 H   under the lock, require current sha256 == H
#
# Refusals: this installer never writes settings.json (agy does not
# load hooks there) and never writes AGENTS.md/GEMINI.md anywhere.
# All destinations are overridable for tests: AGY_CONFIG_DIR (default
# ~/.gemini/config) and AGY_SKILLS_DIR (default $AGY_CONFIG_DIR/skills).
#
#   clients/agy/install.sh [--dry-run] [--hooks]
#   clients/agy/install.sh [--dry-run] --uninstall-hooks
#   clients/agy/install.sh [--dry-run] [--expect-sha256 H] --replace-stop-hook rust|legacy=<cmd>
#   clients/agy/install.sh [--dry-run] [--expect-sha256 H] --remove-stop-hook
#   clients/agy/install.sh [--dry-run] [--expect-sha256 H] --reinsert-stop-hook FILE
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO="$(cd "$ROOT/../.." && pwd)"
AGY_CONFIG_DIR="${AGY_CONFIG_DIR:-$HOME/.gemini/config}"
AGY_SKILLS_DIR="${AGY_SKILLS_DIR:-$AGY_CONFIG_DIR/skills}"
DRY=0
HOOKS=0
UNINSTALL_HOOKS=0
STOP_OP=""
STOP_ARG=""
EXPECT_SHA256=""
MODE_COUNT=0

while [ $# -gt 0 ]; do
  case "$1" in
    --dry-run) DRY=1; shift ;;
    --hooks) HOOKS=1; MODE_COUNT=$((MODE_COUNT+1)); shift ;;
    --uninstall-hooks) UNINSTALL_HOOKS=1; MODE_COUNT=$((MODE_COUNT+1)); shift ;;
    --replace-stop-hook)
      [ $# -ge 2 ] || { echo "agy install: --replace-stop-hook requires rust or legacy=<cmd>" >&2; exit 2; }
      if [ "$2" != "rust" ] && [[ "$2" != legacy=* || -z "${2#legacy=}" ]]; then
        echo "agy install: --replace-stop-hook requires rust or legacy=<cmd>, got: $2" >&2; exit 2
      fi
      STOP_OP="replace"; STOP_ARG="$2"; MODE_COUNT=$((MODE_COUNT+1)); shift 2 ;;
    --remove-stop-hook)
      STOP_OP="remove"; MODE_COUNT=$((MODE_COUNT+1)); shift ;;
    --reinsert-stop-hook)
      [ $# -ge 2 ] && [ -n "$2" ] || { echo "agy install: --reinsert-stop-hook requires FILE" >&2; exit 2; }
      STOP_OP="reinsert"; STOP_ARG="$2"; MODE_COUNT=$((MODE_COUNT+1)); shift 2 ;;
    --expect-sha256)
      [ $# -ge 2 ] && [ -n "$2" ] || { echo "agy install: --expect-sha256 requires a digest" >&2; exit 2; }
      EXPECT_SHA256="$2"; shift 2 ;;
    -h|--help) sed -n '2,54p' "$0"; exit 0 ;;
    *) echo "agy install: unknown option $1" >&2; exit 2 ;;
  esac
done

if [ "$MODE_COUNT" -gt 1 ]; then
  echo "agy install: --hooks, --uninstall-hooks, --replace-stop-hook, --remove-stop-hook and --reinsert-stop-hook are mutually exclusive" >&2
  exit 2
fi
if [ -n "$EXPECT_SHA256" ] && [ -z "$STOP_OP" ]; then
  echo "agy install: --expect-sha256 is only valid with a Stop-only op" >&2
  exit 2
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

run_hooks_py() { # op(install|uninstall|replace|remove|reinsert) arg expect_sha256 dry
  local op="$1" arg="$2" expect_sha="$3" dry="$4"
  local target="$AGY_CONFIG_DIR/hooks.json"
  local snippet="${BRAIND_HOOKS_SNIPPET:-$ROOT/hooks/hooks.json}"
  if [ "$op" = "install" ] || [ "$op" = "uninstall" ]; then
    if [ "$dry" = 1 ]; then
      echo "  would $op hooks: $snippet -> $target (BRAIND_REPO=$REPO)"
      return 0
    fi
    if [ "$op" = "uninstall" ] && [ ! -e "$target" ]; then
      say "no hooks.json at $target; nothing to uninstall"
      return 0
    fi
    mkdir -p "$(dirname "$target")"
  fi

  python3 - "$op" "$snippet" "$target" "$REPO" "$arg" "$expect_sha" "$dry" <<'PY'
import copy, fcntl, hashlib, json, os, shlex, shutil, sys, tempfile, time

op, snippet_path, target_path, repo, op_arg, expect_sha, dry_flag = sys.argv[1:8]
dry = dry_flag == "1"

MANAGED = {"braind-session-start.sh", "braind-stop-sweep.sh", "braind-bus-pointer.sh"}
MANAGED_TAIL = ["clients", "agy", "hooks", "scripts"]
STOP_KEY = "braind-stop-sweep"
STOP_EVENT = "Stop"
RUST_TAIL = ["hook", "stop", "--harness", "agy"]

def has_active_expansion(command):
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

def is_managed_legacy(named_key, command):
    """Legacy one-token script identity: named key braind-* AND a command
    that is one literal shell token — absolute, normalized path whose
    final five components are clients/agy/hooks/scripts/<managed script>."""
    if not isinstance(named_key, str) or not named_key.startswith("braind-"):
        return False
    if not isinstance(command, str) or not command.strip():
        return False
    if has_active_expansion(command):
        return False
    try:
        tokens = shlex.split(command)
    except ValueError:
        return False
    if len(tokens) != 1:
        return False
    token = tokens[0]
    if token.startswith("//") or not os.path.isabs(token) or os.path.normpath(token) != token:
        return False
    parts = token.split("/")
    return (len(parts) >= 6 and parts[-5:-1] == MANAGED_TAIL
            and parts[-1] in MANAGED)

def is_managed_rust(named_key, event, command):
    """Rust Stop identity (F1): managed ONLY under named key EXACTLY
    braind-stop-sweep AND event Stop, carrying `<quoted braind> hook stop
    --harness agy` with no active shell expansion and an absolute normalized
    path whose basename is `braind`."""
    if named_key != STOP_KEY or event != STOP_EVENT:
        return False
    if not isinstance(command, str) or not command.strip():
        return False
    if has_active_expansion(command):
        return False
    try:
        tokens = shlex.split(command)
    except ValueError:
        return False
    if len(tokens) != 5 or tokens[1:] != RUST_TAIL:
        return False
    token = tokens[0]
    if token.startswith("//") or not os.path.isabs(token) or os.path.normpath(token) != token:
        return False
    return os.path.basename(token) == "braind"

def is_managed(named_key, event, command):
    return is_managed_legacy(named_key, command) or is_managed_rust(named_key, event, command)

def resolve_braind_bin():
    env_bin = os.environ.get("BRAIND_BIN", "")
    if env_bin:
        cand = env_bin
    else:
        found = shutil.which("braind")
        if not found:
            raise SystemExit("agy install: BRAIND_BIN not set and `braind` not found on PATH; refusing")
        cand = os.path.normpath(os.path.abspath(found))
    if (cand.startswith("//") or not os.path.isabs(cand)
            or os.path.normpath(cand) != cand
            or os.path.basename(cand) != "braind"):
        raise SystemExit(f"agy install: invalid BRAIND_BIN {cand!r} (must be an absolute normalized path named braind)")
    if not (os.path.isfile(cand) and os.access(cand, os.X_OK)):
        raise SystemExit(f"agy install: BRAIND_BIN is not an existing executable: {cand!r}")
    return cand

def rust_stop_command():
    cmd = f"{shlex.quote(resolve_braind_bin())} hook stop --harness agy"
    if not is_managed_rust(STOP_KEY, STOP_EVENT, cmd):
        raise SystemExit(f"agy install: resolved Rust command failed managed identity check: {cmd!r}")
    return cmd

def sha256_bytes(b):
    return hashlib.sha256(b).hexdigest()

def canonical_sha256(val):
    raw = (json.dumps(val, sort_keys=True, separators=(",", ":"), ensure_ascii=False) + "\n").encode("utf-8")
    return sha256_bytes(raw)

def render_doc(doc):
    return (json.dumps(doc, indent=2) + "\n").encode("utf-8")

def load_doc_checked(raw):
    doc = json.loads(raw.decode("utf-8"))
    if not isinstance(doc, dict):
        raise SystemExit("hooks.json: top level must be a JSON object of named hooks")
    return doc

def agy_stop_slice(doc):
    grp = doc.get(STOP_KEY)
    if grp is None:
        return []
    if not isinstance(grp, dict):
        raise SystemExit(f"hooks.json: {STOP_KEY} is not an object; refusing")
    entries = grp.get(STOP_EVENT)
    if entries is None:
        return []
    if not isinstance(entries, list):
        raise SystemExit(f"hooks.json: {STOP_KEY}/{STOP_EVENT} is not a list; refusing")
    return [
        [idx, entry]
        for idx, entry in enumerate(entries)
        if isinstance(entry, dict) and is_managed(STOP_KEY, STOP_EVENT, entry.get("command", ""))
    ]

def merged_doc(raw):
    doc = load_doc_checked(raw)
    out = {}
    for name, grp in doc.items():
        if not isinstance(grp, dict):
            out[name] = grp
            continue
        new_grp, changed = {}, False
        for event, entries in grp.items():
            if not isinstance(entries, list):
                new_grp[event] = entries
                continue
            kept = [h for h in entries
                    if not (isinstance(h, dict)
                            and is_managed(name, event, h.get("command", "")))]
            if len(kept) != len(entries):
                changed = True
            if kept or not entries:
                new_grp[event] = kept
        if not changed:
            out[name] = grp
        elif new_grp:
            out[name] = new_grp
    if op == "install":
        with open(snippet_path, encoding="utf-8") as f:
            snippet = json.load(f)
        cached_rust_cmd = None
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
                    try:
                        toks = shlex.split(h.get("command", ""))
                    except ValueError:
                        toks = []
                    if (name == STOP_KEY and event == STOP_EVENT
                            and toks == ["$BRAIND_BIN"] + RUST_TAIL):
                        if cached_rust_cmd is None:
                            cached_rust_cmd = rust_stop_command()
                        built.append({**h, "command": cached_rust_cmd})
                        continue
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

def compute_stop_op(raw_before):
    doc = load_doc_checked(raw_before)
    before_sha = sha256_bytes(raw_before)
    matches = agy_stop_slice(doc)
    slice_before = canonical_sha256(matches)

    if op == "replace":
        if op_arg == "rust":
            target_cmd = rust_stop_command()
        else:
            cmd = op_arg[len("legacy="):]
            if not is_managed_legacy(STOP_KEY, cmd):
                raise SystemExit(f"agy install: --replace-stop-hook legacy=<cmd> failed managed legacy identity: {cmd!r}")
            tok = shlex.split(cmd)[0]
            if not (os.path.isfile(tok) and os.access(tok, os.X_OK)):
                raise SystemExit(f"agy install: --replace-stop-hook legacy=<cmd> is not an existing executable: {tok!r}")
            target_cmd = cmd
        if len(matches) != 1:
            raise SystemExit(f"agy install: --replace-stop-hook requires exactly 1 managed Stop hook under {STOP_KEY}/{STOP_EVENT}, found {len(matches)}")
        idx, entry = matches[0]
        before_cmd = entry["command"]
        if before_cmd == target_cmd:
            rec = {
                "before_command": before_cmd,
                "after_command": before_cmd,
                "before_sha256": before_sha,
                "after_sha256": before_sha,
                "slice_before_sha256": slice_before,
                "slice_after_sha256": slice_before,
                "noop": True,
            }
            return rec, raw_before, True
        new_doc = copy.deepcopy(doc)
        new_doc[STOP_KEY][STOP_EVENT][idx]["command"] = target_cmd
        new_bytes = render_doc(new_doc)
        after_sha = sha256_bytes(new_bytes)
        slice_after = canonical_sha256(agy_stop_slice(new_doc))
        rec = {
            "before_command": before_cmd,
            "after_command": target_cmd,
            "before_sha256": before_sha,
            "after_sha256": after_sha,
            "slice_before_sha256": slice_before,
            "slice_after_sha256": slice_after,
            "noop": False,
        }
        return rec, new_bytes, False

    if op == "remove":
        if len(matches) > 1:
            raise SystemExit(f"agy install: --remove-stop-hook refuses with {len(matches)} managed Stop hooks under {STOP_KEY}/{STOP_EVENT}")
        if len(matches) == 0:
            rec = {
                "removed_entry": None,
                "key": STOP_KEY,
                "event": STOP_EVENT,
                "index": None,
                "key_dropped": False,
                "event_dropped": False,
                "before_sha256": before_sha,
                "after_sha256": before_sha,
                "slice_before_sha256": slice_before,
                "slice_after_sha256": slice_before,
                "noop": True,
            }
            return rec, raw_before, True
        idx, entry = matches[0]
        new_doc = copy.deepcopy(doc)
        del new_doc[STOP_KEY][STOP_EVENT][idx]
        event_dropped = False
        key_dropped = False
        if len(new_doc[STOP_KEY][STOP_EVENT]) == 0:
            del new_doc[STOP_KEY][STOP_EVENT]
            event_dropped = True
            if len(new_doc[STOP_KEY]) == 0:
                del new_doc[STOP_KEY]
                key_dropped = True
        new_bytes = render_doc(new_doc)
        after_sha = sha256_bytes(new_bytes)
        slice_after = canonical_sha256(agy_stop_slice(new_doc))
        rec = {
            "removed_entry": copy.deepcopy(entry),
            "key": STOP_KEY,
            "event": STOP_EVENT,
            "index": idx,
            "key_dropped": key_dropped,
            "event_dropped": event_dropped,
            "before_sha256": before_sha,
            "after_sha256": after_sha,
            "slice_before_sha256": slice_before,
            "slice_after_sha256": slice_after,
            "noop": False,
        }
        return rec, new_bytes, False

    if op == "reinsert":
        try:
            with open(op_arg, encoding="utf-8") as f:
                rem = json.load(f)
        except Exception as e:
            raise SystemExit(f"agy install: --reinsert-stop-hook: cannot read removal record {op_arg!r}: {e}")
        if not isinstance(rem, dict):
            raise SystemExit("agy install: --reinsert-stop-hook: removal record must be a JSON object")
        removed_entry = rem.get("removed_entry")
        rec_key = rem.get("key")
        rec_event = rem.get("event")
        rec_index = rem.get("index")
        if (rec_key != STOP_KEY or rec_event != STOP_EVENT
                or not isinstance(removed_entry, dict)
                or not is_managed(STOP_KEY, STOP_EVENT, removed_entry.get("command", ""))
                or isinstance(rec_index, bool) or not isinstance(rec_index, int) or rec_index < 0):
            raise SystemExit("agy install: --reinsert-stop-hook: invalid removal record")
        if len(matches) > 1:
            raise SystemExit(f"agy install: --reinsert-stop-hook refuses with {len(matches)} managed Stop hooks present")
        if len(matches) == 1:
            cur_idx, cur_entry = matches[0]
            if cur_entry == removed_entry:
                rec = {
                    "inserted_at": cur_idx,
                    "before_sha256": before_sha,
                    "after_sha256": before_sha,
                    "slice_before_sha256": slice_before,
                    "slice_after_sha256": slice_before,
                    "noop": True,
                }
                return rec, raw_before, True
            raise SystemExit("agy install: --reinsert-stop-hook: a different managed Stop entry is already present; refusing")
        new_doc = copy.deepcopy(doc)
        if STOP_KEY not in new_doc:
            new_doc[STOP_KEY] = {}
        elif not isinstance(new_doc[STOP_KEY], dict):
            raise SystemExit(f"hooks.json: {STOP_KEY} is not an object; refusing")
        if STOP_EVENT not in new_doc[STOP_KEY]:
            new_doc[STOP_KEY][STOP_EVENT] = []
        elif not isinstance(new_doc[STOP_KEY][STOP_EVENT], list):
            raise SystemExit(f"hooks.json: {STOP_KEY}/{STOP_EVENT} is not a list; refusing")
        entries = new_doc[STOP_KEY][STOP_EVENT]
        pos = max(0, min(rec_index, len(entries)))
        entries.insert(pos, copy.deepcopy(removed_entry))
        new_bytes = render_doc(new_doc)
        after_sha = sha256_bytes(new_bytes)
        slice_after = canonical_sha256(agy_stop_slice(new_doc))
        rec = {
            "inserted_at": pos,
            "before_sha256": before_sha,
            "after_sha256": after_sha,
            "slice_before_sha256": slice_before,
            "slice_after_sha256": slice_after,
            "noop": False,
        }
        return rec, new_bytes, False

    raise SystemExit(f"agy install: unknown op {op!r}")

def read_snapshot(path):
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

def ensure_backup_once(resolved_path, raw_before, cur_mode):
    backup_path = resolved_path + ".bak-braind-hooks"
    if not os.path.exists(backup_path):
        try:
            fd = os.open(backup_path, os.O_CREAT | os.O_EXCL | os.O_WRONLY, cur_mode)
        except FileExistsError:
            fd = None
        if fd is not None:
            with os.fdopen(fd, "wb") as f:
                f.write(raw_before)
                f.flush()
                os.fsync(f.fileno())

def atomic_replace_checked(resolved_path, target_dir, raw_before, cur_mode, new_bytes, attempt):
    fd, tmp_path = tempfile.mkstemp(dir=target_dir, prefix=".hooks.braind-", suffix=".tmp")
    try:
        with os.fdopen(fd, "wb") as f:
            f.write(new_bytes)
            f.flush()
            os.fsync(f.fileno())
        os.chmod(tmp_path, cur_mode)
        now, now_mode = read_snapshot(resolved_path)
        if now != raw_before or now_mode != cur_mode:
            os.unlink(tmp_path)
            if expect_sha:
                raise SystemExit("agy install: hooks.json changed on disk during apply (violates --expect-sha256); refusing")
            time.sleep(0.05 * (attempt + 1))
            return False, now, now_mode
        os.replace(tmp_path, resolved_path)
        dir_fd = os.open(target_dir, os.O_RDONLY)
        try:
            os.fsync(dir_fd)
        finally:
            os.close(dir_fd)
        return True, None, None
    except BaseException:
        try:
            os.unlink(tmp_path)
        except OSError:
            pass
        raise

resolved_target = os.path.realpath(target_path)
target_dir = os.path.dirname(resolved_target)

if op in ("replace", "remove", "reinsert"):
    if not os.path.exists(resolved_target):
        raise SystemExit(f"agy install: hooks.json does not exist at {target_path}; refusing")
    if dry:
        raw_before, _ = read_snapshot(resolved_target)
        if expect_sha and sha256_bytes(raw_before) != expect_sha:
            raise SystemExit(f"agy install: --expect-sha256 mismatch: expected {expect_sha}, got {sha256_bytes(raw_before)}")
        rec, _, _ = compute_stop_op(raw_before)
        print(json.dumps(rec, separators=(",", ":")))
        sys.exit(0)
    lock_fd = os.open(resolved_target + ".braind-lock", os.O_CREAT | os.O_RDWR, 0o644)
    try:
        fcntl.flock(lock_fd, fcntl.LOCK_EX)
        raw_before, cur_mode = read_snapshot(resolved_target)
        for attempt in range(10):
            if expect_sha and sha256_bytes(raw_before) != expect_sha:
                raise SystemExit(f"agy install: --expect-sha256 mismatch: expected {expect_sha}, got {sha256_bytes(raw_before)}")
            rec, new_bytes, noop = compute_stop_op(raw_before)
            if noop:
                print(json.dumps(rec, separators=(",", ":")))
                sys.exit(0)
            ensure_backup_once(resolved_target, raw_before, cur_mode)
            ok, now, now_mode = atomic_replace_checked(resolved_target, target_dir, raw_before, cur_mode, new_bytes, attempt)
            if ok:
                print(json.dumps(rec, separators=(",", ":")))
                sys.exit(0)
            raw_before, cur_mode = now, now_mode
        raise SystemExit("hooks.json kept changing on disk during Stop-only op; rerun to avoid clobbering it")
    finally:
        os.close(lock_fd)

# Full --hooks / --uninstall-hooks path
lock_fd = os.open(resolved_target + ".braind-lock", os.O_CREAT | os.O_RDWR, 0o644)
try:
    fcntl.flock(lock_fd, fcntl.LOCK_EX)
    if not os.path.exists(resolved_target):
        fd = os.open(resolved_target, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o644)
        with os.fdopen(fd, "w", encoding="utf-8") as f:
            f.write("{}\n")
    raw_before, cur_mode = read_snapshot(resolved_target)
    ensure_backup_once(resolved_target, raw_before, cur_mode)
    for attempt in range(10):
        doc = merged_doc(raw_before)
        new_bytes = render_doc(doc)
        ok, now, now_mode = atomic_replace_checked(resolved_target, target_dir, raw_before, cur_mode, new_bytes, attempt)
        if ok:
            print(f"{op} hooks: named groups now {', '.join(sorted(doc)) or '(none)'}")
            sys.exit(0)
        raw_before, cur_mode = now, now_mode
    raise SystemExit("hooks.json kept changing on disk during merge; rerun to avoid clobbering it")
finally:
    os.close(lock_fd)
PY
  if [ "$op" = "install" ] || [ "$op" = "uninstall" ]; then
    say "$op hooks in $target (original backup preserved beside the resolved file as .bak-braind-hooks)"
  fi
}

if [ -n "$STOP_OP" ]; then
  run_hooks_py "$STOP_OP" "$STOP_ARG" "$EXPECT_SHA256" "$DRY"
  exit 0
fi

if [ "$UNINSTALL_HOOKS" = 1 ]; then
  run_hooks_py uninstall "" "" "$DRY"
  exit 0
fi

copy_skills
[ "$HOOKS" = 1 ] && run_hooks_py install "" "" "$DRY"
check_mcp
[ "$DRY" = 1 ] || say "done; check with: ls $AGY_SKILLS_DIR"
