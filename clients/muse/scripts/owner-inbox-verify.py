#!/usr/bin/env python3
"""Verifier for owner-inbox-proof.sh (P6, plan/braind-next item 49).

Usage: owner-inbox-verify.py EVIDENCE_DIR

EVIDENCE_DIR holds the `muse exec --json` streams phaseA/B/C.jsonl and
the harness session logs session-*.jsonl. Exit 0 = PASS, 1 = FAIL.

Every check about what a TOOL returned reads only the harness's real
tool-result records (record_type=event, payload_type=tool.result,
payload.kind=tool_result). Assistant text, streamed output deltas,
task-lifecycle echoes and the prompt can never satisfy those checks, so
a model that merely quotes `{"acked":...}` does not pass. Only the
context-presented pointer check reads the session logs as plain text,
because the SessionStart hook context is not a tool result.

Only results of the brains MCP server count: inbox, ack, pull, publish and
pin evidence must come from the `mcp__brains__bus` tool (the pinned
decision must also be found by a successful `mcp__brains__think` result) (BUS_TOOL), and the
envelope digest from any `mcp__brains__*` tool. A shell or other tool that
prints matching JSON is not proof. The question id is taken only from a
bus PUBLISH result (a result that leads with {"ref": "<brain>:events:<id>"}),
never from attach replies (registration emits a presence event whose ref
can appear there), and when several publish results exist, the one the
bus reports as an owner_question wins.

Phase C must end with a SUCCESSFUL ack whose event_ids include the owner
answer. The bus cursor is contiguous: when the inbox page handed to the
asker also lists earlier unacked events (the question itself, in this
proof), acking the answer alone is refused ("non-contiguous ack"), so the
proof prompt acks the whole page and this check accepts any successful
ack that includes the answer.
"""
import glob
import json
import os
import re
import sys

ULID = r"[0-9A-HJKMNP-TV-Z]{26}"
BUS_TOOL = "mcp__brains__bus"
THINK_TOOL = "mcp__brains__think"
BRAINS_PREFIX = "mcp__brains__"


def records(path):
    for line in open(path, errors="replace"):
        line = line.strip()
        if not line:
            continue
        try:
            yield json.loads(line)
        except ValueError:
            continue


def tool_results(ev, name):
    """[(tool_name, outcome, text)] for the real tool-result records of
    one exec stream, in order."""
    out = []
    path = os.path.join(ev, name)
    if not os.path.exists(path):
        return out
    for d in records(path):
        p = d.get("payload") if isinstance(d, dict) else None
        if not (isinstance(p, dict) and d.get("record_type") == "event"
                and d.get("payload_type") == "tool.result" and p.get("kind") == "tool_result"
                and isinstance(p.get("text"), str)):
            continue
        facts = p.get("correlation_facts") or {}
        out.append((facts.get("tool_name"), facts.get("outcome"), p["text"]))
    return out


def strings(ev, pat):
    """Every string value in the matching JSONL docs, unescaped. Used only
    for the hook-context check and the human-readable SUMMARY."""
    out = []

    def walk(v):
        if isinstance(v, str):
            out.append(v)
        elif isinstance(v, list):
            for x in v:
                walk(x)
        elif isinstance(v, dict):
            for x in v.values():
                walk(x)

    for f in sorted(glob.glob(os.path.join(ev, pat))):
        for d in records(f):
            walk(d)
    return out


def result_json(text, key):
    """The JSON object a tool result leads with (an envelope digest may
    follow on later lines), when it is keyed `key`; else None."""
    head = text.split("\n", 1)[0]
    if not head.startswith('{"%s":' % key):
        return None
    try:
        return json.loads(head)
    except ValueError:
        return None


