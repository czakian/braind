#!/usr/bin/env bash
# test_owner_inbox_verify.sh — regression cases for owner-inbox-verify.py
# (the P6 owner-inbox proof verifier) on small synthetic `muse exec
# --json` streams. No daemon, no muse: fixtures are generated in a temp
# dir and removed on exit.
#
#   page-ack      phase C acks the whole inbox page in a real tool.result -> PASS
#   refused-ack   phase C acks only the answer, refused non-contiguous  -> FAIL
#   text-only-C   phase C inbox/ack JSON appears only in assistant text -> FAIL
#   text-only-B   phase B ack/digest JSON appears only in assistant text -> FAIL
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
VERIFY="$HERE/owner-inbox-verify.py"
TMP="$(mktemp -d)"; trap 'rm -rf "$TMP"' EXIT
PASS=0 FAIL=0
ok()  { printf '  ok  %s\n' "$*"; PASS=$((PASS + 1)); }
bad() { printf ' FAIL %s\n' "$*" >&2; FAIL=$((FAIL + 1)); }

make_case() { # $1=dir $2=variant
python3 - "$1" "$2" <<'PY'
import json, os, sys
dumps = lambda v: json.dumps(v, separators=(",", ":"))  # daemon results are compact JSON
d, variant = sys.argv[1], sys.argv[2]
os.makedirs(d)
Q, A, DEC = "01M8WJ4F294ZYE90GVQRGTP2JQ", "01M8WJ5VA8DXSPZQ9JM0VZS69M", "01M8WJ627CCMHP08DY431R6CQX"
def result(text, outcome="success", tool="mcp__brains__bus"):
    return {"record_type": "event", "payload_type": "tool.result",
            "payload": {"kind": "tool_result", "text": text,
                        "correlation_facts": {"outcome": outcome, "tool_name": tool}}}
def said(text):  # assistant output only: never a tool result
    return [{"record_type": "status", "payload_type": "run.output.delta", "payload": {"delta": text}},
            {"record_type": "event", "payload_type": "run.terminal.completed", "payload": {"text": text}}]
def write(name, recs):
    with open(os.path.join(d, name), "w") as f:
        for r in recs: f.write(json.dumps(r) + "\n")
digest = f'\nbraind-digest: 1 unacked (owner_question=1)\n- owner_question tag=p6room event_id={Q} ref=p6room:events:{Q}'
write("phaseA.jsonl", [result(dumps({"ref": f"p6room:events:{Q}"}))])
write("session-x.jsonl", [{"payload": {"context": "braind bus: events may be queued durably …, with no delivery-time bound."}}])
b_results = [
    dumps({"agent": {"persona": "owner"}, "attached": ["p6room"]}) + digest,
    dumps({"counts": {"owner_question": 1}, "items": [{"event_id": Q, "state": "read"}]}),
    dumps({"acked": [Q]}),
    dumps({"counts": {}, "items": []}),
    dumps({"ref": f"p6room:{DEC}"}),
]
if variant == "text-only-B":
    write("phaseB.jsonl", [r for t in b_results for r in said(t)])
else:
    write("phaseB.jsonl", [result(t) for t in b_results])
inbox = dumps({"items": [
    {"event_id": Q, "class": "owner_question", "preview": "P6 proof question", "state": "unread"},
    {"event_id": A, "class": "owner_question", "preview": "Owner answer: yes, ship on Friday", "state": "unread"}]})
page_ack = dumps({"acked": [Q, A]})
refused = 'tool failed: {"error":"non-contiguous ack at event_id: %s"}' % A
if variant == "text-only-C":
    c = said(f"Step 2 inbox:\n{inbox}\nStep 3 ack:\n{page_ack}")
elif variant == "refused-ack":
    c = [result(inbox), result(refused, outcome="failure")]
else:
    c = [result(inbox), result(page_ack)]
write("phaseC.jsonl", c)
PY
}

expect() { # $1=variant $2=want-exit $3=needle-in-output
  local dir="$TMP/$1" out rc
  make_case "$dir" "$1"
  set +e; out="$(python3 -I "$VERIFY" "$dir" 2>&1)"; rc=$?; set -e
  if [[ "$rc" == "$2" && "$out" == *"$3"* ]]; then ok "$1 (exit $rc)"
  else bad "$1: want exit $2 and '$3', got exit $rc:"; printf '%s\n' "$out" >&2; fi
}

expect page-ack    0 "=== owner-inbox proof: PASS ==="
expect refused-ack 1 "FAIL C ack result acknowledged the answer (page ack) — tool failed"
expect text-only-C 1 "FAIL C inbox result carried the owner answer"
expect text-only-B 1 "FAIL ack drops it from digest"

echo "=== $PASS passed, $FAIL failed ==="
[[ "$FAIL" == 0 ]]
