#!/usr/bin/env bash
# g5-smoke.sh — the frozen per-harness G5 smoke for the T5 migration
# (plan/braind-next item 51/T5a; consumed by T5b-T5i items 52-59).
# Drives ONE stdio MCP edge end to end against the REAL daemon home in
# $BRAIND_HOME and prints a PASS/FAIL line per step. Exit nonzero on
# any failure. The edge is whatever command follows `--`:
#
#   BRAIND_HOME=~/.braind scripts/g5-smoke.sh -- ~/.local/bin/braind connect
#   BRAIND_HOME=~/.braind scripts/g5-smoke.sh -- ~/.local/bin/braind shim --harness muse
#
# Steps (each maps 1:1 to the tool calls a real harness session makes
# through its registered `brains`/`brains-shim` server — in a harness
# session, run the same sequence with the harness's own tool names
# and require the same outcomes):
#   1 initialize            reply carries protocolVersion + serverInfo
#   2 tools/list            the v1 verbs are all present; whether the
#                           `bus` verb is lit is REPORTED (digest step)
#   3 attach create+write   a throwaway smoke/g5-<unique> brain; an
#                           agent ack's restored value is printed
#   4 learn                  one fact with a unique marker sentence
#   5 think                  the marker query finds that exact title
#   6 refusal shapes         delete with a WRONG confirm is a tool
#                           refusal (isError), attach of an unknown
#                           brain without create is a tool refusal,
#                           an unknown TOOL is an error (its channel —
#                           JSON-RPC error vs isError — is printed and
#                           must match across edges being compared)
#   7 digest (only if bus)   bus digest on the smoke brain replies
#                           without isError (empty digest is fine)
#   8 delete                 the smoke brain is deleted (correct
#                           confirm) unless --keep-brain
#
# Steps this script cannot do alone (runbook for T5b-T5i, in the real
# harness session, around two runs of this script):
#   daemon-restart resume — run the script with --keep-brain, restart
#     the daemon (systemctl --user restart <unit>), relaunch the
#     harness, and require a BARE learn (no brain:) in the relaunched
#     session to land in the pre-restart write target. This needs
#     item-29 resume + item-31 restore-status (LANDED in-tree:
#     tests/shim_resume.rs, tools/attach.rs agent.restored). An
#     `expired` restored ack is a loud rebuild, never a silent pass.
#   digest visibility — when step 2 reports the bus lit, also require
#     a digest frame to be visible at the harness seam (envelope
#     piggyback or explicit bus digest pull, per the ratified
#     ~300tok envelope clamp) after a second session publishes.
#   failed registration — register a deliberately broken side-by-side
#     entry (bad path) beside the live one; the live server must keep
#     answering and the broken one must fail loudly (per-task drill).
#
# The script writes ONLY into its throwaway smoke/g5-* brain and
# deletes it (step 8). It never edits any harness registration.
set -euo pipefail

KEEP=0
case "${1:-}" in --keep-brain) KEEP=1; shift ;; esac
[ "${1:-}" = "--" ] || { sed -n '2,12p' "$0" >&2; exit 2; }
shift
[ $# -ge 1 ] || { echo "g5-smoke: no server command after --" >&2; exit 2; }

G5_KEEP="$KEEP" python3 - "$@" <<'PY'
import json, os, subprocess, sys, time

cmd = sys.argv[1:]
keep = os.environ.get("G5_KEEP") == "1"
brain = f"smoke/g5-{os.getpid()}-{int(time.time())}"
marker = f"g5 smoke marker {brain}"
fails = []

def step(name, cond, detail=""):
    print(f"{'  ok ' if cond else ' FAIL'} {name}" + (f" — {detail}" if detail else ""))
    if not cond:
        fails.append(name)

proc = subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                        stderr=subprocess.PIPE, text=True, bufsize=1)
_next = [0]
def rpc(method, params=None, notify=False):
    _next[0] += 1
    msg = {"jsonrpc": "2.0", "method": method}
    if not notify:
        msg["id"] = _next[0]
    if params is not None:
        msg["params"] = params
    proc.stdin.write(json.dumps(msg) + "\n")
    proc.stdin.flush()
    if notify:
        return None
    while True:
        line = proc.stdout.readline()
        if not line:
            err = proc.stderr.read() if proc.poll() is not None else ""
            raise SystemExit(f"g5-smoke: server closed the stream at {method}\nstderr:\n{err}")
        line = line.strip()
        if not line:
            continue
        doc = json.loads(line)
        if doc.get("id") == _next[0]:
            return doc
        # A notification from the server (e.g. a digest frame): show it.
        print(f"  note server notification: {line[:200]}")

