#!/usr/bin/env bash
# t5-muse-dryrun.sh — the T5b Muse dry-run (plan/braind-next item 52):
# side-by-side `brains-shim` registration beside `brains` in a SCRATCH
# Muse config, against a SCRATCH Braind home served by a grpc build
# from this tree. DRY-RUN ONLY: zero writes to the live Muse config
# (~/.config/muse) or the live Braind home — the live settings hash
# and `muse mcp list --user --json` output are captured before/after
# (read-only) and asserted unchanged. The live flip is item 53 and is
# owner-gated; nothing here performs or prepares it in live files.
#
#   BRAIND_BIN=$CARGO_TARGET_DIR/debug/braind scripts/t5-muse-dryrun.sh [--with-muse-exec]
#
# BRAIND_BIN must be a `--features grpc,candle` build (serve needs the
# encoders; shim needs grpc). The installed ~/.local/bin/braind is a
# pre-grpc build with no `shim` subcommand — this script refuses it
# loudly rather than falling back (rebuilding it is item 53's staging,
# not this dry-run's).
#
# Steps (each prints ok/FAIL; exit nonzero on any failure; transcripts
# land in the scratch evidence dir, whose path is printed):
#   0 pre-state     live muse list + settings sha256 (read-only);
#                   scratch config = byte copy of the live settings,
#                   normalized: `brains` re-pointed at the scratch
#                   binary/home, `serena` dropped (daemon-independent,
#                   would only add uvx startup noise)
#   1 register      `brains-shim` -> `$BRAIND_BIN shim --harness muse`
#                   added beside `brains` (connect) in the scratch
#                   config only (XDG_CONFIG_HOME — proven isolated:
#                   the live hash is re-checked after every mutation)
#   2 daemon        scratch home, scratch ports, models symlinked
#                   read-only from $BRAIND_MODELS (default
#                   ~/.braind/models); [grpc] staged explicitly
#   3 g5 smoke      scripts/g5-smoke.sh (frozen by T5a, item 51) via
#                   BOTH edges: `connect` (control) and `shim`
#   4 resume        parent-key relaunch across a daemon restart
#                   (item 29 keying): one parent process spawns a shim,
#                   attaches a write target, learns; shim killed,
#                   daemon restarted, shim relaunched under the SAME
#                   parent; a BARE learn must land in the pre-restart
#                   target (loud rebuild / refusal = FAIL)
#   5 failed reg    `brains-broken` -> a nonexistent path is added
#                   side-by-side; spawning it fails loudly while the
#                   shim edge still passes the full G5 smoke
#   6 muse session  (--with-muse-exec) a bus chat event is seeded
#                   from a separate shim session (fresh-session digest
#                   probe first), then a real headless Muse session
#                   on the scratch config drives brains-shim
#                   attach/learn/think + bus digest against it; the
#                   record is then verified and the brain deleted
#                   over the shim
#   7 rollback      brains-broken + brains-shim removed; the scratch
#                   registration state must diff EMPTY against the
#                   step-0 pre-state, and the live config must be
#                   byte-identical to its step-0 hash
set -euo pipefail

