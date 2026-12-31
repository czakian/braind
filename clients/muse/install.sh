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
# Muse's user settings ($MUSE_SETTINGS, else muse/settings.json under
# $XDG_CONFIG_HOME, else ~/.config/muse/settings.json). Guarantees
# (74cd review + item 54 F1): only exact, event-scoped installer-owned
# command identities are ever replaced/removed:
# - legacy identity: one literal shell token (absolute, normalized path
#   under clients/muse/hooks/scripts/<managed script>, no active shell
#   expansion) on any event;
# - Rust Stop identity: `<quoted braind> hook stop --harness muse` (no
#   active shell expansion, absolute normalized path whose basename is
#   `braind`), managed ONLY under event `Stop` — under any other event
#   it is foreign and kept.
# `$BRAIND_BIN` resolves from env BRAIND_BIN, else `command -v braind`,
# else refuses. Test seam: BRAIND_HOOKS_SNIPPET overrides the snippet
# path (tests only).
#
# Writes are atomic onto the symlink-resolved target (mode preserved,
# coordinated by Muse's own .<target>.lock flock plus .braind-lock, with
# best-effort (bytes, mode) recheck and once-only .bak-braind-hooks
# backup). The rustfmt-on-write PostToolUse hook is behind --rustfmt-hook.
# --uninstall-hooks removes only managed entries (no skill work).
#
# Locked Stop-only operations (each runs ONLY the locked read-modify-write
# on MUSE_SETTINGS with both locks and exits — no `muse skills install`,
# no snippet merge, no other event, mcpServers never touched; prints one
# line of JSON including slice_before_sha256 and slice_after_sha256;
# mutually exclusive with each other, --hooks, --uninstall-hooks, and
# --rustfmt-hook):
#   --replace-stop-hook rust|legacy=<cmd>
#   --remove-stop-hook
#   --reinsert-stop-hook FILE
# Common modifiers for Stop-only ops:
#   --dry-run           compute and print the exact record; write nothing
#   --expect-sha256 H   under both locks, require current sha256 == H
#
#   clients/muse/install.sh [--dry-run] [--hooks [--rustfmt-hook]]
#   clients/muse/install.sh [--dry-run] --uninstall-hooks
#   clients/muse/install.sh [--dry-run] [--expect-sha256 H] --replace-stop-hook rust|legacy=<cmd>
#   clients/muse/install.sh [--dry-run] [--expect-sha256 H] --remove-stop-hook
#   clients/muse/install.sh [--dry-run] [--expect-sha256 H] --reinsert-stop-hook FILE
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO="$(cd "$ROOT/../.." && pwd)"
DRY=0
HOOKS=0
RUSTFMT_HOOK=0
UNINSTALL_HOOKS=0
STOP_OP=""
STOP_ARG=""
EXPECT_SHA256=""
MODE_COUNT=0

while [ $# -gt 0 ]; do
  case "$1" in
    --dry-run) DRY=1; shift ;;
    --hooks) HOOKS=1; MODE_COUNT=$((MODE_COUNT+1)); shift ;;
    --rustfmt-hook) RUSTFMT_HOOK=1; shift ;;
    --uninstall-hooks) UNINSTALL_HOOKS=1; MODE_COUNT=$((MODE_COUNT+1)); shift ;;
    --replace-stop-hook)
      [ $# -ge 2 ] || { echo "muse install: --replace-stop-hook requires rust or legacy=<cmd>" >&2; exit 2; }
      if [ "$2" != "rust" ] && [[ "$2" != legacy=* || -z "${2#legacy=}" ]]; then
        echo "muse install: --replace-stop-hook requires rust or legacy=<cmd>, got: $2" >&2; exit 2
      fi
      STOP_OP="replace"; STOP_ARG="$2"; MODE_COUNT=$((MODE_COUNT+1)); shift 2 ;;
    --remove-stop-hook)
      STOP_OP="remove"; MODE_COUNT=$((MODE_COUNT+1)); shift ;;
    --reinsert-stop-hook)
      [ $# -ge 2 ] && [ -n "$2" ] || { echo "muse install: --reinsert-stop-hook requires FILE" >&2; exit 2; }
      STOP_OP="reinsert"; STOP_ARG="$2"; MODE_COUNT=$((MODE_COUNT+1)); shift 2 ;;
    --expect-sha256)
      [ $# -ge 2 ] && [ -n "$2" ] || { echo "muse install: --expect-sha256 requires a digest" >&2; exit 2; }
      EXPECT_SHA256="$2"; shift 2 ;;
    -h|--help) sed -n '2,51p' "$0"; exit 0 ;;
    *) echo "muse install: unknown option $1" >&2; exit 2 ;;
  esac