def call(tool, args):
    return rpc("tools/call", {"name": tool, "arguments": args})

def body(reply):
    """(parsed content[0].text or None, is_error, channel)"""
    if "error" in reply:
        return None, True, "jsonrpc-error"
    r = reply.get("result") or {}
    text = ((r.get("content") or [{}])[0]).get("text", "")
    try:
        return json.loads(text), bool(r.get("isError")), "isError" if r.get("isError") else "ok"
    except Exception:
        return text, bool(r.get("isError")), "isError" if r.get("isError") else "ok"

print(f"=== G5 smoke via: {' '.join(cmd)} (brain {brain}) ===")
init = rpc("initialize", {"protocolVersion": "2025-03-26",
                          "capabilities": {}, "clientInfo": {"name": "g5-smoke", "version": "1"}})
step("initialize", "result" in init and "protocolVersion" in (init.get("result") or {}),
     str((init.get("result") or {}).get("serverInfo", init.get("error"))))
rpc("notifications/initialized", notify=True)

tools_reply = rpc("tools/list")
names = [t.get("name") for t in (tools_reply.get("result") or {}).get("tools", [])]
want = ["attach", "learn", "think", "delete", "plan", "state", "query", "discover"]
step("tools/list v1 verbs", all(w in names for w in want), " ".join(names))
bus_lit = "bus" in names
print(f"  note bus verb {'LIT (digest step applies)' if bus_lit else 'not present (digest step skipped)'}")

ack, err, _ = body(call("attach", {"brains": [brain], "create": True, "write": brain,
                                   "description": "g5 smoke throwaway"}))
restored = (ack or {}).get("agent", {}).get("restored") if isinstance(ack, dict) else None
step("attach create+write", not err and isinstance(ack, dict), f"restored={restored!r}")

rec, err, _ = body(call("learn", {"title": "g5 smoke fact", "kind": "fact", "body": marker}))
step("learn", not err and isinstance(rec, dict) and bool(rec.get("ref")), str(rec)[:120] if err else "")

found, err, _ = body(call("think", {"query": marker, "brains": [brain]}))
titles = [r.get("title") for r in (found or {}).get("results", [])] if isinstance(found, dict) else []
step("think finds it", not err and "g5 smoke fact" in titles, f"titles={titles}")

_, err, ch = body(call("delete", {"brain": brain, "confirm": "wrong-name"}))
step("refusal: delete wrong confirm isError", err and ch == "isError", f"channel={ch}")
_, err, ch = body(call("attach", {"brains": ["smoke/never-created-xyz"]}))
step("refusal: attach unknown brain isError", err and ch == "isError", f"channel={ch}")
_, err, ch = body(call("no-such-verb", {}))
step("refusal: unknown tool errors (channel pinned for cross-edge compare)", err, f"channel={ch}")

if bus_lit:
    # braind's bus verb: digest is an op on the session's attached scope.
    _, err, ch = body(call("bus", {"op": "digest"}))
    step("bus digest replies (empty is fine)", not err, f"channel={ch}")

# Re-attach (the refusal probes left the session scope as the daemon
# kept it; make the write target explicit again before cleanup).
body(call("attach", {"brains": [brain], "write": brain}))
if keep:
    print(f"  note --keep-brain: {brain} left in place (restart-resume runbook step)")
else:
    _, err, ch = body(call("delete", {"brain": brain, "confirm": brain}))
    step("delete smoke brain", not err, f"channel={ch}")

proc.stdin.close()
try:
    proc.wait(timeout=10)
except subprocess.TimeoutExpired:
    proc.kill()
stderr = proc.stderr.read()
if stderr.strip():
    print(f"  note server stderr (first 400 chars): {stderr[:400]!r}")

print(f"=== G5 smoke: {'PASS' if not fails else 'FAIL: ' + ', '.join(fails)} ===")
sys.exit(1 if fails else 0)
PY
