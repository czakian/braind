#!/usr/bin/env bash
# owner-inbox-proof.sh — P6 (plan/braind-next item 49): the owner
# PULL inbox presentation proof on the INSTALLED muse harness
# against a SCRATCH BRAIND_HOME. The live daemon, live ~/.braind and
# live ~/.config/muse are never written: the daemon is a scratch
# process on scratch ports, muse runs with scratch XDG config/data
# (auth.json is copied in, mode 600), and every session runs in a
# scratch workspace.
#
# Frozen contract under proof (M2 item 41 + P1 item 44): the owner
# inbox is PULL-ONLY. Nothing here notifies, wakes, or pushes: an
# agent publishes owner_question and ends; a LATER owner-labeled
# session sees the SessionStart pointer, an envelope digest
# (content[1]) naming the unacked question, pulls inbox, read_acks
# (digest still shows it), answers via reply_to, acks (digest drops
# it), pins the answered question into a think-discoverable
# decision; the asker's fresh session pulls the answer at its next
# seam and acks it (both asserted from raw tool results). Timestamps in evidence/timeline.txt make the idle gap
# explicit — no push is assumed anywhere.
#
# P2 (item 45, the shipped hook appending the seam pointer) has not
# landed, so the scratch settings register TWO SessionStart hooks:
# the shipped daemon-free pointer script from this checkout plus a
# scratch script emitting the P1 SEAM_POINTER_TEXT verbatim
# (extracted from crates/braind/src/bus.rs at run time). Live hook
# publication stays owner-gated (plan/braind-hooks item 14).
#
# Usage:
#   BRAIND_BIN=/path/to/braind clients/muse/scripts/owner-inbox-proof.sh [--clean]
#
# BRAIND_BIN must be a `candle,grpc` build of this checkout (the
# daemon needs an encoder; the shim needs gRPC):
#   cargo build -p braind --features candle,grpc
# Env: MUSE_BIN (default: muse on PATH — the installed harness),
# P6_MODELS (default ~/.braind/models, copied reflink-cheap into the
# scratch home), P6_IDLE_SECS (default 20), P6_MODEL (default: the
# live settings' model). Evidence lands in the scratch dir (printed
# at the end); --clean deletes it after a PASS.
set -euo pipefail

CLEAN=0; [ "${1:-}" = "--clean" ] && CLEAN=1
BRAIND_BIN="${BRAIND_BIN:?set BRAIND_BIN to a candle,grpc braind build}"
MUSE_BIN="${MUSE_BIN:-muse}"
IDLE="${P6_IDLE_SECS:-20}"
REPO="$(cd "$(dirname "$0")/../../.." && pwd)"
MODELS="${P6_MODELS:-$HOME/.braind/models}"
[ -x "$BRAIND_BIN" ] || { echo "proof: BRAIND_BIN not executable: $BRAIND_BIN" >&2; exit 2; }
[ -d "$MODELS" ] || { echo "proof: no models dir at $MODELS (set P6_MODELS)" >&2; exit 2; }
command -v "$MUSE_BIN" >/dev/null || { echo "proof: muse harness not found: $MUSE_BIN" >&2; exit 2; }

SCRATCH="$(mktemp -d /tmp/braind-p6-XXXXXX)"
BH="$SCRATCH/home"; EV="$SCRATCH/evidence"; WORK="$SCRATCH/work"
mkdir -p "$BH/models" "$EV" "$WORK" "$SCRATCH/xdg-config/muse" "$SCRATCH/xdg-data" "$SCRATCH/hooks"
TL="$EV/timeline.txt"
stamp() { echo "$(date -Is) $*" | tee -a "$TL"; }
DAEMON_PID=""
cleanup() {
  [ -n "$DAEMON_PID" ] && kill "$DAEMON_PID" 2>/dev/null || true
  if [ "$CLEAN" = 1 ]; then rm -rf "$SCRATCH"; else echo "proof: scratch kept at $SCRATCH"; fi
}
trap cleanup EXIT