done

if [ "$MODE_COUNT" -gt 1 ]; then
  echo "muse install: --hooks, --uninstall-hooks, --replace-stop-hook, --remove-stop-hook and --reinsert-stop-hook are mutually exclusive" >&2
  exit 2
fi
if [ "$RUSTFMT_HOOK" = 1 ] && [ "$HOOKS" = 0 ]; then
  echo "muse install: --rustfmt-hook requires --hooks" >&2
  exit 2
fi
if [ -n "$EXPECT_SHA256" ] && [ -z "$STOP_OP" ]; then
  echo "muse install: --expect-sha256 is only valid with a Stop-only op" >&2
  exit 2
fi

say() { printf '\033[1m[muse install]\033[0m %s\n' "$*"; }

run_hooks_py() { # op(install|uninstall|replace|remove|reinsert) with_rustfmt arg expect_sha dry
  local op="$1" with_rustfmt="$2" arg="$3" expect_sha="$4" dry="$5"
  local settings="${MUSE_SETTINGS:-${XDG_CONFIG_HOME:-$HOME/.config}/muse/settings.json}"
  local snippet="${BRAIND_HOOKS_SNIPPET:-$ROOT/hooks/hooks.json}"
  if [ "$op" = "install" ] || [ "$op" = "uninstall" ]; then
    if [ "$dry" = 1 ]; then
      echo "  would $op hooks: $snippet -> $settings (BRAIND_REPO=$REPO rustfmt=$with_rustfmt)"
      return 0
    fi
    mkdir -p "$(dirname "$settings")"
  fi

  python3 - "$op" "$snippet" "$settings" "$REPO" "$with_rustfmt" "$arg" "$expect_sha" "$dry" <<'PY'
import copy, fcntl, hashlib, json, os, re, shlex, shutil, sys, tempfile, time

op, snippet_path, settings_path, repo, with_rustfmt, op_arg, expect_sha, dry_flag = sys.argv[1:9]
dry = dry_flag == "1"

MANAGED = {"braind-session-start.sh", "braind-stop-sweep.sh",
           "braind-compact-observe.sh", "braind-dispatch-guard.sh",
           "braind-dispatch-return.sh", "rustfmt-on-write.sh"}
MANAGED_TAIL = ["clients", "muse", "hooks", "scripts"]
STOP_EVENT = "Stop"
RUST_TAIL = ["hook", "stop", "--harness", "muse"]
HEX64_RE = re.compile(r"^[0-9a-f]{64}$")

def has_active_expansion(command):
    """True when the RAW command would expand or combine something
    at execution time — a $ or backtick outside single quotes, an
    unquoted glob character (53ca #9), or an unquoted shell
    operator / brace expansion / control character (53ca t2 #8)."""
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

def is_managed_legacy(command):
    """Legacy one-token script identity: every-event behavior kept."""
    if not isinstance(command, str) or not command.strip():
        return False
    try:
        tokens = shlex.split(command)
    except ValueError:
        return False
    if len(tokens) != 1:
        return False
    token = tokens[0]
    if token.startswith("//") or has_active_expansion(command):
        return False
    if not os.path.isabs(token) or os.path.normpath(token) != token:
        return False
    parts = token.split("/")
    return (len(parts) >= 6 and parts[-5:-1] == MANAGED_TAIL
            and parts[-1] in MANAGED)

def is_managed_rust(event, command):
    """Rust Stop identity (F1): managed ONLY when event == 'Stop'."""
    if event != STOP_EVENT:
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

def is_managed(event, command):
    return is_managed_legacy(command) or is_managed_rust(event, command)

def resolve_braind_bin():
    env_bin = os.environ.get("BRAIND_BIN", "")
    if env_bin:
        cand = env_bin
    else:
        found = shutil.which("braind")
        if not found:
            raise SystemExit("muse install: BRAIND_BIN not set and `braind` not found on PATH; refusing")
        cand = os.path.normpath(os.path.abspath(found))
    if (cand.startswith("//") or not os.path.isabs(cand)
            or os.path.normpath(cand) != cand
            or os.path.basename(cand) != "braind"):
        raise SystemExit(f"muse install: invalid BRAIND_BIN {cand!r} (must be an absolute normalized path named braind)")
    if not (os.path.isfile(cand) and os.access(cand, os.X_OK)):
        raise SystemExit(f"muse install: BRAIND_BIN is not an existing executable: {cand!r}")
    return cand

def rust_stop_command():
    cmd = f"{shlex.quote(resolve_braind_bin())} hook stop --harness muse"
    if not is_managed_rust(STOP_EVENT, cmd):
        raise SystemExit(f"muse install: resolved Rust command failed managed identity check: {cmd!r}")
    return cmd

def sha256_bytes(b):
    return hashlib.sha256(b).hexdigest()

def canonical_sha256(val):
    raw = (json.dumps(val, sort_keys=True, separators=(",", ":"), ensure_ascii=False) + "\n").encode("utf-8")
    return sha256_bytes(raw)

def gdigest(grp):
    return canonical_sha256(grp)

def render_settings(doc):
    return (json.dumps(doc, indent=2) + "\n").encode("utf-8")

def load_settings_checked(raw):
    doc = json.loads(raw.decode("utf-8"))
    if not isinstance(doc, dict):
        raise SystemExit("settings.json: top level must be a JSON object")
    return doc

def muse_stop_slice(settings):
    hooks = settings.get("hooks")
    if hooks is None:
        return []
    if not isinstance(hooks, dict):
        raise SystemExit("settings.json: hooks is not an object; refusing")
    groups = hooks.get(STOP_EVENT)
    if groups is None:
        return []
    if not isinstance(groups, list):
        raise SystemExit("settings.json: hooks.Stop is not a list; refusing")
    out = []
    for gi, grp in enumerate(groups):
        if not isinstance(grp, dict):
            continue
        entries = grp.get("hooks")
        if not isinstance(entries, list):
            continue
        for hi, h in enumerate(entries):
            if isinstance(h, dict) and is_managed(STOP_EVENT, h.get("command", "")):
                out.append([gi, hi, h])
    return out

def merged_settings(raw):
    settings = load_settings_checked(raw)
    hooks = settings.get("hooks")
    if hooks is None:
        hooks = {}
    elif not isinstance(hooks, dict):
        raise SystemExit("settings.json: hooks is not an object; refusing")
    stripped = {}
    for event, groups in hooks.items():
        # Nothing of ours can be in these, so they are not ours to reshape.
        if not isinstance(groups, list) or not groups:
            stripped[event] = groups
            continue
        kept_groups = []
        for grp in groups:
            if not isinstance(grp, dict):
                kept_groups.append(grp)
                continue
            entries = grp.get("hooks", [])
            if not isinstance(entries, list):
                kept_groups.append(grp)
                continue
            kept = [h for h in entries
                    if not (isinstance(h, dict) and is_managed(event, h.get("command", "")))]
            if len(kept) == len(entries):
                kept_groups.append(grp)
            elif kept:
                kept_groups.append({**grp, "hooks": kept})
        if kept_groups:
            stripped[event] = kept_groups
    if op == "install":
        with open(snippet_path, encoding="utf-8") as f:
            snippet = json.load(f)["hooks"]
        cached_rust_cmd = None
        for event, groups in snippet.items():
            built = []
            for grp in groups:
                hooks_out = []
                for h in grp.get("hooks", []):
                    try:
                        toks = shlex.split(h.get("command", ""))
                    except ValueError:
                        toks = []
                    if event == STOP_EVENT and toks == ["$BRAIND_BIN"] + RUST_TAIL:
                        if cached_rust_cmd is None:
                            cached_rust_cmd = rust_stop_command()
                        hooks_out.append({**h, "command": cached_rust_cmd})
                        continue
                    rel = toks[0][len("$BRAIND_REPO/"):] if len(toks) == 1 \
                        and toks[0].startswith("$BRAIND_REPO/") else ""
                    if rel.split("/")[:-1] != MANAGED_TAIL \
                            or rel.split("/")[-1:] == [] \
                            or rel.split("/")[-1] not in MANAGED:
                        raise SystemExit(f"hooks.json: unresolvable command {h.get('command')!r}")
                    if rel.split("/")[-1] == "rustfmt-on-write.sh" \
                            and with_rustfmt != "1":
                        continue
                    absolute = os.path.join(repo, rel)
                    hooks_out.append({**h, "command": shlex.quote(absolute)})
                if hooks_out:
                    built.append({**grp, "hooks": hooks_out})
            if built:
                existing = stripped.get(event)
                if existing is None:
                    existing = []
                elif not isinstance(existing, list):
                    raise SystemExit(f"settings.json: hooks.{event} is not a list; refusing")
                stripped[event] = existing + built
    settings["hooks"] = stripped
    return settings, stripped

def compute_stop_op(raw_before):
    settings = load_settings_checked(raw_before)
    before_sha = sha256_bytes(raw_before)
    matches = muse_stop_slice(settings)
    slice_before = canonical_sha256(matches)

    if op == "replace":
        if op_arg == "rust":
            target_cmd = rust_stop_command()
        else:
            cmd = op_arg[len("legacy="):]
            if not is_managed_legacy(cmd):
                raise SystemExit(f"muse install: --replace-stop-hook legacy=<cmd> failed managed legacy identity: {cmd!r}")
            tok = shlex.split(cmd)[0]
            if not (os.path.isfile(tok) and os.access(tok, os.X_OK)):
                raise SystemExit(f"muse install: --replace-stop-hook legacy=<cmd> is not an existing executable: {tok!r}")
            target_cmd = cmd
        if len(matches) != 1:
            raise SystemExit(f"muse install: --replace-stop-hook requires exactly 1 managed Stop hook, found {len(matches)}")
        gi, hi, hook = matches[0]
        before_cmd = hook["command"]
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
        new_settings = copy.deepcopy(settings)
        new_settings["hooks"][STOP_EVENT][gi]["hooks"][hi]["command"] = target_cmd
        new_bytes = render_settings(new_settings)
        after_sha = sha256_bytes(new_bytes)
        slice_after = canonical_sha256(muse_stop_slice(new_settings))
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
            raise SystemExit(f"muse install: --remove-stop-hook refuses with {len(matches)} managed Stop hooks")
        if len(matches) == 0:
            rec = {
                "removed_hook": None,
                "group_index": None,
                "hook_index": None,
                "group_dropped": False,
                "event_dropped": False,
                "surviving_group_sha256": None,
                "before_sha256": before_sha,
                "after_sha256": before_sha,
                "slice_before_sha256": slice_before,
                "slice_after_sha256": slice_before,
                "noop": True,
            }
            return rec, raw_before, True
        gi, hi, hook = matches[0]
        new_settings = copy.deepcopy(settings)
        groups = new_settings["hooks"][STOP_EVENT]
        grp = groups[gi]
        # F2: drop group ONLY when it is exactly {"hooks": [<the managed hook>]}
        if list(grp.keys()) == ["hooks"] and len(grp["hooks"]) == 1:
            del groups[gi]
            group_dropped = True
            surviving_digest = None
            if len(groups) == 0:
                del new_settings["hooks"][STOP_EVENT]
                event_dropped = True
            else:
                event_dropped = False
        else:
            del grp["hooks"][hi]
            group_dropped = False
            event_dropped = False
            surviving_digest = gdigest(grp)
        new_bytes = render_settings(new_settings)
        after_sha = sha256_bytes(new_bytes)
        slice_after = canonical_sha256(muse_stop_slice(new_settings))
        rec = {
            "removed_hook": copy.deepcopy(hook),
            "group_index": gi,
            "hook_index": hi,
            "group_dropped": group_dropped,
            "event_dropped": event_dropped,
            "surviving_group_sha256": surviving_digest,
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
            raise SystemExit(f"muse install: --reinsert-stop-hook: cannot read removal record {op_arg!r}: {e}")
        if not isinstance(rem, dict):
            raise SystemExit("muse install: --reinsert-stop-hook: removal record must be a JSON object")
        removed_hook = rem.get("removed_hook")
        rec_gi = rem.get("group_index")
        rec_hi = rem.get("hook_index")
        rec_gd = rem.get("group_dropped")
        rec_ed = rem.get("event_dropped")
        rec_sd = rem.get("surviving_group_sha256")
        if (not isinstance(removed_hook, dict)
                or not is_managed(STOP_EVENT, removed_hook.get("command", ""))
                or isinstance(rec_gi, bool) or not isinstance(rec_gi, int) or rec_gi < 0
                or isinstance(rec_hi, bool) or not isinstance(rec_hi, int) or rec_hi < 0
                or not isinstance(rec_gd, bool)
                or not isinstance(rec_ed, bool)):
            raise SystemExit("muse install: --reinsert-stop-hook: invalid removal record")
        if rec_gd:
            if rec_sd is not None:
                raise SystemExit("muse install: --reinsert-stop-hook: group_dropped=true requires surviving_group_sha256=null")
        else:
            if not isinstance(rec_sd, str) or not HEX64_RE.match(rec_sd):
                raise SystemExit("muse install: --reinsert-stop-hook: group_dropped=false requires 64-hex surviving_group_sha256")
        if len(matches) > 1:
            raise SystemExit(f"muse install: --reinsert-stop-hook refuses with {len(matches)} managed Stop hooks present")
        if len(matches) == 1:
            cur_gi, cur_hi, cur_hook = matches[0]
            if cur_hook == removed_hook:
                rec = {
                    "inserted_at": {"group_index": cur_gi, "hook_index": cur_hi},
                    "before_sha256": before_sha,
                    "after_sha256": before_sha,
                    "slice_before_sha256": slice_before,
                    "slice_after_sha256": slice_before,
                    "noop": True,
                }
                return rec, raw_before, True
            raise SystemExit("muse install: --reinsert-stop-hook: a different managed Stop hook is already present; refusing")
        new_settings = copy.deepcopy(settings)
        if rec_gd:
            hooks = new_settings.get("hooks")
            if hooks is None:
                hooks = {}
                new_settings["hooks"] = hooks
            elif not isinstance(hooks, dict):
                raise SystemExit("settings.json: hooks is not an object; refusing")
            groups = hooks.get(STOP_EVENT)
            if groups is None:
                groups = []
                hooks[STOP_EVENT] = groups
            elif not isinstance(groups, list):
                raise SystemExit("settings.json: hooks.Stop is not a list; refusing")
            gpos = max(0, min(rec_gi, len(groups)))
            groups.insert(gpos, {"hooks": [copy.deepcopy(removed_hook)]})
            inserted_at = {"group_index": gpos, "hook_index": 0}
        else:
            hooks = new_settings.get("hooks")
            groups = hooks.get(STOP_EVENT) if isinstance(hooks, dict) else None
            if not isinstance(groups, list):
                raise SystemExit("muse install: --reinsert-stop-hook: surviving group digest not matched (candidates: []); refusing")
            candidates = [
                gi for gi, grp in enumerate(groups)
                if isinstance(grp, dict) and gdigest(grp) == rec_sd
            ]
            if len(candidates) != 1:
                raise SystemExit(f"muse install: --reinsert-stop-hook: surviving group digest not uniquely matched (candidates: {candidates}); refusing")
            gpos = candidates[0]
            grp = groups[gpos]
            entries = grp.get("hooks")
            if not isinstance(entries, list):
                raise SystemExit(f"muse install: --reinsert-stop-hook: candidate group {gpos} has non-list hooks; refusing")
            hpos = max(0, min(rec_hi, len(entries)))
            entries.insert(hpos, copy.deepcopy(removed_hook))
            inserted_at = {"group_index": gpos, "hook_index": hpos}
        new_bytes = render_settings(new_settings)
        after_sha = sha256_bytes(new_bytes)
        slice_after = canonical_sha256(muse_stop_slice(new_settings))
        rec = {
            "inserted_at": inserted_at,
            "before_sha256": before_sha,
            "after_sha256": after_sha,
            "slice_before_sha256": slice_before,
            "slice_after_sha256": slice_after,
            "noop": False,
        }
        return rec, new_bytes, False

    raise SystemExit(f"muse install: unknown op {op!r}")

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
    fd, tmp_path = tempfile.mkstemp(dir=target_dir, prefix=".settings.braind-", suffix=".tmp")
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
                raise SystemExit("muse install: settings changed on disk during apply (violates --expect-sha256); refusing")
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

resolved_settings = os.path.realpath(settings_path)
settings_dir = os.path.dirname(resolved_settings)

if op in ("replace", "remove", "reinsert"):
    if not os.path.exists(resolved_settings):
        raise SystemExit(f"muse install: settings file does not exist at {settings_path}; refusing")
    if dry:
        raw_before, _ = read_snapshot(resolved_settings)
        if expect_sha and sha256_bytes(raw_before) != expect_sha:
            raise SystemExit(f"muse install: --expect-sha256 mismatch: expected {expect_sha}, got {sha256_bytes(raw_before)}")
        rec, _, _ = compute_stop_op(raw_before)
        print(json.dumps(rec, separators=(",", ":")))
        sys.exit(0)
    muse_lock_path = os.path.join(settings_dir, "." + os.path.basename(resolved_settings) + ".lock")
    muse_lock_fd = os.open(muse_lock_path, os.O_CREAT | os.O_RDWR, 0o644)
    try:
        fcntl.flock(muse_lock_fd, fcntl.LOCK_EX)
        lock_fd = os.open(resolved_settings + ".braind-lock", os.O_CREAT | os.O_RDWR, 0o644)
        try:
            fcntl.flock(lock_fd, fcntl.LOCK_EX)
            raw_before, cur_mode = read_snapshot(resolved_settings)
            for attempt in range(10):
                if expect_sha and sha256_bytes(raw_before) != expect_sha:
                    raise SystemExit(f"muse install: --expect-sha256 mismatch: expected {expect_sha}, got {sha256_bytes(raw_before)}")
                rec, new_bytes, noop = compute_stop_op(raw_before)
                if noop:
                    print(json.dumps(rec, separators=(",", ":")))
                    sys.exit(0)
                ensure_backup_once(resolved_settings, raw_before, cur_mode)
                ok, now, now_mode = atomic_replace_checked(resolved_settings, settings_dir, raw_before, cur_mode, new_bytes, attempt)
                if ok:
                    print(json.dumps(rec, separators=(",", ":")))
                    sys.exit(0)
                raw_before, cur_mode = now, now_mode
            raise SystemExit("settings kept changing on disk during Stop-only op; rerun to avoid clobbering it")
        finally:
            os.close(lock_fd)
    finally:
        os.close(muse_lock_fd)

# Full --hooks / --uninstall-hooks path
muse_lock_path = os.path.join(settings_dir, "." + os.path.basename(resolved_settings) + ".lock")
muse_lock_fd = os.open(muse_lock_path, os.O_CREAT | os.O_RDWR, 0o644)
try:
    fcntl.flock(muse_lock_fd, fcntl.LOCK_EX)
    lock_fd = os.open(resolved_settings + ".braind-lock", os.O_CREAT | os.O_RDWR, 0o644)
    try:
        fcntl.flock(lock_fd, fcntl.LOCK_EX)
        if not os.path.exists(resolved_settings):
            fd = os.open(resolved_settings, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o644)
            with os.fdopen(fd, "w", encoding="utf-8") as f:
                f.write("{}\n")
        raw_before, cur_mode = read_snapshot(resolved_settings)
        ensure_backup_once(resolved_settings, raw_before, cur_mode)
        for attempt in range(10):
            settings_doc, stripped = merged_settings(raw_before)
            fd, tmp_path = tempfile.mkstemp(dir=settings_dir, prefix=".settings.braind-", suffix=".tmp")
            try:
                with os.fdopen(fd, "w", encoding="utf-8") as f:
                    json.dump(settings_doc, f, indent=2)
                    f.write("\n")
                    f.flush()
                    os.fsync(f.fileno())
                os.chmod(tmp_path, cur_mode)
                now, now_mode = read_snapshot(resolved_settings)
                if now != raw_before or now_mode != cur_mode:
                    raw_before, cur_mode = now, now_mode
                    os.unlink(tmp_path)
                    time.sleep(0.05 * (attempt + 1))
                    continue
                os.replace(tmp_path, resolved_settings)
                dir_fd = os.open(settings_dir, os.O_RDONLY)
                try:
                    os.fsync(dir_fd)
                finally:
                    os.close(dir_fd)
                print(f"{op}: events now {', '.join(sorted(stripped)) or '(none)'}")
                sys.exit(0)
            except BaseException:
                try:
                    os.unlink(tmp_path)
                except OSError:
                    pass
                raise
        raise SystemExit("settings kept changing on disk during merge; rerun to avoid clobbering it")
    finally:
        os.close(lock_fd)
finally:
    os.close(muse_lock_fd)
PY
  if [ "$op" = "install" ] || [ "$op" = "uninstall" ]; then
    say "$op hooks in $settings (original backup preserved beside the resolved settings file as .bak-braind-hooks)"
  fi
}

if [ -n "$STOP_OP" ]; then
  run_hooks_py "$STOP_OP" 0 "$STOP_ARG" "$EXPECT_SHA256" "$DRY"
  exit 0
fi

if [ "$UNINSTALL_HOOKS" = 1 ]; then
  run_hooks_py uninstall 0 "" "" "$DRY"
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

[ "$HOOKS" = 1 ] && run_hooks_py install "$RUSTFMT_HOOK" "" "" "$DRY"
[ "$DRY" = 1 ] || say "done; check with: muse skills list"