def main(ev):
    fails = []

    def step(name, cond, detail=""):
        print(f"{'  ok ' if cond else ' FAIL'} {name}" + (f" — {detail}" if detail else ""))
        if not cond:
            fails.append(name)

    def ok_texts(rs, prefix=False, think=False):
        """Successful result texts from the bus tool (or any brains tool, or think)."""
        want = THINK_TOOL if think else BUS_TOOL
        return [t for n, o, t in rs if o != "failure"
                and isinstance(n, str) and (n.startswith(BRAINS_PREFIX) if prefix else n == want)]

    A_all, B_all = tool_results(ev, "phaseA.jsonl"), tool_results(ev, "phaseB.jsonl")
    RA, RB, RB_brains = ok_texts(A_all), ok_texts(B_all), ok_texts(B_all, prefix=True)
    RC_all = [r for r in tool_results(ev, "phaseC.jsonl") if r[0] == BUS_TOOL]
    RC = [t for _, o, t in RC_all if o != "failure"]
    s = "\n".join(strings(ev, "session-*.jsonl"))

    # Publish results lead with {"ref": "<brain>:events:<id>"}; collect those, then
    # prefer the id the bus reports as an owner_question (digest line or inbox item).
    published = [m.group(1) for t in RA for doc in [result_json(t, "ref")] if doc
                 for m in [re.fullmatch(r"[^:\s]+:events:(%s)" % ULID, str(doc.get("ref", "")))] if m]
    seen = "\n".join(RA + RB_brains + [t for _, o, t in RC_all if o != "failure"])
    owner_q = set(re.findall(r"owner_question[^\n]*?event_id=(%s)" % ULID, seen))
    for t in RB + [t for _, o, t in RC_all if o != "failure"]:
        for doc in [result_json(t, "items")] + [result_json(t, "events")]:
            for it in (doc or {}).get("items", []) + (doc or {}).get("events", []):
                if it.get("class") == "owner_question" and re.fullmatch(ULID, str(it.get("event_id", ""))):
                    owner_q.add(it["event_id"])
    classed = [q for q in published if q in owner_q]
    qid = classed[0] if classed else (published[0] if len(published) == 1 else None)
    step("A publish result returned an event ref", bool(qid),
         qid or "no owner_question publish ref in any phaseA bus result")
    step("B session context-presented the seam pointer", "queued durably" in s and "no delivery-time bound" in s)
    step("B tool results name the question event", bool(qid) and any(qid in t for t in RB))
    digests = [t for t in RB_brains if t.startswith("braind-digest:") or "\nbraind-digest:" in t]
    step("B envelope digest (content[1]) named the question",
         bool(qid) and any(qid in d and "owner_question" in d for d in digests),
         (digests[0][:200] if digests else "no digest text in any phaseB tool result"))

    def is_digest_pull(t):
        return t.startswith('{"counts":')

    read_listed = [i for i, t in enumerate(RB) if is_digest_pull(t) and qid and qid in t and '"state":"read"' in t]
    ack_at = [i for i, t in enumerate(RB) if (result_json(t, "acked") or {}).get("acked") and qid and qid in result_json(t, "acked")["acked"]]
    empty_after = [i for i, t in enumerate(RB) if is_digest_pull(t) and '"counts":{}' in t and ack_at and i > ack_at[0]]
    step("read_ack keeps it in digest (state=read, still listed)", bool(read_listed))
    step("ack drops it from digest (empty pull after ack)", bool(empty_after))
    dm = re.search(r"p6room:(?!events:)(%s)" % ULID, "\n".join(RB))
    # The decision ref comes from the bus pin result; it must also be discoverable:
    # a successful mcp__brains__think result has to carry that same ref.
    RT = ok_texts(B_all, think=True)
    found = bool(dm) and any(dm.group(0) in t for t in RT)
    step("pin produced a think-found decision ref", found,
         dm.group(0) if found else (f"{dm.group(0)} not in any phaseB think result" if dm else "no pin decision ref in any phaseB bus result"))

    answers = [it for t in RC for doc in [result_json(t, "items")] if doc
               for it in doc.get("items", []) if str(it.get("preview", "")).startswith("Owner answer:")]
    aid = answers[0].get("event_id") if answers else None
    step("C inbox result carried the owner answer", bool(aid) and aid != qid,
         f"event_id={aid} state={answers[0].get('state')}" if answers else "no inbox tool result previewing 'Owner answer:'")
    acked = [doc["acked"] for t in RC for doc in [result_json(t, "acked")]
             if doc and aid and aid in doc.get("acked", [])]
    refused = [t.split("\n", 1)[0] for _, o, t in RC_all
               if (o == "failure" or t.startswith("tool failed:")) and aid and aid in t]
    step("C ack result acknowledged the answer (page ack)", bool(acked),
         f"acked={acked[0]}" if acked else (refused[0][:200] if refused else "no successful ack result naming the answer"))

    b_text, c_text = "\n".join(strings(ev, "phaseB.jsonl")), "\n".join(strings(ev, "phaseC.jsonl"))
    with open(os.path.join(ev, "SUMMARY.txt"), "w") as f:
        f.write(f"question_event_id={qid}\nanswer_event_id={aid}\ndecision_ref={dm.group(0) if dm else None}\n")
        for d in digests[:2]:
            f.write(f"\n[digest]\n{d[:1500]}\n")
        for label, txt, needle in [("B", b_text, "AFTER-READACK"), ("B", b_text, "AFTER-ACK"), ("C", c_text, "Owner answer")]:
            for line in txt.splitlines():
                if needle in line:
                    f.write(f"\n[{label}] {line[:1500]}\n")
                    break
    print(f"=== owner-inbox proof: {'PASS' if not fails else 'FAIL: ' + ', '.join(fails)} ===")
    return 1 if fails else 0


if __name__ == "__main__":
    if len(sys.argv) != 2 or not os.path.isdir(sys.argv[1]):
        print("usage: owner-inbox-verify.py EVIDENCE_DIR", file=sys.stderr)
        sys.exit(2)
    sys.exit(main(sys.argv[1]))