read -r DPORT GPORT < <(python3 -c "
import socket
s=[]
for _ in range(2):
    x=socket.socket(); x.bind(('127.0.0.1',0)); s.append(x.getsockname()[1])
print(s[0], s[1])")
cat > "$BH/config.toml" <<TOML
[daemon]
bind = "127.0.0.1"
port = $DPORT
[grpc]
bind = "127.0.0.1"
port = $GPORT
[model]
device = "cpu"
TOML
cp -a --reflink=auto "$MODELS/." "$BH/models/"
stamp "scratch home $BH (daemon port $DPORT, grpc $GPORT); starting daemon: $BRAIND_BIN"
BRAIND_HOME="$BH" "$BRAIND_BIN" serve > "$EV/daemon.log" 2>&1 &
DAEMON_PID=$!
for i in $(seq 1 90); do
  curl -fsS -o /dev/null "http://127.0.0.1:$DPORT/healthz" 2>/dev/null && break
  kill -0 "$DAEMON_PID" 2>/dev/null || { echo "proof: daemon died; see $EV/daemon.log" >&2; exit 1; }
  sleep 2
done
curl -fsS -o /dev/null "http://127.0.0.1:$DPORT/healthz" || { echo "proof: daemon never healthy" >&2; exit 1; }
stamp "daemon healthy"

# Scratch seam-pointer hook: SEAM_POINTER_TEXT byte-verbatim from source.
python3 - "$REPO/crates/braind/src/bus.rs" "$SCRATCH/hooks/seam-pointer.sh" <<'PY'
import json, re, sys
src = open(sys.argv[1]).read()
m = re.search(r'pub const SEAM_POINTER_TEXT: &str = "((?:[^"\\]|\\.)*)";', src)
assert m, "SEAM_POINTER_TEXT not found"
text = json.loads(f'"{m.group(1)}"')
out = {"hookSpecificOutput": {"hookEventName": "SessionStart", "additionalContext": text}}
with open(sys.argv[2], "w") as f:
    f.write("#!/bin/bash\n# scratch P6 seam pointer (P1 SEAM_POINTER_TEXT verbatim; P2 pending)\n")
    f.write("cat >/dev/null 2>&1 || true\n")
    f.write(f"cat <<'JSON'\n{json.dumps(out)}\nJSON\n")
PY
chmod +x "$SCRATCH/hooks/seam-pointer.sh"
cp ~/.config/muse/auth.json "$SCRATCH/xdg-config/muse/auth.json"; chmod 600 "$SCRATCH/xdg-config/muse/auth.json"

settings() { # $1=persona("" for asker) $2=subscribe(""|"p6room")
python3 - "$SCRATCH/xdg-config/muse/settings.json" "$BRAIND_BIN" "$BH" "$REPO" "$SCRATCH" "$1" "$2" <<'PY'
import json, os, sys
path, braind, bh, repo, scratch, persona, sub = sys.argv[1:8]
model = os.environ.get("P6_MODEL")
if not model:
    try: model = json.load(open(os.path.expanduser("~/.config/muse/settings.json"))).get("model")
    except Exception: model = None
args = ["shim", "--harness", "muse"]
if persona: args += ["--persona", persona]
if sub: args += ["--subscribe", sub]
doc = {
  "schema_version": 1, "provider": "meta",
  **({"model": model} if model else {}),
  "mcpServers": {"brains": {"command": braind, "args": args, "env": {"BRAIND_HOME": bh}}},
  "hooks": {"SessionStart": [{"hooks": [
      {"type": "command", "command": f"{repo}/clients/muse/hooks/scripts/braind-session-start.sh"},
      {"type": "command", "command": f"{scratch}/hooks/seam-pointer.sh"}]}]},
}
json.dump(doc, open(path, "w"), indent=1)
PY
}

run_muse() { # $1=phase $2=prompt
  stamp "phase $1: muse exec starts"
  ( cd "$WORK" && XDG_CONFIG_HOME="$SCRATCH/xdg-config" XDG_DATA_HOME="$SCRATCH/xdg-data" \
      "$MUSE_BIN" exec --json --workspace "$WORK" --yolo --no-foreign-personal-context \
      --disable-web-tools --prompt-file "$EV/$1.prompt.txt" \
      > "$EV/$1.jsonl" 2> "$EV/$1.stderr.txt" ) \
    || { echo "proof: phase $1 muse exec failed; see $EV/$1.stderr.txt" >&2; return 1; }
  stamp "phase $1: muse exec ended"
}

cat > "$EV/phaseA.prompt.txt" <<'PROMPT'
P6 proof, asker phase. Use ONLY the mcp__brains tools; make exactly these two calls in order, then stop.
1. attach with brains=["p6room"], create=true, write="p6room", description="P6 owner inbox proof room", agent={"harness":"muse","subscriptions":["p6room"]}
2. bus with op="publish", brain="p6room", class="owner_question", recipient_agent_id="owner", body="P6 proof question: should we ship on Friday? Reply yes or no with one clause."
Then reply with ONLY the exact "ref" string the publish returned (nothing else) and end. Do not call inbox, digest, or ack: the owner will pull this question in a later session; nobody is notified.
PROMPT
settings "" "p6room"; run_muse phaseA
stamp "idle gap: sleeping ${IDLE}s with no session running (pull-only; the question just waits)"
sleep "$IDLE"

cat > "$EV/phaseB.prompt.txt" <<'PROMPT'
P6 proof, owner phase. You are the owner-labeled pull session. Use ONLY the mcp__brains tools and do these steps IN ORDER, reporting each step's outcome in your final message. After every tool call, notice whether the tool result carries extra text beginning "braind-digest:" after the JSON result; in your final message quote the FIRST such digest text you saw verbatim and say which step's reply carried it (or write NO-DIGEST-SEEN if none did).
1. attach with brains=["p6room"], agent={"harness":"muse","persona":"owner"}
2. bus with op="inbox" — find the owner_question item; note its event_id, from, state and preview.
3. bus with op="read_ack", event_ids=[that event_id]
4. bus with op="digest" — report the token AFTER-READACK-STILL-LISTED=yes when the digest still names that event_id, or that token with =no when it does not.
5. bus with op="publish", brain="p6room", class="owner_question", reply_to=<that event_id>, body="Owner answer: yes, ship on Friday if the smoke suite is green."
6. bus with op="ack", event_ids=[the question event_id]
7. bus with op="digest" — report the token AFTER-ACK-STILL-LISTED=no when the question event_id is gone from the digest, or that token with =yes when it is still listed.
8. bus with op="pin", brain="p6room", event_id=<the question event_id>, title="P6 decision ship on Friday", body="Owner decision on the P6 proof question: yes, ship on Friday if the smoke suite is green."
9. think with query="ship on Friday smoke suite", brains=["p6room"] — report the pinned decision's record ref and title if found.
Final message: one line per step (1-9) with the refs/ids verbatim, plus the first-digest quote.
PROMPT
settings "owner" ""; run_muse phaseB
stamp "idle gap: sleeping ${IDLE}s before the asker returns"
sleep "$IDLE"

cat > "$EV/phaseC.prompt.txt" <<'PROMPT'
P6 proof, asker-return phase. Use ONLY the mcp__brains tools; do these steps in order and report each verbatim.
1. attach with brains=["p6room"], agent={"harness":"muse","subscriptions":["p6room"]}
2. bus with op="inbox" — find the item whose preview contains "Owner answer"; report its event_id, class, state and preview verbatim (or NO-ANSWER-IN-INBOX).
3. bus with op="ack", event_ids=[that event_id] (only if found).
Also quote verbatim any "braind-digest:" text any tool result carried, naming the step, or write NO-DIGEST-SEEN. Nobody pushed this answer to you; it waited durably until this pull.
PROMPT
settings "" "p6room"; run_muse phaseC

# Session transcripts = the harness's own logs under scratch data.
for d in "$SCRATCH"/xdg-data/muse/sessions/*/*/*/*/; do
  [ -f "$d/session.jsonl" ] && cp "$d/session.jsonl" "$EV/session-$(basename "$d").jsonl"
done

python3 - "$EV" <<'PY'
import glob, json, os, re, sys
ev = sys.argv[1]
fails = []
def step(name, cond, detail=""):
    print(f"{'  ok ' if cond else ' FAIL'} {name}" + (f" — {detail}" if detail else ""))
    if not cond: fails.append(name)
def strings(pat):
    """Every string value in every JSONL doc, unescaped — digests ride
    inside JSON strings, so raw-line greps would miss across \\n."""
    out = []
    def walk(v):
        if isinstance(v, str): out.append(v)
        elif isinstance(v, list):
            for x in v: walk(x)
        elif isinstance(v, dict):
            for x in v.values(): walk(x)
    for f in sorted(glob.glob(os.path.join(ev, pat))):
        for line in open(f, errors="replace"):
            line = line.strip()
            if not line: continue
            try: walk(json.loads(line))
            except Exception: out.append(line)
    return out
A, B, C, S = strings("phaseA.jsonl"), strings("phaseB.jsonl"), strings("phaseC.jsonl"), strings("session-*.jsonl")
a, b, c, s = "\n".join(A), "\n".join(B), "\n".join(C), "\n".join(S)
m = re.search(r"p6room:events:([0-9A-HJKMNP-TV-Z]{26})", a)
qid = m.group(1) if m else None
step("A publish returned event ref", bool(qid), qid or "no ref in phaseA transcript")
step("B session context-presented the seam pointer", "queued durably" in s and "no delivery-time bound" in s)
step("B transcript names the question event", bool(qid) and qid in b)
digests = [t for t in B + S if t.startswith("braind-digest:") or "\nbraind-digest:" in t]
step("B envelope digest (content[1]) named the question",
     bool(qid) and any(qid in d and "owner_question" in d for d in digests),
     (digests[0][:200] if digests else "no digest text found"))
# Read-vs-ack from the tool RESULTS themselves (not the model's
# tokens, and the prompt text must never satisfy these): a digest
# pull whose items carry state=read yet still list the question,
# then — after an ack result naming the question — an empty digest.
def is_digest_pull(s):
    return s.startswith('{"counts":')
read_listed = [i for i, s in enumerate(B) if is_digest_pull(s) and qid and qid in s and '"state":"read"' in s]
ack_at = [i for i, s in enumerate(B) if s.startswith('{"acked":') and qid and qid in s]
empty_after = [i for i, s in enumerate(B) if is_digest_pull(s) and '"counts":{}' in s and ack_at and i > ack_at[0]]
step("read_ack keeps it in digest (state=read, still listed)", bool(read_listed))
step("ack drops it from digest (empty pull after ack)", bool(empty_after))
dm = re.search(r"p6room:(?!events:)([0-9A-HJKMNP-TV-Z]{26})", b)
step("pin produced a think-found decision ref", bool(dm), dm.group(0) if dm else "")
# Phase C from the tool RESULTS too: the answer must come back in an
# inbox result (not merely in model tokens or a digest preview), and an
# ack result must name that answer's event_id. A refused ack (e.g. the
# "non-contiguous ack" the 2026-12-02 run hit) is a FAIL, not a pass.
def result_json(s, key):
    """The JSON object a tool result leads with (an envelope digest may
    follow on later lines), when it is keyed `key`; else None."""
    head = s.split("\n", 1)[0]
    if not head.startswith('{"%s":' % key): return None
    try: return json.loads(head)
    except Exception: return None
answers = [it for s in C for doc in [result_json(s, "items")] if doc
           for it in doc.get("items", []) if str(it.get("preview", "")).startswith("Owner answer:")]
aid = answers[0].get("event_id") if answers else None
step("C inbox result carried the owner answer", bool(aid) and aid != qid,
     f"event_id={aid} state={answers[0].get('state')}" if answers else "no inbox item previewing 'Owner answer:'")
acked = [doc for s in C for doc in [result_json(s, "acked")] if doc and aid and aid in doc.get("acked", [])]
refused = [s.split("\n", 1)[0] for s in C if s.startswith("tool failed:") and aid and aid in s]
step("C ack result acknowledged the answer", bool(acked),
     str(acked[0]) if acked else (refused[0][:200] if refused else "no ack result naming the answer"))
with open(os.path.join(ev, "SUMMARY.txt"), "w") as f:
    f.write(f"question_event_id={qid}\ndecision_ref={dm.group(0) if dm else None}\n")
    for d in digests[:2]: f.write(f"\n[digest]\n{d[:1500]}\n")
    for label, txt, needle in [("B", b, "AFTER-READACK"), ("B", b, "AFTER-ACK"), ("C", c, "Owner answer")]:
        for line in txt.splitlines():
            if needle in line: f.write(f"\n[{label}] {line[:1500]}\n"); break
print(f"=== owner-inbox proof: {'PASS' if not fails else 'FAIL: ' + ', '.join(fails)} ===")
sys.exit(1 if fails else 0)
PY