WITH_EXEC=0
case "${1:-}" in --with-muse-exec) WITH_EXEC=1; shift ;; esac
[ $# -eq 0 ] || { echo "t5-muse-dryrun: unknown argument $1" >&2; exit 2; }

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BIN="${BRAIND_BIN:-}"
[ -n "$BIN" ] && [ -x "$BIN" ] || { echo "t5-muse-dryrun: set BRAIND_BIN to a --features grpc,candle braind build" >&2; exit 2; }
BIN="$(realpath "$BIN")"
"$BIN" help 2>&1 | grep -q 'braind shim' || {
  echo "t5-muse-dryrun: $BIN has no 'braind shim' subcommand (pre-grpc build?) — refusing to fall back" >&2; exit 2; }
MODELS="${BRAIND_MODELS:-$HOME/.braind/models}"
[ -d "$MODELS" ] || { echo "t5-muse-dryrun: models dir $MODELS missing (set BRAIND_MODELS)" >&2; exit 2; }
LIVE_MUSE_DIR="${LIVE_MUSE_DIR:-${XDG_CONFIG_HOME:-$HOME/.config}/muse}"
HTTP_PORT="${T5M_HTTP_PORT:-27446}"
GRPC_PORT="${T5M_GRPC_PORT:-27447}"
for p in "$HTTP_PORT" "$GRPC_PORT"; do
  if ss -ltn "sport = :$p" 2>/dev/null | grep -q LISTEN; then
    echo "t5-muse-dryrun: scratch port $p already in use" >&2; exit 2
  fi
done

# Scratch lives on a disk-backed dir by default: the T5a backup set
# byte-copies the binary (a debug build is ~2 GiB), which overflows a
# tmpfs /tmp. Override with T5M_SCRATCH_PARENT.
SCRATCH_PARENT="${T5M_SCRATCH_PARENT:-$HOME/.cache}"
mkdir -p "$SCRATCH_PARENT"
SCRATCH="$(mktemp -d "$SCRATCH_PARENT/braind-t5m-XXXXXXXX")"
EV="$SCRATCH/evidence"
mkdir -p "$EV" "$SCRATCH/config/muse" "$SCRATCH/home"
export BRAIND_HOME="$SCRATCH/home"
FAILS=()
step() { # step <name> <ok:0|1> [detail]
  if [ "$2" = 1 ]; then echo "  ok  $1${3:+ — $3}"; else echo " FAIL $1${3:+ — $3}"; FAILS+=("$1"); fi
}
note() { echo "  note $*"; }

DAEMON_PID=""
start_daemon() {
  BRAIND_HOME="$SCRATCH/home" "$BIN" serve >"$EV/daemon.log" 2>&1 &
  DAEMON_PID=$!
  for _ in $(seq 1 300); do
    curl -fsS "http://127.0.0.1:$HTTP_PORT/healthz" >/dev/null 2>&1 && return 0
    kill -0 "$DAEMON_PID" 2>/dev/null || { echo "daemon died; log:" >&2; tail -n 30 "$EV/daemon.log" >&2; return 1; }
    sleep 1
  done
  echo "daemon not healthy after 300s" >&2; return 1
}
stop_daemon() {
  [ -n "$DAEMON_PID" ] || return 0
  kill "$DAEMON_PID" 2>/dev/null || true
  wait "$DAEMON_PID" 2>/dev/null || true
  DAEMON_PID=""
}
trap stop_daemon EXIT

# Normalised registration snapshot from a settings.json (exact mcpServers).
snap() { python3 -c 'import json,sys; print(json.dumps(json.load(open(sys.argv[1])).get("mcpServers",{}),indent=2,sort_keys=True))' "$1"; }
live_sha() { sha256sum "$LIVE_MUSE_DIR/settings.json" | cut -d' ' -f1; }
smuse() { XDG_CONFIG_HOME="$SCRATCH/config" muse "$@"; }

echo "=== T5b muse dry-run (item 52) ==="
echo "scratch: $SCRATCH"
echo "binary:  $BIN"

# --- 0: pre-state ------------------------------------------------------------
LIVE_SHA0="$(live_sha)"
muse mcp list --user --json >"$EV/live-list-before.json" 2>&1 || true
for f in settings.json auth.json trust.json; do
  [ -f "$LIVE_MUSE_DIR/$f" ] && cp -p "$LIVE_MUSE_DIR/$f" "$SCRATCH/config/muse/$f"
done
step "scratch config is a byte copy of live settings" \
  "$([ "$(sha256sum "$SCRATCH/config/muse/settings.json" | cut -d' ' -f1)" = "$LIVE_SHA0" ] && echo 1 || echo 0)" \
  "live sha256 $LIVE_SHA0"
# Normalize the scratch copy: brains -> scratch binary/home (connect), drop serena.
smuse mcp remove brains --user >/dev/null 2>&1 || true
smuse mcp remove serena --user >/dev/null 2>&1 || true
smuse mcp add brains --user -e "BRAIND_HOME=$SCRATCH/home" -- "$BIN" connect >"$EV/register-brains.txt" 2>&1
snap "$SCRATCH/config/muse/settings.json" >"$EV/snap-pre.json"
smuse mcp list --user --json >"$EV/list-pre.json" 2>&1
step "live config untouched by scratch normalization" "$([ "$(live_sha)" = "$LIVE_SHA0" ] && echo 1 || echo 0)"

# --- scratch daemon home ------------------------------------------------------
cat >"$SCRATCH/home/config.toml" <<CFG
[daemon]
bind = "127.0.0.1"
port = $HTTP_PORT

[grpc]
bind = "127.0.0.1"
port = $GRPC_PORT

[model]
CFG
ln -s "$MODELS" "$SCRATCH/home/models"

# T5a backup set over the pre-registration scratch state (file rows
# repointed at the scratch binary/home; the muse query row rides the
# ambient XDG, so run it against the scratch config). This is the set
# the rollback rehearsal is measured against; the LIVE pre-state is
# the list+sha captured in step 0 (read-only).
if XDG_CONFIG_HOME="$SCRATCH/config" T5_BIN="$BIN" BRAIND_HOME="$SCRATCH/home" \
     "$REPO_ROOT/scripts/t5-backup.sh" capture "$EV/backup-set" >"$EV/backup-capture.txt" 2>&1; then
  step "t5-backup capture (scratch pre-state set)" 1
else
  step "t5-backup capture (scratch pre-state set)" 0 "see evidence/backup-capture.txt"
fi

# --- 1: side-by-side registration --------------------------------------------
smuse mcp add brains-shim --user -e "BRAIND_HOME=$SCRATCH/home" -- "$BIN" shim --harness muse \
  >"$EV/register-brains-shim.txt" 2>&1
snap "$SCRATCH/config/muse/settings.json" >"$EV/snap-mid.json"
if python3 - "$EV/snap-pre.json" "$EV/snap-mid.json" <<'PY'
import json, sys
pre, mid = (json.load(open(p)) for p in sys.argv[1:])
added = set(mid) - set(pre)
changed = {k for k in pre if pre[k] != mid.get(k)}
sys.exit(0 if added == {"brains-shim"} and not changed else 1)
PY
then step "registration diff is exactly +brains-shim" 1; else step "registration diff is exactly +brains-shim" 0 "see evidence/snap-*.json"; fi
step "live config untouched by brains-shim registration" "$([ "$(live_sha)" = "$LIVE_SHA0" ] && echo 1 || echo 0)"

# --- 2+3: daemon + G5 via both edges ------------------------------------------
start_daemon && step "scratch daemon healthy" 1 "http $HTTP_PORT grpc $GRPC_PORT" || step "scratch daemon healthy" 0
g5() { # g5 <label> <edge...>
  local label="$1"; shift
  if BRAIND_HOME="$SCRATCH/home" "$REPO_ROOT/scripts/g5-smoke.sh" -- "$@" >"$EV/g5-$label.txt" 2>&1; then
    step "g5 smoke via $label" 1
  else
    step "g5 smoke via $label" 0 "see evidence/g5-$label.txt"
  fi
  grep -E '^(  ok| FAIL|  note bus|=== G5)' "$EV/g5-$label.txt" | sed 's/^/    /' || true
}
g5 connect "$BIN" connect
g5 shim "$BIN" shim --harness muse

# --- 4: daemon-restart + shim relaunch resume (item 29 keying) ----------------
# The python driver IS the stable parent: both shim children share its
# pid+start (the relaunch key), exactly as two shim launches under one
# long-lived Muse process would. It restarts the daemon via a
# self-contained helper that kills by the scratch pidfile only (a
# pkill pattern could match other agents' scratch daemons here).
cat >"$SCRATCH/restart-daemon.sh" <<RS
#!/usr/bin/env bash
kill "\$(cat "$SCRATCH/daemon.pid")" 2>/dev/null || true
sleep 1
BRAIND_HOME="$SCRATCH/home" nohup "$BIN" serve >>"$EV/daemon.log" 2>&1 &
echo \$! >"$SCRATCH/daemon.pid"
for _ in \$(seq 1 300); do curl -fsS "http://127.0.0.1:$HTTP_PORT/healthz" >/dev/null 2>&1 && exit 0; sleep 1; done
exit 1
RS
chmod +x "$SCRATCH/restart-daemon.sh"
echo "$DAEMON_PID" >"$SCRATCH/daemon.pid"

if BRAIND_HOME="$SCRATCH/home" T5M_RESTART="$SCRATCH/restart-daemon.sh" \
     python3 - "$BIN" >"$EV/resume.txt" 2>&1 <<'PY'
import json, os, subprocess, sys, time
bin_ = sys.argv[1]
brain = f"smoke/t5-resume-{os.getpid()}-{int(time.time())}"
env = dict(os.environ, BRAIND_SHIM_HARNESS="muse")
env.pop("BRAIND_CONNECT_SLOT", None)

def spawn():
    return subprocess.Popen([bin_, "shim", "--harness", "muse"],
                            stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                            stderr=subprocess.PIPE, text=True, bufsize=1, env=env)
class Rpc:
    def __init__(self, proc): self.p, self.n = proc, 0
    def call(self, method, params=None, notify=False):
        self.n += 1
        msg = {"jsonrpc": "2.0", "method": method}
        if not notify: msg["id"] = self.n
        if params is not None: msg["params"] = params
        self.p.stdin.write(json.dumps(msg) + "\n"); self.p.stdin.flush()
        if notify: return None
        while True:
            line = self.p.stdout.readline()
            if not line: raise SystemExit(f"shim closed stream at {method}")
            doc = json.loads(line)
            if doc.get("id") == self.n: return doc
            print(f"  note notification: {line.strip()[:200]}")
    def tool(self, name, args):
        r = self.call("tools/call", {"name": name, "arguments": args})
        res = r.get("result") or {}
        text = ((res.get("content") or [{}])[0]).get("text", "")
        try: body = json.loads(text)
        except Exception: body = text
        full = {"isError": bool(res.get("isError")), "content": res.get("content"), "body": body}
        if "error" in r: full.update(isError=True, body=r["error"])
        return full
    def init(self):
        self.call("initialize", {"protocolVersion": "2025-03-26", "capabilities": {},
                                 "clientInfo": {"name": "t5-resume", "version": "1"}})
        self.call("notifications/initialized", notify=True)

fails = []
def step(name, cond, detail=""):
    print(f"{'  ok ' if cond else ' FAIL'} {name}" + (f" — {detail}" if detail else ""))
    if not cond: fails.append(name)

print(f"=== resume drill: parent pid {os.getpid()}, brain {brain} ===")
p1 = Rpc(spawn()); p1.init()
ack = p1.tool("attach", {"brains": [brain], "create": True, "write": brain,
                         "description": "t5 resume throwaway"})
restored1 = (ack["body"] or {}).get("agent", {}).get("restored") if isinstance(ack["body"], dict) else None
step("shim1 attach create+write", not ack["isError"], f"restored={restored1!r}")
r = p1.tool("learn", {"title": "t5 resume fact one", "kind": "fact",
                      "body": f"t5 resume marker one {brain}"})
step("shim1 bare learn (write target)", not r["isError"])
p1.p.kill(); p1.p.wait(timeout=10)
err1 = p1.p.stderr.read()
print(f"  note shim1 killed; stderr: {err1[:300]!r}")

rc = subprocess.run([os.environ["T5M_RESTART"]]).returncode
step("daemon restarted + healthy", rc == 0)

p2 = Rpc(spawn()); p2.init()
r = p2.tool("learn", {"title": "t5 resume fact two", "kind": "fact",
                      "body": f"t5 resume marker two {brain}"})
step("shim2 BARE learn after daemon restart lands in pre-restart target",
     not r["isError"], str(r["body"])[:200])
ref = (r["body"] or {}).get("ref", "") if isinstance(r["body"], dict) else ""
step("shim2 learn ref names the pre-restart brain", brain in ref, ref)
ack = p2.tool("attach", {"brains": [brain], "write": brain})
restored2 = (ack["body"] or {}).get("agent", {}).get("restored") if isinstance(ack["body"], dict) else None
print(f"  note shim2 attach restored={restored2!r} (agent={str((ack['body'] or {}).get('agent'))[:200]})")
found = p2.tool("think", {"query": f"t5 resume marker two {brain}", "brains": [brain]})
titles = [x.get("title") for x in (found["body"] or {}).get("results", [])] if isinstance(found["body"], dict) else []
step("shim2 think finds post-restart fact", "t5 resume fact two" in titles, f"titles={titles}")
d = p2.tool("delete", {"brain": brain, "confirm": brain})
step("delete resume brain", not d["isError"])
p2.p.stdin.close()
try: p2.p.wait(timeout=10)
except subprocess.TimeoutExpired: p2.p.kill()
err2 = p2.p.stderr.read()
if err2.strip(): print(f"  note shim2 stderr: {err2[:400]!r}")
print(f"=== resume drill: {'PASS' if not fails else 'FAIL: ' + ', '.join(fails)} ===")
sys.exit(1 if fails else 0)
PY
then step "daemon-restart + shim relaunch resume" 1; else step "daemon-restart + shim relaunch resume" 0 "see evidence/resume.txt"; fi
sed 's/^/    /' "$EV/resume.txt" | head -n 40
# The restart script replaced the daemon; adopt its pid for cleanup.
DAEMON_PID="$(cat "$SCRATCH/daemon.pid" 2>/dev/null || echo "$DAEMON_PID")"

# --- 5: failed-registration drill ---------------------------------------------
smuse mcp add brains-broken --user -e "BRAIND_HOME=$SCRATCH/home" -- /nonexistent/braind-t5m shim --harness muse \
  >"$EV/register-brains-broken.txt" 2>&1
if timeout 10 /nonexistent/braind-t5m shim --harness muse </dev/null >"$EV/broken-spawn.txt" 2>&1; then
  step "broken entry fails loudly when spawned" 0 "spawn unexpectedly succeeded"
else
  step "broken entry fails loudly when spawned" 1 "$(head -c 120 "$EV/broken-spawn.txt" | tr '\n' ' ')"
fi
smuse mcp get brains-broken --json >"$EV/broken-get.json" 2>&1 || smuse mcp get brains-broken >"$EV/broken-get.json" 2>&1 || true
g5 shim-after-broken "$BIN" shim --harness muse

# --- 6: real Muse session (optional) ------------------------------------------
if [ "$WITH_EXEC" = 1 ]; then
  EXEC_BRAIN="smoke/t5m-exec-$$-$(date +%s)"
  # Seed a bus event from a SEPARATE shim session first, so the muse
  # session's digest pull is non-empty; a fresh probe session proves
  # the event is digest-visible under the same conditions the muse
  # session starts in (digest never advances the cursor).
  BRAIND_HOME="$SCRATCH/home" EXEC_BRAIN="$EXEC_BRAIN" python3 - "$BIN" >"$EV/exec-seed.txt" 2>&1 <<'PY' \
    && step "digest seed: fresh shim session sees published chat event" 1 \
    || step "digest seed: fresh shim session sees published chat event" 0 "see evidence/exec-seed.txt"
import json, os, subprocess, sys
brain = os.environ["EXEC_BRAIN"]
def session():
    p = subprocess.Popen([sys.argv[1], "shim", "--harness", "muse"], stdin=subprocess.PIPE,
                         stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, bufsize=1)
    n = [0]
    def rpc(method, params=None, notify=False):
        n[0] += 1
        msg = {"jsonrpc": "2.0", "method": method}
        if not notify: msg["id"] = n[0]
        if params is not None: msg["params"] = params
        p.stdin.write(json.dumps(msg) + "\n"); p.stdin.flush()
        if notify: return None
        while True:
            doc = json.loads(p.stdout.readline())
            if doc.get("id") == n[0]: return doc
    def tool(name, args):
        r = rpc("tools/call", {"name": name, "arguments": args})
        res = r.get("result") or {}
        text = ((res.get("content") or [{}])[0]).get("text", "")
        try: return json.loads(text), bool(res.get("isError")), res.get("content")
        except Exception: return text, bool(res.get("isError")), res.get("content")
    rpc("initialize", {"protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "t5-seed", "version": "1"}})
    rpc("notifications/initialized", notify=True)
    return p, tool
p, tool = session()
_, e1, _ = tool("attach", {"brains": [brain], "create": True, "write": brain,
                           "description": "t5 muse-exec throwaway"})
pub, e2, _ = tool("bus", {"op": "publish", "brain": brain, "class": "chat",
                          "body": "t5m digest seed event"})
print(f"publish err={e2} body={str(pub)[:200]}")
p.stdin.close(); p.wait(timeout=10)
# Chat arrives via SUBSCRIPTION match (attach alone only expands the
# scan set), so the probe — like the muse session after it — attaches
# with an agent subscription over the smoke/ subtree.
p, tool = session()
tool("attach", {"brains": [brain], "write": brain,
                "agent": {"harness": "muse", "subscriptions": ["smoke/"]}})
dig, e3, content = tool("bus", {"op": "digest"})
print(f"probe digest err={e3} body={json.dumps(dig)[:400]}")
print(f"probe reply content blocks={len(content or [])}")
if content and len(content) > 1:
    print(f"content[1]={str(content[1])[:300]}")
p.stdin.close(); p.wait(timeout=10)
counts = (dig or {}).get("counts", {}) if isinstance(dig, dict) else {}
sys.exit(0 if not (e1 or e2 or e3) and counts.get("chat", 0) >= 1 else 1)
PY
  cat "$EV/exec-seed.txt" | sed 's/^/    /'
  cat >"$EV/exec-prompt.txt" <<PROMPT
Use ONLY the MCP tools of the server named brains-shim (never brains, never serena, no shell). Do exactly this, then stop:
1. attach with brains=["$EXEC_BRAIN"], write="$EXEC_BRAIN", agent={"harness":"muse","subscriptions":["smoke/"]} (the brain already exists; do not create it).
2. learn a fact: title "t5m exec fact", kind "fact", body "t5m exec marker $EXEC_BRAIN".
3. think with query "t5m exec marker $EXEC_BRAIN" and brains=["$EXEC_BRAIN"].
4. If a bus tool exists on brains-shim, call it with op "digest".
Final reply: one line with the brain name, the learn ref, whether think found the title, and the bus digest outcome.
PROMPT
  if (cd "$REPO_ROOT" && XDG_CONFIG_HOME="$SCRATCH/config" timeout 900 muse exec --yolo --no-session-log \
        --json --prompt-file "$EV/exec-prompt.txt" >"$EV/muse-exec.jsonl" 2>"$EV/muse-exec.err"); then
    if grep -q 'brains-shim' "$EV/muse-exec.jsonl" && grep -q "$EXEC_BRAIN" "$EV/muse-exec.jsonl"; then
      step "real muse session drove brains-shim" 1 "brain $EXEC_BRAIN"
    else
      step "real muse session drove brains-shim" 0 "transcript names neither server nor brain; see evidence/muse-exec.jsonl"
    fi
  else
    step "real muse session drove brains-shim" 0 "muse exec failed; see evidence/muse-exec.err"
  fi
  if grep -q 't5m digest seed event' "$EV/muse-exec.jsonl" 2>/dev/null \
     || grep -q '\\"chat\\":1' "$EV/muse-exec.jsonl" 2>/dev/null \
     || grep -q '"chat":1' "$EV/muse-exec.jsonl" 2>/dev/null; then
    step "seeded digest visible in muse transcript" 1
  else
    step "seeded digest visible in muse transcript" 0 "see evidence/muse-exec.jsonl (bus tool result)"
  fi
  # Verify + clean the exec brain over the shim edge directly.
  BRAIND_HOME="$SCRATCH/home" EXEC_BRAIN="$EXEC_BRAIN" python3 - "$BIN" >"$EV/exec-verify.txt" 2>&1 <<'PY' \
    && step "exec brain verified + deleted via shim" 1 \
    || step "exec brain verified + deleted via shim" 0 "see evidence/exec-verify.txt"
import json, os, subprocess, sys
brain = os.environ["EXEC_BRAIN"]
p = subprocess.Popen([sys.argv[1], "shim", "--harness", "muse"], stdin=subprocess.PIPE,
                     stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, bufsize=1)
n = [0]
def rpc(method, params=None, notify=False):
    n[0] += 1
    msg = {"jsonrpc": "2.0", "method": method}
    if not notify: msg["id"] = n[0]
    if params is not None: msg["params"] = params
    p.stdin.write(json.dumps(msg) + "\n"); p.stdin.flush()
    if notify: return None
    while True:
        doc = json.loads(p.stdout.readline())
        if doc.get("id") == n[0]: return doc
def tool(name, args):
    r = rpc("tools/call", {"name": name, "arguments": args})
    res = r.get("result") or {}
    text = ((res.get("content") or [{}])[0]).get("text", "")
    try: return json.loads(text), bool(res.get("isError"))
    except Exception: return text, bool(res.get("isError"))
rpc("initialize", {"protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "t5-verify", "version": "1"}})
rpc("notifications/initialized", notify=True)
tool("attach", {"brains": [brain], "write": brain})
found, err = tool("think", {"query": f"t5m exec marker {brain}", "brains": [brain]})
titles = [x.get("title") for x in (found or {}).get("results", [])] if isinstance(found, dict) else []
print(f"think titles={titles} err={err}")
_, derr = tool("delete", {"brain": brain, "confirm": brain})
print(f"delete err={derr}")
p.stdin.close(); p.wait(timeout=10)
sys.exit(0 if "t5m exec fact" in titles and not derr else 1)
PY
else
  note "real Muse session skipped (pass --with-muse-exec)"
fi

# --- 7: rollback rehearsal -------------------------------------------------------
smuse mcp remove brains-broken --user >"$EV/remove-broken.txt" 2>&1 || true
smuse mcp remove brains-shim --user >"$EV/remove-brains-shim.txt" 2>&1 || true
snap "$SCRATCH/config/muse/settings.json" >"$EV/snap-post.json"
if diff -u "$EV/snap-pre.json" "$EV/snap-post.json" >"$EV/rollback.diff"; then
  step "rollback: scratch registration diff vs pre-state is empty" 1
else
  step "rollback: scratch registration diff vs pre-state is empty" 0 "see evidence/rollback.diff"
fi
muse mcp list --user --json >"$EV/live-list-after.json" 2>&1 || true
if diff -u "$EV/live-list-before.json" "$EV/live-list-after.json" >"$EV/live-list.diff"; then
  step "live muse registration query unchanged" 1
else
  step "live muse registration query unchanged" 0 "see evidence/live-list.diff"
fi
step "live settings byte-identical (sha256)" "$([ "$(live_sha)" = "$LIVE_SHA0" ] && echo 1 || echo 0)" "$LIVE_SHA0"

stop_daemon
trap - EXIT
echo "=== T5b muse dry-run: $([ ${#FAILS[@]} -eq 0 ] && echo PASS || echo "FAIL: ${FAILS[*]}") ==="
echo "evidence: $EV"
[ ${#FAILS[@]} -eq 0 ]
