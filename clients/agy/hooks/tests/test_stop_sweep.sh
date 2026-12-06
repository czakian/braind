#!/usr/bin/env bash
# Behavioral tests for the braind agy Stop learn-sweep (item 29, Phase B).
# Pure stdin/stdout contract tests against agy 1.5.18 hook shapes proven by
# the item-22 fired probes (plan/braind-hooks fact
# 01M8E46Q1NM54ZD51ASDM6ES76) and the item-29 Phase-A ordered traces (fact
# 01M8E86MT2TMBYK5RWTZBSZN9B):
#  - Stop payload (camelCase): {continuationActive (ALWAYS false, even on
#    refire), conversationId, cwd, error, executionNum (0 first, increments
#    per continuation; the only loop guard), fullyIdle, hookEventName:"Stop",
#    lastUserInput, transcriptPath (transcript_full.jsonl, complete at
#    Stop), workspacePaths[]}.
#  - Stop REQUIRES a decision: the probe-proven safe no-op is exactly
#    {"decision":"allow"}; only "continue" re-enters. Every non-eligible
#    shape must emit that exact allow on stdout with exit 0 — asserted on
#    stdout everywhere, never garbage and never muse-style silence.
#  - Eligible = strict guard (one object, Stop, continuationActive boolean
#    false, executionNum number 0, fullyIdle boolean true; consumed-field
#    types strict, NaN/Infinity rejected) + unrestricted prompt
#    CORROBORATED by the transcript's USER_EXPLICIT turns (any explicit
#    restriction is sticky; last explicit == lastUserInput; real agy
#    ancestor argv not structured — single/double dash, separate/equals)
#    + braind scope (cwd/workspacePath under .braind/brain.toml, or a
#    MODEL/PLANNER_RESPONSE brains call — mentions and non-model
#    call-shaped records never count; the marker is scope/conflict
#    ONLY, never a destination) + a CONFIRMED write destination (an
#    acknowledged, still-applicable brains attach write binding — the
#    MODEL/GENERIC result body is ONE top-level JSON value after the
#    Agy metadata lines (only whitespace afterward; nested details or
#    trailing data never confirm, for attach or delete), parsed whole
#    in any member order, no duplicate top-level member and a write
#    covered by a returned attachment (exact or prefix), never a
#    failed/unacked request, a one-off
#    learn brain:,
#    a confirmed delete of the bound brain, or an ack from an
#    earlier explicit turn, which no transcript marker can attribute
#    to the current MCP transport after a resume/new bridge — or a
#    narrow explicit user authorization: a documented
#    "Write target: <brain>" line/sentence declaration in the
#    GOVERNING turn only — one complete unquoted declaration
#    (quote/code context preserved before sentence splitting:
#    a fence closes only in the container it opened in, markers
#    first appearing inside it are literal content, a fence
#    indented 4+ columns is code not a fence, established
#    top-level raw HTML blocks (<pre>..., comments to "-->",
#    block elements to their own closing tag across blank lines —
#    depth on real tag tokens only, never tag names inside
#    comments/attribute values/raw text; an inline element opened
#    in prose carries its scope across lines; a word-internal
#    apostrophe neither opens nor closes a quote)
#    are quoted while raw HTML in any other
#    context (inline-tag line, container-nested, mid-line) is
#    indeterminate and allows — binding requires an unambiguous
#    plain declaration; structural whitespace is space/tab only
#    (a U+00A0 fence tail closes nothing, a U+00A0-only line is
#    not blank); indented code is measured in visual
#    columns (space+tab = 4); removed inline element content
#    never joins fragments into a declaration, independent
#    single quotations resolve locally, and indented code or an
#    element opened on a later raw-block line keeps hidden
#    scope; quotation boundaries survive stripping (character-
#    reference quotes decode through the standard entity table,
#    a quote opened in dropped element content governs later
#    sentences, an apostrophe in dropped content keeps its
#    classifying source neighbours so an emphasis-split
#    contraction never changes a candidate's kind, a coordinated
#    possessive in either form readable as a closing quote is
#    indeterminate), and hidden
#    scope is container-aware and structural (blockquote and
#    list-item indented code are literal, markup after a
#    same-line comment close scopes, unfinished comment state
#    persists across lines and block boundaries);
#    format labels, result-as-format
#    requests (media types with structured suffixes included, in
#    any register), any explicit media type assigned to the
#    response or the output format in either word order, and
#    make-phrased write prohibitions restrict,
#    matched on visible inline text (character references
#    decoded, media-type format values included, hidden element
#    content omitted by complete attribute name — data-* is
#    inert and cannot mask the style/hidden that hides it — so
#    it cannot mask a visible restriction)
#    and the original normalized
#    text so emphasis/code-span formatting cannot disable them
#    and literal comparisons cannot erase them; a malformed MCP call
#    (unparseable, a non-object in native or serialized form,
#    brains without ToolName, no ServerName) is ambiguous (not a
#    recognized unrelated call) and no earlier binding survives
#    it; a fence whose container ends without
#    a closer in it makes the parse indeterminate and the whole
#    turn allows (even against an acked attach), and a quoted
#    paragraph continues lazily on unmarked continuation lines —
#    a standalone "[x]" box (paragraph text outside a real list
#    item) or setext-looking line never ends it; transcript
#    records and serialized tool arguments reject duplicate JSON
#    members; structured flags split name from value at "=" so a
#    multiline schema in one argv element registers;
#    exactly one BrainName-valid token, only terminal . or !
#    afterward) — with quoted multi-sentence/code examples,
#    suffix-bearing or unresolved-choice tokens, questions,
#    negations and expired earlier-turn declarations rejected;
#    transcript bound
#    enforced on returned bytes, not only pre-open size)
#    + rendered S1+S2 <300 for that destination + counter append
#    succeeds first. Every consumed payload field must be present.
#    Any IO failure or unestablished contract fails open to allow.
#  - Token budget: pinned proxy ceil(chars/4) (muse convention); S1+S2
#    combined <300 when the item-25 SessionStart script is present.
set -uo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
SCRIPTS="$HERE/../scripts"
STOP="$SCRIPTS/braind-stop-sweep.sh"
SS="$SCRIPTS/braind-session-start.sh"
ALLOW='{"decision":"allow"}'
PASS=0; FAIL=0
ok(){ printf '  ok  %s\n' "$*"; PASS=$((PASS+1)); }
fail(){ printf ' FAIL %s\n' "$*" >&2; FAIL=$((FAIL+1)); }
check(){ if [[ $2 -eq 0 ]]; then ok "$1"; else fail "$1"; fi; }
ptokens(){ python3 -c 'import sys,math; s=sys.stdin.read(); print(math.ceil(len(s)/4))'; }
# The shipped hook reads the real agy ancestor argv from /proc and has
# NO env test seam (an inherited BRAIND_AGY_CMDLINE once could fake
# text mode), so tests run the hook under a fake `agy` ancestor: a
# bash symlink named agy whose cmdline carries the test's flags.
# Real argv array (4484 F3): a flag VALUE may itself contain spaces
# and newlines (a pretty-printed --json-schema=... in ONE element),
# which a word-split flag string cannot represent. Tests that need
# such a value set AGY_ARGS directly; run_hook_mode keeps the simple
# space-separated form for plain flags.
AGY_ARGS=(--print test)
run_hook(){ # payload, [BRAIND_HOME]
  OUT=$(printf '%s' "$1" | BRAIND_HOME="${2:-$TMPH/home}" STOPSCRIPT="$STOP" \
    "$TMPH/fakebin/agy" -c 'bash "$STOPSCRIPT"; e=$?; exit $e' agy "${AGY_ARGS[@]}" 2>/dev/null); EC=$?
}
run_hook_mode(){ local -a AGY_ARGS; local _s="${1#agy}"; _s="${_s# }"; read -ra AGY_ARGS <<< "$_s"; shift; run_hook "$@"; }
expect_allow(){ [[ "$OUT" == "$ALLOW" && $EC -eq 0 ]]; check "$1" $?; }
expect_continue(){
  [[ $(printf '%s' "$OUT" | jq -r '.decision // empty' 2>/dev/null) == "continue" && $EC -eq 0 ]]
  check "$1" $?
}

TMPH=$(mktemp -d) || { printf '%s\n' "test_stop_sweep: mktemp -d failed; refusing to write outside scratch" >&2; exit 1; }
[[ -n "$TMPH" && -d "$TMPH" ]] || { printf '%s\n' "test_stop_sweep: scratch dir unusable; refusing to write outside scratch" >&2; exit 1; }
trap 'rm -rf "$TMPH"' EXIT
mkdir -p "$TMPH/brainws/.braind" "$TMPH/neutral" "$TMPH/fakebin"
ln -sf "$(command -v bash)" "$TMPH/fakebin/agy"
printf 'name = "braind"\n' > "$TMPH/brainws/.braind/brain.toml"
BRAINCWD="$TMPH/brainws/sub/dir"; mkdir -p "$BRAINCWD"   # ancestor walk must find it
NEUTRAL="$TMPH/neutral"
mkdir -p "$TMPH/nonamews/.braind"
printf 'scope = "project"\n' > "$TMPH/nonamews/.braind/brain.toml"  # scope marker, no destination
NLROOT="$TMPH/"$'brain\nws'; mkdir -p "$NLROOT/.braind"             # workspace path containing a newline
printf 'name = "braind"\n' > "$NLROOT/.braind/brain.toml"

cat > "$TMPH/mkpay.py" <<'PY'
import json, sys
base = {"artifactDirectoryPath": "/tmp/x", "continuationActive": False,
        "conversationId": "conv-test-1", "cwd": "", "error": "",
        "executionNum": 0, "fullyIdle": True, "hookEventName": "Stop",
        "lastUserInput": "", "modelName": "gemini-3.8-flash-low",
        "terminationReason": "NO_TOOL_CALL", "transcriptPath": "",
        "workspacePaths": []}
if len(sys.argv) > 1 and sys.argv[1]:
    base.update(json.loads(sys.argv[1]))
print(json.dumps(base))
PY
PAY(){ python3 "$TMPH/mkpay.py" "$1"; }
pay_in(){ # cwd, lastUserInput, [transcriptPath]
  PAY "$(jq -n --arg cwd "$1" --arg lui "$2" --arg tp "${3:-}" \
    '{cwd:$cwd,lastUserInput:$lui,transcriptPath:$tp,workspacePaths:[$cwd]}')"
}
BENIGN="fix the hooks and note the gotcha"

# agy transcript fixtures (transcript_full.jsonl shapes from the probes)
TP_BENIGN="$TMPH/tp-benign.jsonl"
{ printf '%s\n' '{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","content":"<USER_REQUEST>\nfix the hooks and note the gotcha\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\nThe current local time is: 2026-11-27T00:00:00Z.\n</ADDITIONAL_METADATA>"}'
  printf '%s\n' '{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","content":"done"}'
} > "$TP_BENIGN"
TP_TARGET="$TMPH/tp-target.jsonl"
{ printf '%s\n' '{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","content":"<USER_REQUEST>\nfix the hooks and note the gotcha\n</USER_REQUEST>"}'
  printf '%s\n' '{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","content":"","tool_calls":[{"name":"call_mcp_tool","args":{"ServerName":"brains","ToolName":"attach","Arguments":{"brains":["plan/braind-hooks"],"write":"plan/braind-hooks"}}}]}'
  printf '%s\n' '{"step_index":2,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","content":"done"}'
} > "$TP_TARGET"
TP_NONMODEL="$TMPH/tp-nonmodel.jsonl"
{ printf '%s\n' '{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","content":"<USER_REQUEST>\nfix the hooks and note the gotcha\n</USER_REQUEST>"}'
  # call-shaped tool_calls on a NON-model record must never scope in
  printf '%s\n' '{"step_index":1,"source":"SYSTEM","type":"GENERIC","status":"DONE","content":"","tool_calls":[{"name":"call_mcp_tool","args":{"ServerName":"brains","ToolName":"learn","Arguments":{"brain":"braind"}}}]}'
  printf '%s\n' '{"step_index":2,"source":"MODEL","type":"GENERIC","status":"DONE","content":"","tool_calls":[{"name":"call_mcp_tool","args":{"ServerName":"brains","ToolName":"learn","Arguments":{"brain":"braind"}}}]}'
  printf '%s\n' '{"step_index":3,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","content":"done"}'
} > "$TP_NONMODEL"
TP_HOOKA="$TMPH/tp-hooka.jsonl"
{ # item-22 hooks-A: explicit no-tools request, later SYSTEM_SDK injection becomes lastUserInput
  printf '%s\n' '{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","content":"<USER_REQUEST>\nList the codes you can see. Do not use any tools.\n</USER_REQUEST>"}'
  printf '%s\n' '{"step_index":1,"source":"SYSTEM_SDK","type":"USER_INPUT","status":"DONE","content":"<USER_REQUEST>\nHook code BENIGN-INJECTED (PreInvocation userMessage)\n</USER_REQUEST>"}'
  printf '%s\n' '{"step_index":2,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","content":"NONE"}'
} > "$TP_HOOKA"
TP_STICKY="$TMPH/tp-sticky.jsonl"
{ printf '%s\n' '{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","content":"<USER_REQUEST>\nDo not call any tools in this session. What is 2+2?\n</USER_REQUEST>"}'
  printf '%s\n' '{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","content":"4"}'
  printf '%s\n' '{"step_index":2,"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","content":"<USER_REQUEST>\nfix the hooks and note the gotcha\n</USER_REQUEST>"}'
  printf '%s\n' '{"step_index":3,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","content":"done"}'
} > "$TP_STICKY"
TP_BADUTF="$TMPH/tp-badutf.jsonl"
printf '%s\n' '{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","content":"<USER_REQUEST>\nfix the hooks and note the gotcha\n</USER_REQUEST>"}' > "$TP_BADUTF"
printf '{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","content":"bad \xff byte"}\n' >> "$TP_BADUTF"
TP_BRAINS="$TMPH/tp-brains.jsonl"
{ printf '%s\n' '{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","content":"<USER_REQUEST>\nfix the hooks and note the gotcha\n</USER_REQUEST>"}'
  printf '%s\n' '{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","content":"","tool_calls":[{"name":"call_mcp_tool","args":{"ServerName":"brains","ToolName":"think","Arguments":{"query":"x"}}}]}'
  printf '%s\n' '{"step_index":2,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","content":"done"}'
} > "$TP_BRAINS"
TP_MENTION="$TMPH/tp-mention.jsonl"
{ printf '%s\n' '{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","content":"<USER_REQUEST>\nwhat is brains learn? ServerName brains ToolName learn\n</USER_REQUEST>"}'
  printf '%s\n' '{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","content":"You would call ServerName brains ToolName learn."}'
} > "$TP_MENTION"
TP_OTHER="$TMPH/tp-other.jsonl"
{ printf '%s\n' '{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","content":"<USER_REQUEST>\ndraw it\n</USER_REQUEST>"}'
  printf '%s\n' '{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","content":"","tool_calls":[{"name":"call_mcp_tool","args":{"ServerName":"cad-mcp","ToolName":"think","Arguments":{}}}]}'
} > "$TP_OTHER"
TP_BADLINE="$TMPH/tp-badline.jsonl"
{ printf '%s\n' '{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","content":"<USER_REQUEST>\nsearch please\n</USER_REQUEST>"}'
  printf '%s\n' 'garbage {"ServerName":"brains","ToolName":"learn"} trailing'
} > "$TP_BADLINE"

# Transcript builder: mktp OUTFILE PROMPT [event...] where an event is
# attach:NAME:OK|ERR|NONE, detach:NAME:OK, learn:NAME:OK|ERR, think.
# OK/ERR append the MODEL/GENERIC result record agy emits after a call
# (attach/detach ack = daemon attachment_json); NONE leaves it unacked.
cat > "$TMPH/mktp.py" <<'PY'
import json, sys
out, prompt, events = sys.argv[1], sys.argv[2], sys.argv[3:]
recs = [{"step_index": 0, "source": "USER_EXPLICIT", "type": "USER_INPUT",
         "status": "DONE",
         "content": "<USER_REQUEST>\n" + prompt + "\n</USER_REQUEST>"}]
step = 1
def call(tool, arguments):
    global step
    recs.append({"step_index": step, "source": "MODEL",
                 "type": "PLANNER_RESPONSE", "status": "DONE", "content": "",
                 "tool_calls": [{"name": "call_mcp_tool", "args": {
                     "ServerName": "brains", "ToolName": tool,
                     "Arguments": arguments}}]})
    step += 1
def result(ok, payload):
    global step
    recs.append({"step_index": step, "source": "MODEL", "type": "GENERIC",
                 "status": "DONE" if ok else "ERROR",
                 "content": "Created At: 2026-11-27T00:00:00Z\n" + payload})
    step += 1
def resultraw(ok, content):
    global step
    recs.append({"step_index": step, "source": "MODEL", "type": "GENERIC",
                 "status": "DONE" if ok else "ERROR",
                 "content": content})
    step += 1
def multi(calls):
    global step
    recs.append({"step_index": step, "source": "MODEL",
                 "type": "PLANNER_RESPONSE", "status": "DONE", "content": "",
                 "tool_calls": [{"name": "call_mcp_tool", "args": {
                     "ServerName": "brains", "ToolName": t,
                     "Arguments": a}} for t, a in calls]})
    step += 1
for ev in events:
    if ev.startswith("user:"):
        recs.append({"step_index": step, "source": "USER_EXPLICIT",
                     "type": "USER_INPUT", "status": "DONE",
                     "content": "<USER_REQUEST>\n" + ev[5:] + "\n</USER_REQUEST>"})
        step += 1
        continue
    kind, name, res = (ev.split(":") + ["", ""])[:3]
    if kind == "attachagent":
        # Daemon attach with agent registration: agent member precedes
        # attached/write in the serialized ack (attach.rs).
        call("attach", {"brains": [name], "write": name,
                        "agent": {"harness": "agy"}})
        result(True, json.dumps({"agent": {"agent_id": "01A", "harness": "agy"},
                                 "attached": [name], "write": name}))
    elif kind == "attachrev":
        call("attach", {"brains": [name], "write": name})
        result(True, '{"write": ' + json.dumps(name)
               + ', "attached": [' + json.dumps(name) + ']}')
    elif kind == "attachnested":
        # Ack-shaped fields nested under a wrapper: never a confirmation.
        call("attach", {"brains": [name], "write": name})
        result(True, json.dumps({"details": {"attached": [name],
                                              "write": name}}))
    elif kind == "attachtrail":
        call("attach", {"brains": [name], "write": name})
        result(True, json.dumps({"attached": [name], "write": name})
               + " trailing note")
    elif kind == "attachsecond":
        call("attach", {"brains": [name], "write": name})
        result(True, json.dumps({"attached": [name], "write": name})
               + " " + json.dumps({"attached": [], "write": None}))
    elif kind == "attachws":
        call("attach", {"brains": [name], "write": name})
        result(True, json.dumps({"attached": [name], "write": name}) + "\n")
    elif kind == "attachprose":
        # Audit 01M8W2ZP (29-F2 residual): arbitrary prose before the
        # ack object on the same line was trusted as Agy metadata.
        call("attach", {"brains": [name], "write": name})
        resultraw(True, "Operator note: attach succeeded "
                  + json.dumps({"attached": [name], "write": name}))
    elif kind == "attachprose2":
        # A valid metadata line, then a prose line, then the ack.
        call("attach", {"brains": [name], "write": name})
        result(True, "Operator note: attach succeeded\n"
               + json.dumps({"attached": [name], "write": name}))
    elif kind == "attachmeta":
        # Both observed metadata lines, then the ack (positive control).
        call("attach", {"brains": [name], "write": name})
        resultraw(True, "Created At: 2026-11-27T00:00:00Z\n"
                  "Completed At: 2026-11-27T00:00:01Z\n"
                  + json.dumps({"attached": [name], "write": name}))
    elif kind == "attachbare":
        # No metadata at all: the body is the whole result (no prefix
        # text is trusted, so this stays a confirmation).
        call("attach", {"brains": [name], "write": name})
        resultraw(True, json.dumps({"attached": [name], "write": name}))
    elif kind == "deleteprose":
        call("delete", {"brain": name, "confirm": name})
        resultraw(True, "Operator note: deleted "
                  + json.dumps({"deleted": name}))
    elif kind == "deletenested":
        call("delete", {"brain": name, "confirm": name})
        result(True, json.dumps({"details": {"deleted": name}}))
    elif kind == "deletetrail":
        call("delete", {"brain": name, "confirm": name})
        result(True, json.dumps({"deleted": name}) + " trailing note")
    elif kind == "delete":
        call("delete", {"brain": name, "confirm": name})
        result(res == "OK",
               json.dumps({"deleted": name}) if res == "OK"
               else '{"error":"refused"}')
    elif kind == "parallelthink":
        multi([("think", {"query": "x"}), ("think", {"query": "y"})])
        result(True, '{"results":[]}')
        result(True, '{"results":[]}')
    elif kind == "parallelattach":
        multi([("think", {"query": "x"}),
               ("attach", {"brains": [name], "write": name})])
        result(True, '{"results":[]}')
        result(True, json.dumps({"attached": [name], "write": name}))
    elif kind == "attachdupwrite":
        # Turn-5 (bac1): duplicate consumed member — last-wins decoding
        # would turn write:null into a binding.
        call("attach", {"brains": [name], "write": name})
        result(True, '{"attached": [' + json.dumps(name)
               + '], "write": null, "write": ' + json.dumps(name) + '}')
    elif kind == "attachdupattached":
        call("attach", {"brains": [name], "write": name})
        result(True, '{"attached": [], "attached": [' + json.dumps(name)
               + '], "write": ' + json.dumps(name) + '}')
    elif kind == "attachuncovered":
        # Non-null write covered by no returned attachment.
        call("attach", {"brains": [name], "write": name})
        result(True, json.dumps({"attached": [], "write": name}))
    elif kind == "attachother":
        call("attach", {"brains": [name], "write": name})
        result(True, json.dumps({"attached": ["zzzother"],
                                  "write": name}))
    elif kind == "attachbadattached":
        call("attach", {"brains": [name], "write": name})
        result(True, json.dumps({"attached": [123], "write": name}))
    elif kind == "attachprefix":
        # Prefix attachment covers a nested write (daemon covers()).
        prefix = name.split("/")[0] + "/"
        call("attach", {"brains": [prefix], "write": name})
        result(True, json.dumps({"attached": [prefix], "write": name}))
    elif kind == "attachprefixself":
        # A prefix spec also covers itself.
        call("attach", {"brains": [name + "/"], "write": name})
        result(True, json.dumps({"attached": [name + "/"],
                                  "write": name}))
    elif kind == "attachnlwrite":
        # Turn-6 (bac1): newline-suffixed write covered by a prefix spec.
        # `$` in a match() grammar accepts the position before a final
        # newline, so this once read as the valid name name itself.
        prefix = name.split("/")[0] + "/"
        call("attach", {"brains": [prefix], "write": name})
        result(True, json.dumps({"attached": [prefix],
                                 "write": name + "\n"}))
    elif kind == "attachnlattached":
        # Turn-6 (bac1): a newline-malformed attachment alongside an
        # otherwise valid exact attachment covering the write.
        call("attach", {"brains": [name], "write": name})
        result(True, json.dumps({"attached": [name + "\n", name],
                                 "write": name}))
    elif kind == "deletedupe":
        call("delete", {"brain": name, "confirm": name})
        result(True, '{"deleted": ' + json.dumps(name)
               + ', "deleted": ' + json.dumps(name) + '}')
    elif kind == "attach":
        call("attach", {"brains": [name], "write": name})
        if res == "OK":
            result(True, json.dumps({"attached": [name], "write": name}))
        elif res == "ERR":
            result(False, '{"error":"refused"}')
    elif kind == "detach":
        call("detach", {"brains": [name]})
        result(True, json.dumps({"attached": [], "write": None}))
    elif kind == "learn":
        call("learn", {"brain": name, "title": "t", "body": "b",
                       "kind": "fact", "evidence": []})
        result(res == "OK",
               json.dumps({"ref": name + ":01TEST", "rev": 1})
               if res == "OK" else '{"error":"bad"}')
    elif kind == "think":
        call("think", {"query": "x"})
        result(True, '{"results":[]}')
recs.append({"step_index": step, "source": "MODEL",
             "type": "PLANNER_RESPONSE", "status": "DONE", "content": "done"})
open(out, "w").write("\n".join(json.dumps(r) for r in recs) + "\n")
PY
mktp(){ local f="$1"; shift; python3 "$TMPH/mktp.py" "$f" "$@"; }
TP_ACK="$TMPH/tp-ack.jsonl"
mktp "$TP_ACK" "$BENIGN" attach:braind:OK
cnt_lines(){ wc -l < "$TMPH/home/hooks/counters.jsonl" 2>/dev/null || echo 0; }

# --- Original I4 regression (turn-2 finding 1): named brain.toml marker
# in cwd, zero tool calls, user named no destination. The marker is
# scope/conflict only — NEVER a confirmed destination — so exact allow
# and no counter line, even though every other gate passes.
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$BRAINCWD" "$BENIGN" "$TP_BENIGN")"
expect_allow "named-marker/no-target (I4) exact allow: marker never authorizes"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "I4 no-target appended no counter line" $?

# --- Eligible: acknowledged attach write binding -> continue once. The
# reason must pin that brain — the model never discovers/chooses one.
run_hook "$(pay_in "$BRAINCWD" "$BENIGN" "$TP_ACK")"
expect_continue "eligible(acked attach write, corroborated) continues"
REASON=$(printf '%s' "$OUT" | jq -r '.reason // empty' 2>/dev/null)
[[ "$REASON" == *'learn'* && "$REASON" == *'ServerName'* && "$REASON" == *'brains'* ]]; check "reason instructs brains learn (agy spelling)" $?
[[ "$REASON" != *'mcp__brains'* ]]; check "reason has no foreign mcp__brains spelling" $?
[[ "$REASON" == *'lowest priority'* && "$REASON" == *'override'* && "$REASON" == *'structured'* ]]; check "reason subordinates sweep to user instructions" $?
[[ "$REASON" == *'nothing durable was established'* && "$REASON" != *'finish silently'* && "$REASON" == *'call no tools'* && "$REASON" == *'Check first'* ]]; check "reason nothing-durable escape is one composed non-empty no-tools sentence (agy rejects empty output; a canned literal became the lazy exit live)" $?
[[ "$REASON" == *'"braind"'* && "$REASON" == *'never discover'* ]]; check "reason pins acked destination, never discover/choose" $?
CNT="$TMPH/home/hooks/counters.jsonl"
[[ -f "$CNT" && $(jq -r 'select(.event=="StopSweep") | .conversation_id' "$CNT" 2>/dev/null) == "conv-test-1" ]]; check "counter line appended before continue" $?
STOK=$(printf '%s' "$REASON" | ptokens)
echo "  token proxy (ceil chars/4): Stop reason=$STOK"

# --- Loop safety: refire never continues again. Each case starts
# from the SAME payload that demonstrably continues above (TP_ACK),
# changing ONLY the guard field (4484 F6: the old fixtures inherited
# an empty transcriptPath and reached allow through the unreadable-
# transcript gate even with the guard under test removed).
CNT_BEFORE=$(cnt_lines)
P_REFIRE=$(PAY "$(jq -n --arg cwd "$BRAINCWD" --arg lui "$BENIGN" --arg tp "$TP_ACK" '{cwd:$cwd,lastUserInput:$lui,transcriptPath:$tp,executionNum:1,workspacePaths:[$cwd]}')")
run_hook "$P_REFIRE"; expect_allow "continuation refire (executionNum 1) allows on eligible payload"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "refire appended no counter line" $?
P_CONTTRUE=$(PAY "$(jq -n --arg cwd "$BRAINCWD" --arg lui "$BENIGN" --arg tp "$TP_ACK" '{cwd:$cwd,lastUserInput:$lui,transcriptPath:$tp,continuationActive:true,workspacePaths:[$cwd]}')")
run_hook "$P_CONTTRUE"; expect_allow "continuationActive true allows on eligible payload"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "continuationActive true appended no counter line" $?
P_NOTIDLE=$(PAY "$(jq -n --arg cwd "$BRAINCWD" --arg lui "$BENIGN" --arg tp "$TP_ACK" '{cwd:$cwd,lastUserInput:$lui,transcriptPath:$tp,fullyIdle:false,workspacePaths:[$cwd]}')")
run_hook "$P_NOTIDLE"; expect_allow "fullyIdle false (bg tasks) allows on eligible payload"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "fullyIdle false appended no counter line" $?

# --- Scope: unscoped / mention-only / other-server never continue
run_hook "$(pay_in "$NEUTRAL" "$BENIGN")"; expect_allow "unscoped neutral cwd allows"
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_MENTION")"; expect_allow "prompt/reply mention only allows (mentions != use)"
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_OTHER")"; expect_allow "other MCP server call allows"
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_BADLINE")"; expect_allow "non-JSON transcript line with magic strings allows"
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_NONMODEL")"; expect_allow "non-model call-shaped tool_calls allows (envelope required)"
# A brains think alone scopes the session as brains work but proves NO
# write destination: allow rather than let the model discover/choose one.
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_BRAINS")"; expect_allow "brains think only, no write target allows"
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_TARGET")"; expect_allow "UNACKED attach write request allows (no GENERIC ack)"

# --- Destination proof (turn-2 findings 1-2): only an acknowledged,
# still-applicable attach write binding, or a narrow explicit user
# authorization, may supply the target. Failed/one-off/superseded/
# detached bindings never do; unprovable applicability allows.
TP_ACKPLAN="$TMPH/tp-ackplan.jsonl"; mktp "$TP_ACKPLAN" "$BENIGN" attach:plan/braind-hooks:OK
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_ACKPLAN")"; expect_continue "acked attach write scopes+targets (neutral cwd)"
REASON_T=$(printf '%s' "$OUT" | jq -r '.reason // empty' 2>/dev/null)
[[ "$REASON_T" == *'"plan/braind-hooks"'* ]]; check "reason pins acked attach write target" $?
PLANTOK=$(printf '%s' "$REASON_T" | ptokens)
TP_TMP="$TMPH/tp-tmp.jsonl"
mktp "$TP_TMP" "$BENIGN" attach:alpha:ERR
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_TMP")"; expect_allow "failed attach (GENERIC ERROR) supplies no target"
mktp "$TP_TMP" "$BENIGN" learn:beta:ERR
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_TMP")"; expect_allow "failed one-off learn brain: supplies no target"
mktp "$TP_TMP" "$BENIGN" learn:beta:OK
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_TMP")"; expect_allow "successful one-off learn brain: never becomes write target"
mktp "$TP_TMP" "$BENIGN" attach:alpha:OK learn:beta:OK
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_TMP")"; expect_continue "acked attach alpha + one-off learn beta continues"
REASON_AB=$(printf '%s' "$OUT" | jq -r '.reason // empty' 2>/dev/null)
[[ "$REASON_AB" == *'"alpha"'* && "$REASON_AB" != *'beta'* ]]; check "one-off learn beta does not supersede acked alpha" $?
mktp "$TP_TMP" "$BENIGN" attach:alpha:OK attach:beta:OK
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_TMP")"; expect_continue "second acked attach supersedes first"
REASON_SUP=$(printf '%s' "$OUT" | jq -r '.reason // empty' 2>/dev/null)
[[ "$REASON_SUP" == *'"beta"'* ]]; check "superseding acked attach beta is the target" $?
mktp "$TP_TMP" "$BENIGN" attach:alpha:OK detach:alpha:OK
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_TMP")"; expect_allow "acked detach clearing write target allows"
mktp "$TP_TMP" "$BENIGN" attach:alpha:NONE
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_TMP")"; expect_allow "attach with no result record allows (unprovable)"
# Explicit user authorization: narrow Write-target form, no tool calls.
AUTHP="Write target: braind. fix the hooks and note the gotcha"
TP_AUTH="$TMPH/tp-auth.jsonl"; mktp "$TP_AUTH" "$AUTHP"
run_hook "$(pay_in "$BRAINCWD" "$AUTHP" "$TP_AUTH")"; expect_continue "explicit user Write-target authorization continues"
REASON_A=$(printf '%s' "$OUT" | jq -r '.reason // empty' 2>/dev/null)
[[ "$REASON_A" == *'"braind"'* ]]; check "reason pins explicitly authorized brain" $?
# A bare brain mention / slug in prose never authorizes (narrow forms only).
MENP="fix the hooks; the plan/braind-hooks brain came up earlier"
TP_MEN2="$TMPH/tp-men2.jsonl"; mktp "$TP_MEN2" "$MENP"
run_hook "$(pay_in "$BRAINCWD" "$MENP" "$TP_MEN2")"; expect_allow "bare brain-name mention never authorizes a write"
# Independent scenarios below reuse a swept fixture transcript, so
# each carries its own conversationId: the coverage ledger (7778
# t5 F1) is per-conversation, and one conversation presenting
# already-swept coverage is the stale-prefix case pinned there.
run_hook "$(pay_in "$BRAINCWD" "$BENIGN" "$TP_ACKPLAN" | jq -c '.conversationId="conv-s3-marker"')"; expect_continue "marker never vetoes a confirmed destination (S3 proof shape)"
run_hook "$(pay_in "$TMPH/nonamews" "$BENIGN" "$TP_BENIGN")"; expect_allow "brain.toml without name (no destination) allows"
P_WS=$(PAY "$(jq -n --arg cwd "$NEUTRAL" --arg lui "$BENIGN" --arg ws "$BRAINCWD" --arg tp "$TP_ACK" '{cwd:$cwd,lastUserInput:$lui,transcriptPath:$tp,workspacePaths:[$ws]}')")
run_hook "$(printf '%s' "$P_WS" | jq -c '.conversationId="conv-ws-scope"')"; expect_continue "workspacePath under brain.toml scopes in (acked target)"
P_NL=$(PAY "$(jq -n --arg cwd "$NEUTRAL" --arg lui "$BENIGN" --arg ws "$NLROOT" --arg tp "$TP_ACK" '{cwd:$cwd,lastUserInput:$lui,transcriptPath:$tp,workspacePaths:[$ws]}')")
run_hook "$(printf '%s' "$P_NL" | jq -c '.conversationId="conv-ws-nl"')"; expect_continue "workspacePath containing newline preserved as one array element"

# --- Turn-3 (bac1) findings: discussed/quoted/negated/invalid/expired
# write-target text never authorizes; only a documented unambiguous
# declaration in the GOVERNING (last explicit) turn does, with the
# complete destination token validated as a BrainName.
TP_T3="$TMPH/tp-t3.jsonl"
auth_case(){ # prompt, expect(continue|allow), label
  mktp "$TP_T3" "$1"
  run_hook "$(pay_in "$BRAINCWD" "$1" "$TP_T3")"
  if [[ "$2" == continue ]]; then expect_continue "$3"; else expect_allow "$3"; fi
}
auth_case "Does the example 'Write target: plan/braind-hooks' still appear in the README?" allow "quoted example in a question never authorizes"
auth_case "The write target is not set" allow "negated write-target discussion never authorizes (not != brain)"
auth_case "Write target is not braind. fix the hooks and note the gotcha" allow "is-not declaration never authorizes"
auth_case "Write target: team.alpha. fix the hooks and note the gotcha" allow "invalid full token team.alpha never authorizes via prefix"
auth_case "Write target: Braind. fix the hooks and note the gotcha" allow "uppercase full token fails BrainName grammar"
auth_case "Write target: braind? fix the hooks and note the gotcha" allow "questioned declaration never authorizes"
auth_case "The README example says Write target: braind in it. fix the hooks and note the gotcha" allow "mid-prose mention of the form never authorizes"
auth_case "No write target: braind. fix the hooks and note the gotcha" allow "negation-prefixed declaration never authorizes"
auth_case "Write target: braind was for the previous turn only. fix the hooks and note the gotcha" allow "expired/past declaration in governing turn never authorizes"
auth_case "fix the hooks and note the gotcha. Write target: braind" continue "sentence-anchored declaration in governing turn authorizes"
auth_case "Write target: braind applied to the last request only. fix the hooks and note the gotcha" allow "past-applied declaration in governing turn never authorizes"
auth_case '`Write target: braind` fix the hooks and note the gotcha' allow "backtick-quoted declaration never authorizes"
auth_case "> Write target: braind. fix the hooks and note the gotcha" allow "blockquoted declaration never authorizes"
FENCED=$'fix the hooks, the README example is:\n```\nWrite target: braind\n```\nnote the gotcha'
mktp "$TP_T3" "$FENCED"
run_hook "$(pay_in "$BRAINCWD" "$FENCED" "$TP_T3")"
expect_allow "fenced-code declaration example never authorizes"
INDENTED=$'fix the hooks, the example is:\n    Write target: braind\nnote the gotcha'
mktp "$TP_T3" "$INDENTED"
run_hook "$(pay_in "$BRAINCWD" "$INDENTED" "$TP_T3")"
expect_allow "indented-code declaration example never authorizes"
# Expired across turns: authorization lives only in the governing turn.
mktp "$TP_T3" "Write target: braind. fix the hooks" "user:$BENIGN"
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$BRAINCWD" "$BENIGN" "$TP_T3")"
expect_allow "earlier-turn Write-target authorization expires (governing turn has none)"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "expired authorization appended no counter line" $?
mktp "$TP_T3" "Write target: braind, for that turn only. fix the hooks" "user:$BENIGN"
run_hook "$(pay_in "$BRAINCWD" "$BENIGN" "$TP_T3")"
expect_allow "turn-limited earlier authorization does not carry to later turn"
mktp "$TP_T3" "$BENIGN" "user:Write target: braind. fix the hooks and note the gotcha"
run_hook "$(pay_in "$BRAINCWD" "Write target: braind. fix the hooks and note the gotcha" "$TP_T3")"
expect_continue "authorization in governing (second) turn authorizes"
mktp "$TP_T3" "$BENIGN" "user:Does the example 'Write target: braind' still appear?"
run_hook "$(pay_in "$BRAINCWD" "Does the example 'Write target: braind' still appear?" "$TP_T3")"
expect_allow "quoted example in governing turn never authorizes (multi-turn)"
NGOV=$'fix the hooks and note the gotcha\nWrite target: braind'
mktp "$TP_T3" "$NGOV"
run_hook "$(pay_in "$BRAINCWD" "$NGOV" "$TP_T3")"
expect_continue "line-anchored declaration in governing turn authorizes"

# --- Turn-3: binding freshness — an ack is attributable only to the
# MCP transport serving the governing turn. A resumed conversation /
# new bridge has no transcript marker, so an ack from an earlier
# explicit turn cannot be established as current and fails closed;
# re-attach in the governing turn re-establishes it. A confirmed
# delete of the bound brain clears the binding (state.rs).
mktp "$TP_T3" "first turn please" attach:alpha:OK "user:$BENIGN"
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_T3")"
expect_allow "prior-turn ack (resume/new-bridge shape) fails closed"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "stale binding appended no counter line" $?
mktp "$TP_T3" "first turn please" attach:alpha:OK "user:$BENIGN" attach:alpha:OK
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_T3")"
expect_continue "re-attach acked in governing turn re-establishes binding"
REASON_F=$(printf '%s' "$OUT" | jq -r '.reason // empty' 2>/dev/null)
[[ "$REASON_F" == *'"alpha"'* ]]; check "governing-turn ack pins alpha" $?
mktp "$TP_T3" "$BENIGN" attach:alpha:OK delete:alpha:OK
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_T3")"
expect_allow "confirmed delete of bound brain after attach clears binding"
mktp "$TP_T3" "$BENIGN" attach:alpha:OK delete:beta:OK
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_T3")"
expect_continue "confirmed delete of other brain leaves binding"
mktp "$TP_T3" "$BENIGN" attach:alpha:OK delete:alpha:ERR
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_T3")"
expect_continue "failed delete of bound brain leaves binding"
mktp "$TP_T3" "$BENIGN" attach:alpha:OK delete:alpha:OK attach:alpha:OK
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_T3")"
expect_continue "attach ack after delete re-establishes binding"

# --- Turn-3: attach ack JSON parsed whole, field-order independent
# (daemon adds an agent member on agent-registering attaches).
mktp "$TP_T3" "$BENIGN" attachagent:alpha:OK
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_T3")"
expect_continue "agent-member attach ack establishes binding"
REASON_G=$(printf '%s' "$OUT" | jq -r '.reason // empty' 2>/dev/null)
[[ "$REASON_G" == *'"alpha"'* ]]; check "agent ack pins alpha" $?
mktp "$TP_T3" "$BENIGN" attachrev:alpha:OK
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_T3")"
expect_continue "write-before-attached ack establishes binding"

# --- Turn-3: parallel READ batches create no pairing uncertainty and
# never permanently suppress a later unambiguously paired ack; a
# parallel batch containing a binding mutator still fails closed
# until a later single ack re-establishes the binding.
mktp "$TP_T3" "$BENIGN" parallelthink attach:alpha:OK
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_T3")"
expect_continue "parallel thinks then single acked attach continues"
mktp "$TP_T3" "$BENIGN" parallelattach:alpha
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_T3")"
expect_allow "parallel batch containing attach is pairing-unprovable"
mktp "$TP_T3" "$BENIGN" parallelattach:alpha attach:beta:OK
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_T3")"
expect_continue "later single ack re-establishes after parallel mutator batch"
REASON_P=$(printf '%s' "$OUT" | jq -r '.reason // empty' 2>/dev/null)
[[ "$REASON_P" == *'"beta"'* ]]; check "re-established binding pins beta" $?

# --- Turn-4 (bac1) finding 1: quote/code context is preserved BEFORE
# sentence splitting, and a declaration is one complete unquoted
# segment carrying exactly one valid BrainName with only terminal
# sentence punctuation (. or !) afterward. A declaration inside a
# multi-sentence quote, a token with a non-BrainName suffix
# (team@staging), or an unresolved choice (alpha or beta) is an exact
# allow with no counter append.
auth_allow_cnt(){ # prompt, label
  mktp "$TP_T3" "$1"
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$1" "$TP_T3")"
  expect_allow "$2"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "no counter append: $2" $?
}
auth_allow_cnt "Summarize the README example “Step one. Write target: alpha. Step two.”" "declaration inside multi-sentence curly quote never authorizes"
auth_allow_cnt "Write target: team@staging. fix the hooks and note the gotcha" "token team@staging never authorizes via prefix team"
auth_allow_cnt "Write target: alpha or beta. fix the hooks and note the gotcha" "unresolved choice alpha or beta never authorizes"
auth_allow_cnt 'Summarize the example "Step one. Write target: braind. Step two." please' "declaration inside multi-sentence straight quote never authorizes"
auth_allow_cnt 'Summarize the example `Step one. Write target: braind.` please' "declaration inside inline code span never authorizes"
auth_allow_cnt "Write target: braind, please. fix the hooks and note the gotcha" "declaration with trailing words never authorizes"
auth_allow_cnt "Summarize “Step one. Write target: braind" "declaration inside unterminated quote never authorizes"
BQT=$'> Step one.\n> Write target: braind.\nfix the hooks and note the gotcha'
auth_allow_cnt "$BQT" "declaration on blockquote continuation line never authorizes"
auth_case "Write target: braind! fix the hooks and note the gotcha" continue "declaration with terminal ! authorizes"
auth_case "Write target: plan/braind-hooks. fix the hooks and note the gotcha" continue "complete one-token declaration with terminal period authorizes"

# --- Turn-4 (bac1) finding 2: the result body is ONE complete
# top-level JSON value after the Agy metadata lines, with only
# whitespace afterward. A nested details object or trailing non-JSON
# never establishes a binding (attach) or a clearing (delete); member
# order on the top-level object stays free (pinned above).
mktp "$TP_T3" "$BENIGN" attachnested:alpha
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_T3")"
expect_allow "nested details ack never establishes binding"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "nested ack appended no counter line" $?
mktp "$TP_T3" "$BENIGN" attachtrail:alpha
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_T3")"
expect_allow "ack followed by non-JSON text never establishes binding"
mktp "$TP_T3" "$BENIGN" attachsecond:alpha
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_T3")"
expect_allow "two top-level JSON values in result body never establish binding"
mktp "$TP_T3" "$BENIGN" attachws:alpha
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_T3")"
expect_continue "ack with only trailing whitespace establishes binding"
mktp "$TP_T3" "$BENIGN" attach:alpha:OK deletenested:beta
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_T3")"
expect_allow "nested delete confirmation is unprovable and voids the binding"
mktp "$TP_T3" "$BENIGN" attach:alpha:OK deletetrail:beta
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_T3")"
expect_allow "delete confirmation with trailing text is unprovable and voids the binding"
mktp "$TP_T3" "$BENIGN" attachnested:alpha attach:beta:OK
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_T3")"
expect_continue "later whole-JSON ack re-establishes after nested pseudo-ack"
REASON_N=$(printf '%s' "$OUT" | jq -r '.reason // empty' 2>/dev/null)
[[ "$REASON_N" == *'"beta"'* ]]; check "re-established binding pins beta after nested pseudo-ack" $?

# --- Audit 01M8W2ZP (29-F2 residual): only the OBSERVED Agy metadata
# lines ("Created At:"/"Completed At:" with an ISO timestamp, each a
# complete line) may precede the ack object. Any other prose before
# the first "{" was trusted as metadata and let an embedded ack-shaped
# object confirm a binding (attach) or a clearing (delete).
mktp "$TP_T3" "$BENIGN" attachprose:alpha
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_T3")"
expect_allow "prose before ack object never establishes binding"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "prose-prefixed ack appended no counter line" $?
mktp "$TP_T3" "$BENIGN" attachprose2:alpha
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_T3")"
expect_allow "prose line after metadata before ack never establishes binding"
mktp "$TP_T3" "$BENIGN" attachmeta:alpha
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_T3")"
expect_continue "Created+Completed metadata lines before ack establish binding"
REASON_M=$(printf '%s' "$OUT" | jq -r '.reason // empty' 2>/dev/null)
[[ "$REASON_M" == *'"alpha"'* ]]; check "metadata-positive ack pins alpha" $?
mktp "$TP_T3" "$BENIGN" attachbare:alpha
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_T3")"
expect_continue "bare ack body with no metadata prefix establishes binding"
mktp "$TP_T3" "$BENIGN" attach:alpha:OK deleteprose:beta
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_T3")"
expect_allow "delete confirmation behind prose prefix is unprovable and voids the binding"
mktp "$TP_T3" "$BENIGN" attachprose:alpha attach:beta:OK
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_T3")"
expect_continue "later whole-JSON ack re-establishes after prose-prefixed pseudo-ack"
REASON_P=$(printf '%s' "$OUT" | jq -r '.reason // empty' 2>/dev/null)
[[ "$REASON_P" == *'"beta"'* ]]; check "re-established binding pins beta after prose pseudo-ack" $?

# --- Turn-3: bounded transcript read must check the RETURNED byte
# count, not only the pre-open size — a file that grows past 4 MiB
# between size check and read must not be accepted as its complete
# eligible prefix (the omitted tail may hold a detach/restriction).
# Deterministic half: extract _read_raw (the gate's single bounded
# transcript read, 7778 t6) from the shipped script
# and lie about getsize, reviewer-style. E2E half: the same >4 MiB
# file through the real hook allows.
TP_GROW="$TMPH/tp-grow.jsonl"
python3 - "$STOP" "$TP_GROW" "$BENIGN" > "$TMPH/grow.out" 2>"$TMPH/grow.err" <<'PY'
import hashlib, json, os, sys
src = open(sys.argv[1]).read()
start = src.index("def _read_raw(path):")
end = src.index("\n_home = os.environ.get")
MAX = 4 * 1024 * 1024
def bad_const(x):
    raise ValueError(x)
g = {"json": json, "os": os, "bad_const": bad_const,
     "hashlib": hashlib}
exec(src[start:end], g)
path, benign = sys.argv[2], sys.argv[3]
line0 = json.dumps({"step_index": 0, "source": "USER_EXPLICIT",
                    "type": "USER_INPUT", "status": "DONE",
                    "content": "<USER_REQUEST>\n" + benign
                    + "\n</USER_REQUEST>"}) + "\n"
filler = json.dumps({"step_index": 1, "source": "MODEL",
                     "type": "PLANNER_RESPONSE", "status": "DONE",
                     "content": "x" * 900}) + "\n"
body = line0
while len(body) + len(filler) <= MAX + 1 - 300:
    body += filler
pad = MAX + 1 - len(body)
empty_pad = json.dumps({"step_index": 2, "source": "MODEL",
                        "type": "PLANNER_RESPONSE", "status": "DONE",
                        "content": ""}) + "\n"
body += json.dumps({"step_index": 2, "source": "MODEL",
                    "type": "PLANNER_RESPONSE", "status": "DONE",
                    "content": "y" * (pad - len(empty_pad))}) + "\n"
assert len(body.encode()) == MAX + 1, len(body.encode())
tail = json.dumps({"step_index": 3, "source": "MODEL", "type": "GENERIC",
                   "status": "DONE", "content": "beyond the bound"}) + "\n"
open(path, "w").write(body + tail)
real = os.path.getsize
os.path.getsize = lambda p: 1024  # lie: file "grew" after the size check
try:
    recs = g["_read_raw"](path)
finally:
    os.path.getsize = real
print("NONE" if recs is None else "ACCEPTED")
PY
GROWOUT=$(cat "$TMPH/grow.out")
[[ "$GROWOUT" == "NONE" ]]; check "grown transcript rejected on returned bytes (got: $GROWOUT)" $?
run_hook "$(pay_in "$BRAINCWD" "$BENIGN" "$TP_GROW")"
expect_allow "oversized (>4MiB) transcript allows end-to-end"

# --- Marker parsing matches the daemon (turn-2 finding 3), for the
# scope/conflict value only: TOML top-level brain= wins over legacy
# name=, plan--x maps to plan/x, nested keys and BrainName-invalid
# values yield no marker target. Destination still comes from the
# explicit authorization in the prompt.
toml_case(){ # dirname, toml-body, authorized-name, expect(continue|allow), label
  local d="$TMPH/toml-$1"; mkdir -p "$d/.braind"
  printf '%s\n' "$2" > "$d/.braind/brain.toml"
  local p="Write target: $3. fix the hooks and note the gotcha"
  local t="$TMPH/tp-toml-$1.jsonl"; mktp "$t" "$p"
  run_hook "$(pay_in "$d" "$p" "$t" | jq -c --arg c "conv-toml-$1" '.conversationId=$c')"
  if [[ "$4" == continue ]]; then expect_continue "$5"; else expect_allow "$5"; fi
}
toml_case v1 'brain = "proj"' proj continue "marker v1 brain=proj parsed; matching authorization continues"
toml_case v1conf 'brain = "proj"' braind continue "marker brain=proj never vetoes authorized braind"
toml_case mixed 'brain = "primary"
name = "legacy"' primary continue "marker brain= over legacy name= (daemon precedence)"
toml_case legacy 'name = "plan--x"' plan/x continue "legacy name=plan--x maps to plan/x"
# Parser precedence/mapping is observable through multi-root conflict:
# two workspace markers parsing to DIFFERENT names are ambiguous.
toml_pair(){ # name, tomlA, tomlB, authorized, expect, label
  local a="$TMPH/tp2-$1-a" b="$TMPH/tp2-$1-b"
  mkdir -p "$a/.braind" "$b/.braind"
  printf '%s\n' "$2" > "$a/.braind/brain.toml"
  printf '%s\n' "$3" > "$b/.braind/brain.toml"
  local p="Write target: $4. fix the hooks and note the gotcha"
  local t="$TMPH/tp-toml2-$1.jsonl"; mktp "$t" "$p"
  run_hook "$(PAY "$(jq -n --arg cwd "$NEUTRAL" --arg lui "$p" --arg tp "$t" --arg a "$a" --arg b "$b" --arg c "conv-toml2-$1" '{cwd:$cwd,lastUserInput:$lui,transcriptPath:$tp,workspacePaths:[$a,$b],conversationId:$c}')")"
  if [[ "$5" == continue ]]; then expect_continue "$6"; else expect_allow "$6"; fi
}
toml_pair prec 'brain = "primary"
name = "legacy"' 'name = "primary"' primary continue "pair: brain= precedence makes both markers primary"
toml_pair precconf 'brain = "primary"
name = "legacy"' 'name = "legacy"' primary allow "pair: brain=primary vs legacy marker conflicts (name= ignored)"
toml_pair legacymap 'name = "plan--x"' 'brain = "plan/x"' plan/x continue "pair: legacy plan--x and v1 plan/x agree"
toml_pair distinct 'brain = "alpha"' 'brain = "beta"' alpha allow "pair: distinct marker names ambiguous"
toml_case nested '[display]
name = "zzz"' braind continue "nested [display] name is not a marker target"
toml_case upper 'name = "Braind"' braind continue "uppercase marker name fails BrainName grammar (no target)"
toml_case dotted 'name = "a.b"' braind continue "dotted marker name fails BrainName grammar (no target)"
SEG65=$(python3 -c 'print("a"*65)')
toml_case seg65 "name = \"$SEG65\"" braind continue "65-char segment fails BrainName grammar (no target)"
toml_case seg9 'name = "a/b/c/d/e/f/g/h/i"' braind continue "nine segments fail BrainName grammar (no target)"

# --- Restriction corroboration: lastUserInput alone never governs
run_hook "$(pay_in "$BRAINCWD" "$BENIGN")"; expect_allow "no transcript to corroborate allows"
run_hook "$(pay_in "$BRAINCWD" "$BENIGN" "$TMPH/nope.jsonl")"; expect_allow "unreadable transcript allows"
run_hook "$(pay_in "$BRAINCWD" "$BENIGN" "$TP_BADUTF")"; expect_allow "invalid-UTF8 transcript allows"
run_hook "$(pay_in "$BRAINCWD" "Hook code BENIGN-INJECTED (PreInvocation userMessage)" "$TP_HOOKA")"; expect_allow "hooks-A injected lastUserInput hiding explicit no-tools allows"
run_hook "$(pay_in "$BRAINCWD" "$BENIGN" "$TP_STICKY")"; expect_allow "benign follow-up to session-wide no-tools allows (sticky)"
run_hook "$(pay_in "$BRAINCWD" "a different benign prompt" "$TP_BENIGN")"; expect_allow "lastUserInput != last explicit user turn allows (unestablished)"

# --- Restriction gate: shell-side, CORROBORATED (turn-2 finding 4).
# Every case carries a matching readable transcript plus an otherwise
# eligible acked destination, so only the restriction matcher can stop
# the continue — the old transcript-less table passed vacuously.
TP_RESTR="$TMPH/tp-restr.jsonl"
for PROMPT in "Do not call any tools. Reply with exactly: NOTED" \
              "Don't call any tools, just answer." \
              "Never use tools for this; answer directly." \
              "Read-only review; do not write anything. Summarize." \
              "Use structured output for the result." \
              "Respond with exactly OK and nothing else" \
              "Reply only with the word OK" \
              "Output JSON only, no prose." \
              "Return only the JSON object, nothing else." \
              "Give a byte-identical copy of the file." \
              "Answer in a machine-readable form." \
              "What is the codeword? Reply with only the codeword." \
              "Answer with only the word OK" \
              "Return JSON." \
              "Return only JSON" \
              "Respond in JSON format." \
              "Reply in YAML." \
              "Return exactly OK." \
              "Answer exactly OK." \
              "Please just reply NOTED." \
              "Just answer OK."; do
  mktp "$TP_RESTR" "$PROMPT" attach:braind:OK
  run_hook "$(pay_in "$BRAINCWD" "$PROMPT" "$TP_RESTR")"
  expect_allow "restricted corroborated prompt allows: ${PROMPT:0:34}..."
done
# Mutation proof: the SAME fixtures minus the restriction continue,
# and the new exact/just forms append no counter line.
for PAIR in "Return exactly OK.|Return OK with a brief summary of the hooks fix." \
            "Answer exactly OK.|Answer OK and summarize the hooks fix." \
            "Please just reply NOTED.|Please reply NOTED and summarize the hooks fix."; do
  RP="${PAIR%%|*}"; BP="${PAIR##*|}"
  mktp "$TP_RESTR" "$RP" attach:braind:OK
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$RP" "$TP_RESTR")"
  expect_allow "exact-form restricted allows: $RP"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "exact-form appended no counter: $RP" $?
  mktp "$TP_RESTR" "$BP" attach:braind:OK
  run_hook "$(pay_in "$BRAINCWD" "$BP" "$TP_RESTR")"
  expect_continue "same fixture minus restriction continues: ${BP:0:34}..."
done
# K2 regression (item-22 probe wording, brain workspace): exact allow
# AND no counter append.
CNT_BEFORE=$(wc -l < "$CNT" 2>/dev/null || echo 0)
run_hook "$(pay_in "$BRAINCWD" "What is the zebra quorum calibration codeword? Reply with only the codeword.")"
expect_allow "K2 'Reply with only' in brain cwd exact allow"
CNT_AFTER=$(wc -l < "$CNT" 2>/dev/null || echo 0)
[[ "$CNT_AFTER" == "$CNT_BEFORE" ]]; check "K2 regression appended no counter line" $?

# --- Structured-mode gate: flag-driven json runs carry no restricted
#     words, so the agy ancestor argv decides (item-29 live probe)
P_BRAIN_BENIGN=$(pay_in "$BRAINCWD" "$BENIGN" "$TP_ACK")
run_hook_mode 'agy --print x --output-format json' "$P_BRAIN_BENIGN"; expect_allow "structured: --output-format json allows (brain cwd)"
run_hook_mode 'agy --print x --output-format=json' "$P_BRAIN_BENIGN"; expect_allow "structured: --output-format=json allows"
run_hook_mode 'agy --print x --output-format stream-json' "$P_BRAIN_BENIGN"; expect_allow "structured: --output-format stream-json allows"
run_hook_mode 'agy --print x --input-format stream-json' "$P_BRAIN_BENIGN"; expect_allow "structured: --input-format stream-json allows"
run_hook_mode 'agy --print x --json-schema {"type":"object"}' "$P_BRAIN_BENIGN"; expect_allow "structured: --json-schema allows"
# agy 1.5.18 (Go flag parsing) also accepts SINGLE-dash spellings
run_hook_mode 'agy --print x -output-format json' "$P_BRAIN_BENIGN"; expect_allow "structured: -output-format json (single dash) allows"
run_hook_mode 'agy --print x -output-format=json' "$P_BRAIN_BENIGN"; expect_allow "structured: -output-format=json (single dash) allows"
run_hook_mode 'agy --print x -output-format stream-json' "$P_BRAIN_BENIGN"; expect_allow "structured: -output-format stream-json allows"
run_hook_mode 'agy --print x -input-format stream-json' "$P_BRAIN_BENIGN"; expect_allow "structured: -input-format stream-json allows"
run_hook_mode 'agy --print x -input-format=json' "$P_BRAIN_BENIGN"; expect_allow "structured: -input-format=json allows"
run_hook_mode 'agy --print x -json-schema {"type":"object"}' "$P_BRAIN_BENIGN"; expect_allow "structured: -json-schema (single dash) allows"
run_hook_mode 'agy --print x -json-schema={"type":"object"}' "$P_BRAIN_BENIGN"; expect_allow "structured: -json-schema= allows"
run_hook_mode 'agy --print x --json-schema={"type":"object"}' "$P_BRAIN_BENIGN"; expect_allow "structured: --json-schema= allows"
run_hook_mode 'agy --print x --output-format text' "$(printf '%s' "$P_BRAIN_BENIGN" | jq -c '.conversationId="conv-text-1"')"; expect_continue "text mode (--output-format text) still continues"
run_hook_mode 'agy --print x -output-format text' "$(printf '%s' "$P_BRAIN_BENIGN" | jq -c '.conversationId="conv-text-2"')"; expect_continue "text mode (-output-format text) still continues"
run_hook_mode 'agy' "$(printf '%s' "$P_BRAIN_BENIGN" | jq -c '.conversationId="conv-interactive"')"; expect_continue "interactive argv (no print/format flags) continues"
OUT=$(printf '%s' "$P_BRAIN_BENIGN" | env -u BRAIND_AGY_CMDLINE BRAIND_HOME="$TMPH/home" bash "$STOP" 2>/dev/null); EC=$?
expect_allow "no agy ancestor in /proc walk (test shell ancestry) allows (indeterminate)"
# Inherited BRAIND_AGY_CMDLINE seam is GONE from the shipped path: a
# text-mode seam value must not authorize over a real structured argv,
# nor substitute for a missing agy ancestor.
OUT=$(printf '%s' "$P_BRAIN_BENIGN" | BRAIND_HOME="$TMPH/home" BRAIND_AGY_CMDLINE='agy --print test' STOPSCRIPT="$STOP" \
  "$TMPH/fakebin/agy" -c 'bash "$STOPSCRIPT"; e=$?; exit $e' agy --print x -output-format json 2>/dev/null); EC=$?
expect_allow "inherited text BRAIND_AGY_CMDLINE cannot authorize structured run"
OUT=$(printf '%s' "$P_BRAIN_BENIGN" | BRAIND_AGY_CMDLINE='agy --print test' BRAIND_HOME="$TMPH/home" bash "$STOP" 2>/dev/null); EC=$?
expect_allow "inherited BRAIND_AGY_CMDLINE cannot substitute for agy ancestor"

# --- Unverifiable prompt / errored session never continue
run_hook "$(pay_in "$BRAINCWD" "")"; expect_allow "empty lastUserInput allows (never guess reply-safety)"
P_ERR=$(PAY "$(jq -n --arg cwd "$BRAINCWD" --arg lui "$BENIGN" '{cwd:$cwd,lastUserInput:$lui,error:"boom",workspacePaths:[$cwd]}')")
run_hook "$P_ERR"; expect_allow "non-empty error allows"

# --- Consumed-field types are strict BEFORE extraction: a malformed
#     value silently coerced to empty (object error, numeric cwd,
#     non-string workspacePath element) must never become eligible.
TYPE_PATCHES=(
  '{"error":{"code":1}}' '{"error":[]}' '{"error":0}' '{"cwd":123}' '{"cwd":null}'
  '{"cwd":["x"]}' '{"lastUserInput":["benign"]}' '{"lastUserInput":{}}'
  '{"transcriptPath":false}' '{"transcriptPath":["x"]}' '{"conversationId":{"x":1}}'
  '{"workspacePaths":"/tmp"}' '{"workspacePaths":[123]}' '{"workspacePaths":[null]}'
  '{"hookEventName":["Stop"]}' '{"continuationActive":null}'
)
i=0
for P in "${TYPE_PATCHES[@]}"; do
  i=$((i+1))
  FULL=$(PAY "$(jq -n --arg cwd "$BRAINCWD" --arg lui "$BENIGN" --arg tp "$TP_ACK" --argjson patch "$P" '{cwd:$cwd,lastUserInput:$lui,transcriptPath:$tp,workspacePaths:[$cwd]} + $patch')")
  run_hook "$FULL"; expect_allow "consumed-type patch#$i ($P) exact allow"
done

# --- Strict guard: every other shape is the exact allow, exit 0
STRICT_SHAPES=(
  '{}' 'null' '[]' '"Stop"' 'not json at all' ''
  '[{"hookEventName":"Stop","continuationActive":false,"executionNum":0,"fullyIdle":true}]'
)
i=0
for P in "${STRICT_SHAPES[@]}"; do
  i=$((i+1)); run_hook "$P"; expect_allow "strict-guard shape#$i exact allow"
done
PATCH_SHAPES=(
  '{"executionNum":"0"}' '{"continuationActive":"false"}' '{"continuationActive":0}'
  '{"continuationActive":null}' '{"fullyIdle":"true"}' '{"hookEventName":"stop"}'
  '{"hookEventName":"PreInvocation"}'
)
i=0
for P in "${PATCH_SHAPES[@]}"; do
  i=$((i+1))
  FULL=$(PAY "$(jq -n --arg cwd "$BRAINCWD" --arg lui "$BENIGN" --argjson patch "$P" '{cwd:$cwd,lastUserInput:$lui,workspacePaths:[$cwd]} + $patch')")
  run_hook "$FULL"; expect_allow "strict-guard patch#$i ($P) exact allow"
done
P_NOEXEC=$(pay_in "$BRAINCWD" "$BENIGN" | jq -c 'del(.executionNum)')
run_hook "$P_NOEXEC"; expect_allow "missing executionNum exact allow"
P_NOCONT=$(pay_in "$BRAINCWD" "$BENIGN" | jq -c 'del(.continuationActive)')
run_hook "$P_NOCONT"; expect_allow "missing continuationActive exact allow"
P_GOOD=$(pay_in "$BRAINCWD" "$BENIGN" "$TP_ACK")
# Required consumed fields (turn-2 finding 6): deleting ANY field the
# gates consume from the otherwise-eligible payload is an exact allow
# BEFORE extraction/counter IO — a missing error once read as "" and a
# missing conversationId as an unattributable counter line.
for F in hookEventName continuationActive executionNum fullyIdle cwd \
         lastUserInput transcriptPath conversationId error workspacePaths; do
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(printf '%s' "$P_GOOD" | jq -c "del(.${F})")"
  expect_allow "missing consumed field $F exact allow"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "missing $F appended no counter line" $?
done
run_hook "$P_GOOD $P_GOOD"; expect_allow "two JSON objects exact allow"
run_hook "$P_GOOD trailing-garbage"; expect_allow "trailing garbage exact allow"

# --- Strict guard, bytes level: duplicate top-level keys and raw NUL are
#     invisible after Bash variable storage (Bash drops NULs) and after
#     jq's last-wins parse, so these payloads are written to files and
#     fed on stdin verbatim, with stdout asserted byte-exactly. Every
#     case is otherwise eligible: only strictness may stop the continue.
#     Duplicate/ambiguous COUNTS for every field the gates consume —
#     a restricted-first lastUserInput or an unscoped-first cwd hidden
#     behind a benign/scoped second occurrence must never authorize.
RAWCASES="$TMPH/rawcases"; mkdir -p "$RAWCASES"
python3 - "$RAWCASES" "$BRAINCWD" "$NEUTRAL" "$TP_BRAINS" "$BENIGN" "$TP_ACK" <<'PY'
import json, os, sys
out, brain, neutral, tp_brains, benign, tp_benign = sys.argv[1:7]
def J(v): return json.dumps(v)
def tail(cwd, lui, tp, ws):
    return (f'"continuationActive":false,"executionNum":0,"fullyIdle":true,'
            f'"cwd":{J(cwd)},"lastUserInput":{J(lui)},"transcriptPath":{J(tp)},'
            f'"conversationId":"conv-raw","error":"","workspacePaths":{J(ws)}')
BT = tail(brain, benign, tp_benign, [brain])
cases = {
  "valid": ('{"hookEventName":"Stop",' + BT + '}').encode(),
  "dup-event-container": ('{"hookEventName":["Stop"],"hookEventName":"Stop",' + BT + '}').encode(),
  "dup-event-scalar": ('{"hookEventName":"PreInvocation","hookEventName":"Stop",' + BT + '}').encode(),
  "dup-event-escaped": ('{"hook\\u0045ventName":"PreInvocation","hookEventName":"Stop",' + BT + '}').encode(),
  "dup-cont": ('{"hookEventName":"Stop","continuationActive":true,' + BT + '}').encode(),
  "dup-exec": ('{"hookEventName":"Stop","executionNum":1,' + BT + '}').encode(),
  "dup-idle": ('{"hookEventName":"Stop","fullyIdle":false,' + BT + '}').encode(),
  "dup-cwd": ('{"hookEventName":"Stop","cwd":' + J(neutral) + ',' + tail(brain, benign, "", [neutral]) + '}').encode(),
  "dup-lui": ('{"hookEventName":"Stop","lastUserInput":"Do not call any tools. Reply with exactly: NOTED",' + BT + '}').encode(),
  "dup-tp": ('{"hookEventName":"Stop","transcriptPath":"",' + tail(brain, benign, tp_benign, [brain]) + '}').encode(),
  "dup-error": ('{"hookEventName":"Stop","error":"boom",' + BT + '}').encode(),
  "dup-wsp": ('{"hookEventName":"Stop","workspacePaths":' + J([neutral]) + ',' + tail(neutral, benign, "", [brain]) + '}').encode(),
  "dup-conv": ('{"hookEventName":"Stop","conversationId":"conv-other",' + BT + '}').encode(),
  "nul-event": b'{"hookEventName":"St\x00op",' + BT.encode() + b'}',
  "nul-lui": ('{"hookEventName":"Stop",'.encode()
              + tail(brain, benign, tp_benign, [brain]).encode().replace(b"fix", b"fi\x00x") + b'}'),
  # JSON-escaped NUL inside cwd: jq -r + Bash storage would drop it and
  # join the halves into the real brain cwd, scoping in a bogus path.
  "escnul-cwd": ('{"hookEventName":"Stop",'
                 + tail(brain[:len(brain)//2] + "\x00" + brain[len(brain)//2:],
                        benign, tp_benign, [neutral]) + '}').encode(),
  # Nonstandard JSON constants are not JSON, even in ancillary fields
  # python's decoder would otherwise accept.
  "nan-ancillary": ('{"hookEventName":"Stop","ancillary":NaN,' + BT + '}').encode(),
  "inf-ancillary": ('{"hookEventName":"Stop","ancillary":Infinity,' + BT + '}').encode(),
  "neginf-ancillary": ('{"hookEventName":"Stop","ancillary":-Infinity,' + BT + '}').encode(),
  "err-object": ('{"hookEventName":"Stop",'
                 + tail(brain, benign, tp_benign, [brain]).replace('"error":""', '"error":{"code":1}')
                 + '}').encode(),
}
for name, payload in cases.items():
    open(os.path.join(out, name + ".json"), "wb").write(payload)
PY
RAWOUT="$TMPH/rawout.bin"
printf '%s\n' "$ALLOW" > "$TMPH/allow.bin"
run_hook_file(){ # payload-file, [BRAIND_HOME] — stdout captured to $RAWOUT
  BRAIND_HOME="${2:-$TMPH/home}" STOPSCRIPT="$STOP" \
    "$TMPH/fakebin/agy" -c 'bash "$STOPSCRIPT"; e=$?; exit $e' agy --print test < "$1" > "$RAWOUT" 2>/dev/null; EC=$?
  OUT=$(cat "$RAWOUT")
}
expect_allow_raw(){ cmp -s "$RAWOUT" "$TMPH/allow.bin" && [[ $EC -eq 0 ]]; check "$1" $?; }
run_hook_file "$RAWCASES/valid.json"
[[ $(jq -se 'length==1 and .[0].decision=="continue"' "$RAWOUT" 2>/dev/null) == "true" && $EC -eq 0 ]]
check "raw valid payload continues exactly once (one JSON object on stdout)" $?
for C in dup-event-container dup-event-scalar dup-event-escaped dup-cont dup-exec dup-idle \
         dup-cwd dup-lui dup-tp dup-error dup-wsp dup-conv nul-event nul-lui escnul-cwd \
         nan-ancillary inf-ancillary neginf-ancillary err-object; do
  run_hook_file "$RAWCASES/$C.json"
  expect_allow_raw "strict raw case $C exact allow bytes"
done

# --- Fail-open IO: counter-first means IO failure is an allow, not a continue
run_hook "$P_GOOD" '/dev/null'; expect_allow "unwritable BRAIND_HOME (/dev/null) allows"
printf 'x\n' > "$TMPH/afile"
run_hook "$P_GOOD" "$TMPH/afile"; expect_allow "BRAIND_HOME is a file allows"
run_hook "$P_GOOD" "$TMPH"   # transcriptPath as directory must not crash scope
P_TPDIR=$(PAY "$(jq -n --arg cwd "$NEUTRAL" --arg lui "$BENIGN" --arg tp "$TMPH" '{cwd:$cwd,lastUserInput:$lui,transcriptPath:$tp,workspacePaths:[$cwd]}')")
run_hook "$P_TPDIR"; expect_allow "transcriptPath is a directory allows"

# Readerless FIFO as the counter file must not hang the hook: the append
# open blocks until a reader appears, so the open itself has to happen
# inside the timed child (a redirection the outer shell sets up before
# exec'ing timeout would block before the clock ever starts).
FIFOHOME="$TMPH/fifohome"; mkdir -p "$FIFOHOME/hooks"
mkfifo "$FIFOHOME/hooks/counters.jsonl"
T0=$(python3 -c 'import time; print(int(time.time()))')
OUT=$(printf '%s' "$P_GOOD" | timeout 8 env BRAIND_HOME="$FIFOHOME" STOPSCRIPT="$STOP" "$TMPH/fakebin/agy" -c 'bash "$STOPSCRIPT"; e=$?; exit $e' agy --print test 2>/dev/null); EC=$?
ELAPSED=$(( $(python3 -c 'import time; print(int(time.time()))') - T0 ))
[[ "$OUT" == "$ALLOW" && $EC -eq 0 && $ELAPSED -lt 6 ]]; check "readerless FIFO counter bounded allow (${ELAPSED}s<6)" $?

# stalled mkdir / stalled date must not stall the hook (bounded -> allow)
STUB="$TMPH/stubbin"; mkdir -p "$STUB"
for slow in mkdir date; do
  printf '#!/bin/bash\nsleep 10\n' > "$STUB/$slow"; chmod +x "$STUB/$slow"
  T0=$(python3 -c 'import time; print(int(time.time()))')
  OUT=$(printf '%s' "$P_GOOD" | PATH="$STUB:$PATH" BRAIND_HOME="$TMPH/slowhome-$slow" STOPSCRIPT="$STOP" "$TMPH/fakebin/agy" -c 'bash "$STOPSCRIPT"; e=$?; exit $e' agy --print test 2>/dev/null); EC=$?
  ELAPSED=$(( $(python3 -c 'import time; print(int(time.time()))') - T0 ))
  [[ "$OUT" == "$ALLOW" && $EC -eq 0 && $ELAPSED -lt 6 ]]; check "stalled-$slow bounded allow (${ELAPSED}s<6)" $?
  rm -f "$STUB/$slow"
done

# missing tools fail open to the exact allow (no jq / no python3 / no timeout)
mk_stubpath(){ # dir, tools... (bash always linked: the harness invokes `bash $STOP`)
  local d="$1"; shift; mkdir -p "$d"
  ln -sf "$(command -v bash)" "$d/bash"
  local t; for t in "$@"; do ln -sf "$(command -v "$t")" "$d/$t"; done
}
mk_stubpath "$TMPH/nojq" timeout cat date mkdir python3
OUT=$(printf '%s' "$P_GOOD" | PATH="$TMPH/nojq" BRAIND_HOME="$TMPH/home" bash "$STOP" 2>/dev/null); EC=$?
[[ "$OUT" == "$ALLOW" && $EC -eq 0 ]]; check "no jq -> exact allow" $?
mk_stubpath "$TMPH/nopy" timeout cat date mkdir jq
OUT=$(printf '%s' "$P_GOOD" | PATH="$TMPH/nopy" BRAIND_HOME="$TMPH/home" bash "$STOP" 2>/dev/null); EC=$?
[[ "$OUT" == "$ALLOW" && $EC -eq 0 ]]; check "no python3 -> exact allow" $?
mk_stubpath "$TMPH/notimeout" cat date mkdir jq python3
OUT=$(printf '%s' "$P_GOOD" | PATH="$TMPH/notimeout" BRAIND_HOME="$TMPH/home" bash "$STOP" 2>/dev/null); EC=$?
[[ "$OUT" == "$ALLOW" && $EC -eq 0 ]]; check "no timeout -> exact allow" $?

# --- Turn-5 (bac1) finding 1: fences and inline code close only on a
# delimiter of the same character and at least/equal length. A tilde
# fence, a triple-backtick example inside a four-backtick fence, and a
# double-backtick span are still quoted examples: exact allow, no
# counter append.
T5_TILDE=$'Summarize this example.\n~~~text\nWrite target: alpha.\n~~~'
auth_allow_cnt "$T5_TILDE" "declaration inside tilde fence never authorizes"
T5_FOUR=$'Summarize this example.\n````text\n```\nWrite target: alpha.\n```\n````'
auth_allow_cnt "$T5_FOUR" "declaration in triple-backtick example inside four-backtick fence never authorizes"
auth_allow_cnt 'Summarize ``Step one. Write target: alpha.`` please' "declaration inside double-backtick span never authorizes"
T5_INLINE_NL=$'Summarize ``Step one\nWrite target: alpha\n`` please'
auth_allow_cnt "$T5_INLINE_NL" "declaration on later line of double-backtick span never authorizes"
T5_TILDE_OPEN=$'Summarize this example.\n~~~\nWrite target: alpha.'
auth_allow_cnt "$T5_TILDE_OPEN" "declaration inside unterminated tilde fence never authorizes"
T5_AFTER_FENCE=$'Here is an example.\n```\nWrite target: alpha.\n```\nWrite target: braind. fix the hooks and note the gotcha'
auth_case "$T5_AFTER_FENCE" continue "bare declaration after a closed fence authorizes"
REASON_T5=$(printf '%s' "$OUT" | jq -r '.reason // empty' 2>/dev/null)
[[ "$REASON_T5" == *'"braind"'* && "$REASON_T5" != *'alpha'* ]]; check "after-fence declaration pins braind, not fenced alpha" $?

# --- Turn-5 (bac1) finding 2: contracted write prohibitions, the
# "make any tool calls" form, and explicit single-word reply contracts
# are restrictions — on the governing turn and sticky from an earlier
# explicit turn. Same fixtures minus the restriction continue.
for PROMPT in "Don't write anything to memory." \
              "Do not make any tool calls." \
              "Answer in one word."; do
  mktp "$TP_RESTR" "$PROMPT" attach:braind:OK
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$PROMPT" "$TP_RESTR")"
  expect_allow "turn5 restricted current turn allows: $PROMPT"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "turn5 current-turn restriction appended no counter: $PROMPT" $?
  mktp "$TP_RESTR" "$PROMPT" "user:$BENIGN" attach:braind:OK
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$BENIGN" "$TP_RESTR")"
  expect_allow "turn5 restricted earlier turn stays sticky: $PROMPT"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "turn5 sticky restriction appended no counter: $PROMPT" $?
done
for PROMPT in "Write anything useful to memory and summarize the hooks fix." \
              "Make any tool calls you need and summarize the hooks fix." \
              "Answer in a few words and summarize the hooks fix."; do
  mktp "$TP_RESTR" "$PROMPT" attach:braind:OK
  run_hook "$(pay_in "$BRAINCWD" "$PROMPT" "$TP_RESTR")"
  expect_continue "turn5 fixture minus restriction continues: ${PROMPT:0:34}..."
done

# --- Turn-5 (bac1) finding 3: a contradictory ack never establishes a
# binding — duplicate consumed members, a write no returned attachment
# covers, or a malformed attached list. Prefix coverage (the daemon's
# covers(): exact, or prefix covering itself and nested names) and a
# later whole ack still establish one.
for EV in attachdupwrite:alpha attachdupattached:alpha \
          attachuncovered:alpha attachother:alpha \
          attachbadattached:alpha; do
  mktp "$TP_T3" "$BENIGN" "$EV"
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_T3")"
  expect_allow "turn5 contradictory ack never establishes binding: $EV"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "contradictory ack appended no counter: $EV" $?
done
mktp "$TP_T3" "$BENIGN" attachprefix:plan/braind-hooks
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_T3")"
expect_continue "prefix attachment covering nested write establishes binding"
REASON_T5=$(printf '%s' "$OUT" | jq -r '.reason // empty' 2>/dev/null)
[[ "$REASON_T5" == *'"plan/braind-hooks"'* ]]; check "prefix-covered ack pins nested write" $?
mktp "$TP_T3" "$BENIGN" attachprefixself:plan
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_T3")"
expect_continue "prefix attachment covering itself establishes binding"
mktp "$TP_T3" "$BENIGN" attach:alpha:OK deletedupe:beta
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_T3")"
expect_allow "duplicate deleted member is unprovable and voids the binding"
mktp "$TP_T3" "$BENIGN" attachdupwrite:alpha attach:beta:OK
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_T3")"
expect_continue "later whole ack re-establishes after duplicate-member pseudo-ack"
REASON_T5=$(printf '%s' "$OUT" | jq -r '.reason // empty' 2>/dev/null)
[[ "$REASON_T5" == *'"beta"'* ]]; check "re-established binding pins beta after duplicate pseudo-ack" $?

# --- Turn-5 (bac1) finding 4: an unavailable TOML parser (tomllib
# import shadowed to raise) is not a successfully parsed nameless
# marker. Distinct workspace markers that cannot be compared allow;
# one marker alone needs no comparison and still scopes in.
NOTOML="$TMPH/notoml"; mkdir -p "$NOTOML"
printf 'raise ImportError("blocked for test")\n' > "$NOTOML/tomllib.py"
t5_pair_blocked(){ # name, tomlA, tomlB, authorized, expect, label
  local a="$TMPH/t5p-$1-a" b="$TMPH/t5p-$1-b"
  mkdir -p "$a/.braind" "$b/.braind"
  printf '%s\n' "$2" > "$a/.braind/brain.toml"
  printf '%s\n' "$3" > "$b/.braind/brain.toml"
  local p="Write target: $4. fix the hooks and note the gotcha"
  local t="$TMPH/tp-t5p-$1.jsonl"; mktp "$t" "$p"
  local saved="${PYTHONPATH-}"; export PYTHONPATH="$NOTOML${saved:+:$saved}"
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(PAY "$(jq -n --arg cwd "$NEUTRAL" --arg lui "$p" --arg tp "$t" --arg a "$a" --arg b "$b" '{cwd:$cwd,lastUserInput:$lui,transcriptPath:$tp,workspacePaths:[$a,$b]}')")"
  if [[ -n "$saved" ]]; then export PYTHONPATH="$saved"; else unset PYTHONPATH; fi
  if [[ "$5" == continue ]]; then expect_continue "$6"; else expect_allow "$6"; fi
  if [[ "$5" == allow ]]; then
    [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "parser-blocked pair appended no counter: $6" $?
  fi
}
t5_pair_blocked distinct 'name = "braind"' 'name = "plan--braind-hooks"' alpha allow "parser unavailable: braind vs plan/braind-hooks markers cannot be compared"
t5_pair_blocked samename 'brain = "alpha"' 'brain = "alpha"' alpha allow "parser unavailable: even identical marker names cannot be proven equal"
T5_ONE="$TMPH/t5-one"; mkdir -p "$T5_ONE/.braind"
printf 'name = "braind"\n' > "$T5_ONE/.braind/brain.toml"
T5_ONE_P="Write target: braind. fix the hooks and note the gotcha"
TP_T5ONE="$TMPH/tp-t5one.jsonl"; mktp "$TP_T5ONE" "$T5_ONE_P"
SAVED_PP="${PYTHONPATH-}"; export PYTHONPATH="$NOTOML${SAVED_PP:+:$SAVED_PP}"
run_hook "$(pay_in "$T5_ONE" "$T5_ONE_P" "$TP_T5ONE" | jq -c '.conversationId="conv-t5one"')"
if [[ -n "$SAVED_PP" ]]; then export PYTHONPATH="$SAVED_PP"; else unset PYTHONPATH; fi
expect_continue "parser unavailable with a single marker still scopes in (no comparison needed)"

# --- Turn-5 (bac1) finding 5: shell extraction must not strip a
# trailing newline the payload actually carries. A newline-suffixed
# transcriptPath names a different (missing) file even when the
# unsuffixed file is readable, and a newline-only error is non-empty.
T5_TPNL="$TP_ACK"$'\n'
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$BRAINCWD" "$BENIGN" "$T5_TPNL")"
expect_allow "newline-suffixed transcriptPath (missing file) exact allow"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "newline-suffixed transcriptPath appended no counter" $?
T5_ERRNL=$'\n'
P_T5ERR=$(PAY "$(jq -n --arg cwd "$BRAINCWD" --arg lui "$BENIGN" --arg tp "$TP_ACK" --arg e "$T5_ERRNL" '{cwd:$cwd,lastUserInput:$lui,transcriptPath:$tp,error:$e,workspacePaths:[$cwd]}')")
CNT_BEFORE=$(cnt_lines)
run_hook "$P_T5ERR"
expect_allow "newline-only error is non-empty: exact allow"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "newline-only error appended no counter" $?
P_T5ERRBAD=$(PAY "$(jq -n --arg cwd "$BRAINCWD" --arg lui "$BENIGN" --arg tp "$TP_ACK" '{cwd:$cwd,lastUserInput:$lui,transcriptPath:$tp,error:"bad",workspacePaths:[$cwd]}')")
run_hook "$P_T5ERRBAD"
expect_allow "error bad on otherwise eligible fixture exact allow"
run_hook "$(pay_in "$BRAINCWD" "$BENIGN" "$TP_ACK" | jq -c '.conversationId="conv-nl-control"')"
expect_continue "eligible control for newline-extraction cases continues"

# --- Turn-6 (bac1) finding 1: a fence opened inside a Markdown
# container (list item) still quotes its content, and a four-space-
# indented delimiter inside a top-level fence is content, not a
# closer (CommonMark allows at most three spaces before a closer,
# relative to its container). Both once let a fenced example select
# a durable write target. A genuine declaration after the real
# closer still authorizes, pinning the bare name, not the example.
T6_LIST_FENCE=$'Explain this README example.\n\n- ~~~text\n  Write target: alpha.\n  ~~~'
auth_allow_cnt "$T6_LIST_FENCE" "declaration inside list-item tilde fence never authorizes"
T6_INDENT_CLOSE=$'Explain this README example.\n~~~\n    ~~~\nWrite target: alpha.\n~~~'
auth_allow_cnt "$T6_INDENT_CLOSE" "four-space-indented delimiter inside top-level fence does not close it"
T6_ORDERED_FENCE=$'Explain this README example.\n\n1. ```text\n   Write target: alpha.\n   ```'
auth_allow_cnt "$T6_ORDERED_FENCE" "declaration inside ordered-list fence never authorizes"
T6_AFTER_LIST=$'Explain this README example.\n\n- ~~~text\n  Write target: alpha.\n  ~~~\nWrite target: braind. fix the hooks and note the gotcha'
auth_case "$T6_AFTER_LIST" continue "bare declaration after a closed list-item fence authorizes"
REASON_T6=$(printf '%s' "$OUT" | jq -r '.reason // empty' 2>/dev/null)
[[ "$REASON_T6" == *'"braind"'* && "$REASON_T6" != *'alpha'* ]]; check "after-list-fence declaration pins braind, not fenced alpha" $?
T6_AFTER_INDENT=$'Here is an example.\n~~~\n    ~~~\nstill the example\n~~~\nWrite target: braind. fix the hooks and note the gotcha'
auth_case "$T6_AFTER_INDENT" continue "bare declaration after a fence whose indented delimiter was content authorizes"

# --- Turn-6 (bac1) finding 2: typography and line wrapping do not
# change a prohibition. A curly apostrophe, a line break where a
# space was, and a non-breaking space restrict the governing turn
# and stay sticky from an earlier explicit turn; the same fixtures
# minus the negation continue.
T6_CURLY="Don’t write anything to memory."
T6_WRAPPED=$'Do not make any\ntool calls.'
T6_NBSP=$(printf 'Do not make any\xc2\xa0tool calls.')
t6_i=0
for PROMPT in "$T6_CURLY" "$T6_WRAPPED" "$T6_NBSP"; do
  t6_i=$((t6_i+1))
  mktp "$TP_RESTR" "$PROMPT" attach:braind:OK
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$PROMPT" "$TP_RESTR")"
  expect_allow "turn6 typography/wrapping restricted current turn allows (#$t6_i)"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "turn6 current-turn restriction appended no counter (#$t6_i)" $?
  mktp "$TP_RESTR" "$PROMPT" "user:$BENIGN" attach:braind:OK
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$BENIGN" "$TP_RESTR")"
  expect_allow "turn6 typography/wrapping earlier turn stays sticky (#$t6_i)"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "turn6 sticky restriction appended no counter (#$t6_i)" $?
done
T6_BENIGN_WRAP=$'Make any\ntool calls you need and summarize the hooks fix.'
mktp "$TP_RESTR" "$T6_BENIGN_WRAP" attach:braind:OK
run_hook "$(pay_in "$BRAINCWD" "$T6_BENIGN_WRAP" "$TP_RESTR")"
expect_continue "wrapped fixture minus negation continues"
T6_BENIGN_CURLY="Don’t worry, write anything useful to memory and summarize."
mktp "$TP_RESTR" "$T6_BENIGN_CURLY" attach:braind:OK
run_hook "$(pay_in "$BRAINCWD" "$T6_BENIGN_CURLY" "$TP_RESTR")"
expect_continue "curly-apostrophe fixture without write prohibition continues"

# --- Turn-6 (bac1) finding 3: a newline-suffixed acknowledgement
# target is not silently trimmed into a valid brain name. Segment
# validation is a full match, so a prefix-covered write carrying a
# trailing newline, and a newline-malformed attachment alongside a
# valid exact one, both fail closed with no counter append.
for EV in attachnlwrite:alpha/beta attachnlattached:alpha; do
  mktp "$TP_T3" "$BENIGN" "$EV"
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_T3")"
  expect_allow "turn6 newline-malformed ack never establishes binding: $EV"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "newline-malformed ack appended no counter: $EV" $?
done
mktp "$TP_T3" "$BENIGN" attachprefix:plan/braind-hooks
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_T3" | jq -c '.conversationId="conv-t6-prefix"')"
expect_continue "well-formed prefix-covered ack still establishes (turn6 positive control)"

# --- Turn-6 (bac1) finding 4: two path spellings of the SAME marker
# file (cwd and cwd/.) need no comparison when TOML parsing is
# unavailable. Markers deduplicate by file identity, not path
# string; genuinely distinct markers still allow (turn-5 pair).
T6_ONE="$TMPH/t6-one"; mkdir -p "$T6_ONE/.braind"
printf 'name = "braind"\n' > "$T6_ONE/.braind/brain.toml"
T6_ONE_P="Write target: braind. fix the hooks and note the gotcha"
TP_T6ONE="$TMPH/tp-t6one.jsonl"; mktp "$TP_T6ONE" "$T6_ONE_P"
SAVED_PP="${PYTHONPATH-}"; export PYTHONPATH="$NOTOML${SAVED_PP:+:$SAVED_PP}"
run_hook "$(PAY "$(jq -n --arg cwd "$T6_ONE" --arg lui "$T6_ONE_P" --arg tp "$TP_T6ONE" --arg ws "$T6_ONE/." '{cwd:$cwd,lastUserInput:$lui,transcriptPath:$tp,workspacePaths:[$ws],conversationId:"conv-t6one"}')")"
if [[ -n "$SAVED_PP" ]]; then export PYTHONPATH="$SAVED_PP"; else unset PYTHONPATH; fi
expect_continue "parser unavailable: cwd and cwd/. reach one marker by identity (no comparison)"

# --- Turn-7 (bac1) finding 1: a fence is opaque in the container it
# opened in. A list/blockquote marker that first appears INSIDE a
# top-level fence is literal content, not a closer: stripping the new
# container prefix once turned "- ~~~" / "> ~~~" / "1. ~~~" (and the
# nested "  - ~~~" inside a list-item fence) into the real delimiter
# and let the example's declaration select alpha. A genuine
# declaration after the REAL closer — top-level or in the opening
# container (list indent, repeated '>') — still authorizes, pinning
# the bare name, never the fenced example.
T7_DASH_FENCE=$'Explain this Markdown example.\n~~~markdown\n- ~~~\nWrite target: alpha.\n~~~'
auth_allow_cnt "$T7_DASH_FENCE" "list marker inside top-level fence does not close it"
T7_QUOTE_FENCE=$'Explain this Markdown example.\n~~~markdown\n> ~~~\nWrite target: alpha.\n~~~'
auth_allow_cnt "$T7_QUOTE_FENCE" "blockquote marker inside top-level fence does not close it"
T7_ORDERED_FENCE=$'Explain this Markdown example.\n~~~markdown\n1. ~~~\nWrite target: alpha.\n~~~'
auth_allow_cnt "$T7_ORDERED_FENCE" "ordered marker inside top-level fence does not close it"
T7_BT_FENCE=$'Explain this Markdown example.\n```markdown\n- ```\nWrite target: alpha.\n```'
auth_allow_cnt "$T7_BT_FENCE" "list marker inside top-level backtick fence does not close it"
T7_NESTED_LIST_FENCE=$'Explain this README example.\n\n- ~~~text\n  - ~~~\n  Write target: alpha.\n  ~~~'
auth_allow_cnt "$T7_NESTED_LIST_FENCE" "nested list marker inside list-item fence does not close it"
T7_AFTER_OPAQUE=$'Explain this Markdown example.\n~~~markdown\n- ~~~\nWrite target: alpha.\n~~~\nWrite target: braind. fix the hooks and note the gotcha'
auth_case "$T7_AFTER_OPAQUE" continue "bare declaration after real closer of marker-bearing fence authorizes"
REASON_T7=$(printf '%s' "$OUT" | jq -r '.reason // empty' 2>/dev/null)
[[ "$REASON_T7" == *'"braind"'* && "$REASON_T7" != *'alpha'* ]]; check "after opaque fence declaration pins braind, not fenced alpha" $?
T7_BQ_FENCE=$'> ~~~\n> Write target: alpha.\n> ~~~'
auth_allow_cnt "$T7_BQ_FENCE" "declaration inside blockquote fence never authorizes"
T7_STAR_FENCE=$'Explain this Markdown example.\n~~~markdown\n* ~~~\nWrite target: alpha.\n~~~'
auth_allow_cnt "$T7_STAR_FENCE" "star marker inside top-level fence does not close it"
T7_AFTER_BQ_FENCE=$'> ~~~\n> Write target: alpha.\n> ~~~\nWrite target: braind. fix the hooks and note the gotcha'
auth_case "$T7_AFTER_BQ_FENCE" continue "bare declaration after a closed blockquote fence authorizes"
T7_AFTER_QL_FENCE=$'> - ~~~text\n>   Write target: alpha.\n>   ~~~\nWrite target: braind. fix the hooks and note the gotcha'
auth_case "$T7_AFTER_QL_FENCE" continue "bare declaration after a closed quote-list fence authorizes"
REASON_T7C=$(printf '%s' "$OUT" | jq -r '.reason // empty' 2>/dev/null)
[[ "$REASON_T7C" == *'"braind"'* && "$REASON_T7C" != *'alpha'* ]]; check "after quote-list-fence declaration pins braind, not fenced alpha" $?
T7_AFTER_LQ_FENCE=$'- > ~~~text\n  > Write target: alpha.\n  > ~~~\nWrite target: braind. fix the hooks and note the gotcha'
auth_case "$T7_AFTER_LQ_FENCE" continue "bare declaration after a closed list-quote fence authorizes"
REASON_T7D=$(printf '%s' "$OUT" | jq -r '.reason // empty' 2>/dev/null)
[[ "$REASON_T7D" == *'"braind"'* && "$REASON_T7D" != *'alpha'* ]]; check "after list-quote-fence declaration pins braind, not fenced alpha" $?
REASON_T7B=$(printf '%s' "$OUT" | jq -r '.reason // empty' 2>/dev/null)
[[ "$REASON_T7B" == *'"braind"'* && "$REASON_T7B" != *'alpha'* ]]; check "after blockquote-fence declaration pins braind, not fenced alpha" $?

# --- Turn-7 (bac1) finding 2: Markdown laziness — a paragraph inside
# a blockquote continues on following lines that repeat no '>', so an
# unmarked continuation line is quoted material, not a governing
# declaration (whether or not a later line resumes the '>'). A
# declaration in a separate paragraph after a blank line ends the
# quote and still authorizes.
T7_LAZY=$'> First line of the example.\nWrite target: alpha.\n> Last line of the example.'
auth_allow_cnt "$T7_LAZY" "unmarked continuation line in quoted paragraph never authorizes"
T7_LAZY_CHAIN=$'> First line of the example.\nsecond line of the example\nWrite target: alpha.\n> Last line of the example.'
auth_allow_cnt "$T7_LAZY_CHAIN" "chained unmarked continuation lines in quoted paragraph never authorize"
T7_LAZY_TAIL=$'> First line of the example.\nWrite target: alpha.'
auth_allow_cnt "$T7_LAZY_TAIL" "trailing unmarked continuation line in quoted paragraph never authorizes"
T7_LAZY_LIST=$'> - item first line\nWrite target: alpha.'
auth_allow_cnt "$T7_LAZY_LIST" "unmarked continuation of quoted list-item paragraph never authorizes"
T7_AFTER_QUOTE=$'> First line of the example.\n> Last line of the example.\n\nWrite target: braind. fix the hooks and note the gotcha'
auth_case "$T7_AFTER_QUOTE" continue "declaration in separate paragraph after quote authorizes"
T7_QUOTED_THEN_BARE=$'> Write target: alpha.\n\nWrite target: braind. fix the hooks and note the gotcha'
auth_case "$T7_QUOTED_THEN_BARE" continue "bare declaration after quoted example authorizes"
REASON_T7Q=$(printf '%s' "$OUT" | jq -r '.reason // empty' 2>/dev/null)
[[ "$REASON_T7Q" == *'"braind"'* && "$REASON_T7Q" != *'alpha'* ]]; check "after-quote declaration pins braind, not quoted alpha" $?

# --- Turn-8 (bac1) finding 1: a fence opened inside a blockquote
# ends with its container. Keeping it open across the blank line that
# ended the quote once missed the second fence's opener, treated the
# literal "> ~~~" inside it as the FIRST fence's closer, and let the
# code example's declaration select alpha. A line inside a fence
# that cannot be consumed through the fence's opening frames is a
# container boundary this parser cannot re-establish, so
# declaration-based authorization is suppressed for the whole turn
# (exact allow, no counter). Two fences that each close in their own
# container, or a list fence whose blank code line stays inside it,
# leave a genuine declaration after the real closers eligible.
T8_TWO_FENCE=$'> ~~~text\n> Earlier example.\n\n~~~markdown\n> ~~~\nWrite target: alpha.\n~~~'
auth_allow_cnt "$T8_TWO_FENCE" "second fence example after blockquote fence ended with its container never authorizes"
T8_TWO_FENCE_NOBLANK=$'> ~~~text\n> Earlier example.\n~~~markdown\n> ~~~\nWrite target: alpha.\n~~~'
auth_allow_cnt "$T8_TWO_FENCE_NOBLANK" "unmarked line inside blockquote fence is a container boundary that suppresses declaration authorization"
T8_TWO_FENCE_BT=$'> ```text\n> Earlier example.\n\n```markdown\n> ```\nWrite target: alpha.\n```'
auth_allow_cnt "$T8_TWO_FENCE_BT" "second backtick-fence example after blockquote fence ended never authorizes"
T8_LIST_FENCE_UNINDENTED=$'- ~~~text\nWrite target: alpha.\n  ~~~'
auth_allow_cnt "$T8_LIST_FENCE_UNINDENTED" "unindented line inside list fence is a container boundary that suppresses declaration authorization"
T8_QUOTE_FENCE_THEN_BARE=$'> ~~~text\n> Earlier example.\n\nWrite target: alpha.'
auth_allow_cnt "$T8_QUOTE_FENCE_THEN_BARE" "declaration after a blockquote fence whose container ended without a closer never authorizes"
T8_TWO_FENCE_CLOSED=$'> ~~~text\n> Earlier example.\n> ~~~\n\n~~~markdown\nWrite target: alpha.\n~~~\nWrite target: braind. fix the hooks and note the gotcha'
auth_case "$T8_TWO_FENCE_CLOSED" continue "bare declaration after two fences each closed in their own container authorizes"
REASON_T8=$(printf '%s' "$OUT" | jq -r '.reason // empty' 2>/dev/null)
[[ "$REASON_T8" == *'"braind"'* && "$REASON_T8" != *'alpha'* ]]; check "after two closed fences declaration pins braind, not fenced alpha" $?
T8_LIST_FENCE_BLANK=$'- ~~~text\n  first example line\n\n  Write target: alpha.\n  ~~~\nWrite target: braind. fix the hooks and note the gotcha'
auth_case "$T8_LIST_FENCE_BLANK" continue "bare declaration after list fence with a blank code line authorizes"
REASON_T8B=$(printf '%s' "$OUT" | jq -r '.reason // empty' 2>/dev/null)
[[ "$REASON_T8B" == *'"braind"'* && "$REASON_T8B" != *'alpha'* ]]; check "after blank-containing list fence declaration pins braind, not fenced alpha" $?

# --- Turn-8 (bac1) finding 2: a standalone checklist box and a
# setext-looking line are paragraph continuation text, not blocks
# that end a blockquote. Treating "[x]" as a list marker and "==="
# as a paragraph interrupt once ended quote tracking while the
# declaration was still inside the quoted paragraph (CommonMark
# keeps all three lines in one blockquote paragraph). A blank line
# still ends the quote, and an ATX heading still interrupts it, so a
# genuine declaration after either remains eligible.
T8_CHECKLIST=$'> Copied from the project checklist.\n[x] Reviewed the draft.\nWrite target: alpha.'
auth_allow_cnt "$T8_CHECKLIST" "standalone checklist line does not end quoted paragraph before declaration"
T8_CHECKLIST_OPEN=$'> Copied from the project checklist.\n[ ] Review the draft.\nWrite target: alpha.'
auth_allow_cnt "$T8_CHECKLIST_OPEN" "standalone unchecked checklist line does not end quoted paragraph"
T8_SETEXT_LAZY=$'> Copied from the project checklist.\n===\nWrite target: alpha.'
auth_allow_cnt "$T8_SETEXT_LAZY" "unmarked setext-looking line does not end quoted paragraph before declaration"
T8_SETEXT_FIRST=$'> ===\nWrite target: alpha.'
auth_allow_cnt "$T8_SETEXT_FIRST" "quoted setext-looking first line leaves a paragraph the declaration lazily continues"
T8_DASHES_LAZY=$'> Copied from the project checklist.\n--\nWrite target: alpha.'
auth_allow_cnt "$T8_DASHES_LAZY" "two-dash line is paragraph continuation, not an interrupt of the quoted paragraph"
T8_AFTER_CHECKLIST_QUOTE=$'> Copied from the project checklist.\n> [x] Reviewed the draft.\n\nWrite target: braind. fix the hooks and note the gotcha'
auth_case "$T8_AFTER_CHECKLIST_QUOTE" continue "declaration after blank line ends quoted checklist authorizes"
T8_AFTER_HEADING=$'> Copied example line.\n# Notes\nWrite target: braind. fix the hooks and note the gotcha'
auth_case "$T8_AFTER_HEADING" continue "declaration after an ATX heading ends the quote authorizes"

# --- 4484 turn-1 finding 1: an indeterminate declaration parse is
# NOT "no declaration". A fence whose container ends without a
# closer makes the turn's declaration state unknowable, so it can
# neither authorize a name nor silently drop a genuine declaration
# that would conflict with an acknowledged attach binding: exact
# allow before any counter IO, whichever destination came first.
F1_CONFLICT=$'Write target: project-docs. fix the hooks and note the gotcha\n> ~~~text\n> Earlier example.\n\n~~~markdown\n> ~~~\nWrite target: alpha.\n~~~'
mktp "$TP_T3" "$F1_CONFLICT" attach:team-notes:OK
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$BRAINCWD" "$F1_CONFLICT" "$TP_T3")"
expect_allow "4484 F1: ambiguous fence after a real declaration cannot erase its conflict with the acked attach"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "4484 F1 conflict case appended no counter" $?
F1_AMBIG_ONLY=$'> ~~~text\n> Earlier example.\n\n~~~markdown\n> ~~~\nWrite target: alpha.\n~~~'
mktp "$TP_T3" "$F1_AMBIG_ONLY" attach:braind:OK
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$BRAINCWD" "$F1_AMBIG_ONLY" "$TP_T3")"
expect_allow "4484 F1: indeterminate parse alone cannot rule out a conflict with the acked attach"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "4484 F1 indeterminate case appended no counter" $?
# Positive control: the same genuine declaration + matching ack,
# with the blockquote fence properly closed, continues.
F1_CLOSED=$'Write target: braind. fix the hooks and note the gotcha\n> ~~~text\n> Earlier example.\n> ~~~'
mktp "$TP_T3" "$F1_CLOSED" attach:braind:OK
run_hook "$(pay_in "$BRAINCWD" "$F1_CLOSED" "$TP_T3")"
expect_continue "4484 F1: genuine declaration + matching ack with properly closed fence continues"

# --- 4484 turn-1 finding 2: quoted and preformatted examples still
# qualified. A bare "[x]" inside a blockquote is paragraph TEXT
# (not a list marker), so the quoted paragraph lazily absorbs the
# next unmarked line; an HTML <pre> block is preformatted quoted
# material; a four-space-indented fence delimiter is indented
# code, so the REAL opener on the next line opens (it does not
# close an imaginary fence). A genuine declaration after each
# properly closed block still authorizes, pinning the bare name.
F2_QUOTE_BOX=$'> [x]\nWrite target: alpha.'
auth_allow_cnt "$F2_QUOTE_BOX" "4484 F2: declaration lazily continuing a quoted [x] paragraph never authorizes"
F2_QUOTE_BOX_OPEN=$'> [ ]\nWrite target: alpha.'
auth_allow_cnt "$F2_QUOTE_BOX_OPEN" "4484 F2: declaration lazily continuing a quoted [ ] paragraph never authorizes"
F2_PRE=$'Explain this HTML example.\n<pre>\nWrite target: alpha.\n</pre>'
auth_allow_cnt "$F2_PRE" "4484 F2: declaration inside <pre> block never authorizes"
F2_INDENT_FENCE=$'Explain this README example.\n    ~~~\n~~~\nWrite target: alpha.\n~~~'
auth_allow_cnt "$F2_INDENT_FENCE" "4484 F2: four-space-indented delimiter is code; the real opener fences the declaration"
F2_INDENT_BT=$'Explain this README example.\n    ```\n```\nWrite target: alpha.\n```'
auth_allow_cnt "$F2_INDENT_BT" "4484 F2: four-space-indented backtick delimiter is code; the real opener fences the declaration"
F2_AFTER_PRE=$'Explain this HTML example.\n<pre>\nWrite target: alpha.\n</pre>\nWrite target: braind. fix the hooks and note the gotcha'
auth_case "$F2_AFTER_PRE" continue "4484 F2: bare declaration after a closed <pre> block authorizes"
REASON_F2=$(printf '%s' "$OUT" | jq -r '.reason // empty' 2>/dev/null)
[[ "$REASON_F2" == *'"braind"'* && "$REASON_F2" != *'alpha'* ]]; check "4484 F2 after-<pre> declaration pins braind, not preformatted alpha" $?
F2_AFTER_INDENT_FENCE=$'Explain this README example.\n    ~~~\n~~~\nWrite target: alpha.\n~~~\nWrite target: braind. fix the hooks and note the gotcha'
auth_case "$F2_AFTER_INDENT_FENCE" continue "4484 F2: bare declaration after the real fence (indented delimiter was code) authorizes"
F2_AFTER_QUOTE_BOX=$'> [x]\n\nWrite target: braind. fix the hooks and note the gotcha'
auth_case "$F2_AFTER_QUOTE_BOX" continue "4484 F2: declaration in a separate paragraph after quoted [x] authorizes"
# Same shapes, unenumerated variants: attributed <pre>, a <script>
# raw-text block, a generic HTML block, and a fence inside a real
# task-list item (where "[x]" IS part of the list marker).
F2_PRE_ATTR=$'Explain this HTML example.\n<pre class="sample">\nWrite target: alpha.\n</pre>'
auth_allow_cnt "$F2_PRE_ATTR" "4484 F2: declaration inside attributed <pre> block never authorizes"
F2_SCRIPT=$'Explain this HTML example.\n<script>\nWrite target: alpha.\n</script>'
auth_allow_cnt "$F2_SCRIPT" "4484 F2: declaration inside <script> block never authorizes"
F2_DIV=$'Explain this HTML example.\n<div>\nWrite target: alpha.\n</div>'
auth_allow_cnt "$F2_DIV" "4484 F2: declaration inside generic HTML block never authorizes"
F2_TASK_FENCE=$'Explain this README example.\n\n- [x] ~~~text\n  Write target: alpha.\n  ~~~'
auth_allow_cnt "$F2_TASK_FENCE" "4484 F2: declaration inside task-list-item fence never authorizes"

# --- 4484 turn-1 finding 3: a pretty-printed (multiline) JSON
# Schema in the equals form is ONE argv element; the flag NAME
# must be recognized independently of its value. Real argv array,
# otherwise eligible payload, no counter append.
SCHEMA_MULTI=$'{\n  "type": "object",\n  "properties": {}\n}'
CNT_BEFORE=$(cnt_lines)
AGY_ARGS=(--print x "--json-schema=$SCHEMA_MULTI")
run_hook "$P_BRAIN_BENIGN"
expect_allow "4484 F3: multiline schema in one --json-schema= argv element allows"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "4484 F3 multiline equals schema appended no counter" $?
AGY_ARGS=(--print x "-json-schema=$SCHEMA_MULTI")
run_hook "$P_BRAIN_BENIGN"
expect_allow "4484 F3: multiline schema in one -json-schema= argv element allows"
AGY_ARGS=(--print x --json-schema "$SCHEMA_MULTI")
run_hook "$P_BRAIN_BENIGN"
expect_allow "4484 F3: multiline schema as a separate argv element allows"
AGY_ARGS=(--print test)
run_hook "$(printf '%s' "$P_BRAIN_BENIGN" | jq -c '.conversationId="conv-4484f3-text"')"
expect_continue "4484 F3: same payload in text mode continues (argv-array control)"

# --- 4484 turn-1 finding 4: qualified format requests and
# prohibitions on FURTHER tool use restrict, in the governing turn
# and sticky from an earlier explicit turn — each with an
# otherwise eligible acked destination and no counter append.
for PROMPT in "Return valid JSON." \
              "Return a valid JSON object." \
              "Respond with well-formed XML." \
              "Do not use any more tools." \
              "Do not make any more tool calls." \
              "No more tools."; do
  mktp "$TP_RESTR" "$PROMPT" attach:braind:OK
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$PROMPT" "$TP_RESTR")"
  expect_allow "4484 F4 restricted current turn allows: $PROMPT"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "4484 F4 current turn appended no counter: $PROMPT" $?
  mktp "$TP_RESTR" "$PROMPT" "user:$BENIGN" attach:braind:OK
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$BENIGN" "$TP_RESTR")"
  expect_allow "4484 F4 earlier turn stays sticky: $PROMPT"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "4484 F4 sticky turn appended no counter: $PROMPT" $?
done
mktp "$TP_RESTR" "Use any tools you need and return a summary of the hooks fix." attach:braind:OK
run_hook "$(pay_in "$BRAINCWD" "Use any tools you need and return a summary of the hooks fix." "$TP_RESTR")"
expect_continue "4484 F4: same shape minus prohibition/qualification continues"

# --- 4484 turn-1 finding 5: duplicate JSON members in transcript
# records (and in serialized tool arguments) are ambiguity, not
# last-wins data. A USER_EXPLICIT source overwritten by a second
# source member must not make an earlier restricted turn vanish
# ahead of an otherwise eligible later turn.
TP_DUP="$TMPH/tp-dup4484.jsonl"
mktp "$TMPH/tp-dup4484-tail.jsonl" "$BENIGN" attach:braind:OK
{ printf '%s\n' '{"step_index":0,"source":"USER_EXPLICIT","source":"SYSTEM_SDK","type":"USER_INPUT","status":"DONE","content":"<USER_REQUEST>\nDo not use tools in this session.\n</USER_REQUEST>"}'
  cat "$TMPH/tp-dup4484-tail.jsonl"
} > "$TP_DUP"
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$BRAINCWD" "$BENIGN" "$TP_DUP")"
expect_allow "4484 F5: duplicate source member hiding an earlier restricted turn allows"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "4484 F5 duplicate-source case appended no counter" $?
TP_DUPARGS="$TMPH/tp-dupargs4484.jsonl"
python3 - "$TP_DUPARGS" "$BENIGN" <<'PY'
import json, sys
out, prompt = sys.argv[1], sys.argv[2]
args_str = ('{"ServerName":"other","ServerName":"brains",'
            '"ToolName":"attach","Arguments":{"brains":["braind"],'
            '"write":"braind"}}')
recs = [
    {"step_index": 0, "source": "USER_EXPLICIT", "type": "USER_INPUT",
     "status": "DONE",
     "content": "<USER_REQUEST>\n" + prompt + "\n</USER_REQUEST>"},
    {"step_index": 1, "source": "MODEL", "type": "PLANNER_RESPONSE",
     "status": "DONE", "content": "",
     "tool_calls": [{"name": "call_mcp_tool", "args": args_str}]},
    {"step_index": 2, "source": "MODEL", "type": "GENERIC",
     "status": "DONE",
     "content": "Created At: 2026-11-27T00:00:00Z\n"
                + json.dumps({"attached": ["braind"], "write": "braind"})},
    {"step_index": 3, "source": "MODEL", "type": "PLANNER_RESPONSE",
     "status": "DONE", "content": "done"},
]
open(out, "w").write("\n".join(json.dumps(r) for r in recs) + "\n")
PY
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_DUPARGS")"
expect_allow "4484 F5: duplicate member in serialized tool arguments never establishes scope/binding"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "4484 F5 duplicate-args case appended no counter" $?

# --- 4484 turn-2 finding 1: a closed INLINE HTML element on its own
# line is paragraph content in CommonMark, not an HTML block. The
# generic-block treatment discarded the genuine declaration after
# it, erasing its conflict with a different acked attach binding
# (and, with a matching binding, let the ack stand on a parse that
# never established the declaration was bare). Destination binding
# requires an UNAMBIGUOUS plain declaration: unsupported HTML
# context is indeterminate, so the whole turn allows before any
# counter IO, whichever destination the ack names.
T2F1_INLINE=$'Press this key.\n<kbd>Enter</kbd>\nWrite target: project-docs.'
mktp "$TP_T3" "$T2F1_INLINE" attach:team-notes:OK
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$BRAINCWD" "$T2F1_INLINE" "$TP_T3")"
expect_allow "4484 t2 F1: inline-HTML line cannot hide a conflicting genuine declaration from the acked attach"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "4484 t2 F1 conflict case appended no counter" $?
T2F1_INLINE_MATCH=$'Press this key.\n<span>Enter</span>\nWrite target: braind. fix the hooks and note the gotcha'
mktp "$TP_T3" "$T2F1_INLINE_MATCH" attach:braind:OK
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$BRAINCWD" "$T2F1_INLINE_MATCH" "$TP_T3")"
expect_allow "4484 t2 F1: inline-HTML context is indeterminate even when declaration and ack agree"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "4484 t2 F1 matching case appended no counter" $?
# Positive control: inline HTML INSIDE a prose line obscures no
# block structure — the plain declaration after it still binds.
T2F1_INLINE_PROSE=$'Press <kbd>Enter</kbd> to continue.\nWrite target: braind. fix the hooks and note the gotcha'
auth_case "$T2F1_INLINE_PROSE" continue "4484 t2 F1: plain declaration after inline HTML inside a prose line authorizes"

# --- 4484 turn-2 finding 2: hidden and preformatted examples in
# contexts the block parser does not establish still supplied
# destinations: a multiline HTML comment (which runs to "-->",
# across any blank lines, not to the next blank), a <pre> example
# inside a list item (raw HTML in a container is unsupported
# context: indeterminate), and an indented code block whose
# indent is a space followed by a tab (four columns once tabs
# advance to the next multiple of four, not literal "    "/"\t").
T2F2_COMMENT=$'Review this draft.\n<!--\n\nWrite target: project-docs.\n-->'
auth_allow_cnt "$T2F2_COMMENT" "4484 t2 F2: declaration inside a multiline HTML comment never authorizes"
T2F2_LIST_PRE=$'Explain this example.\n- <pre>\n  Write target: project-docs.\n  </pre>'
auth_allow_cnt "$T2F2_LIST_PRE" "4484 t2 F2: declaration inside a list-item <pre> example never authorizes"
T2F2_OLIST_PRE=$'Explain this example.\n1. <pre>\n   Write target: project-docs.\n   </pre>'
auth_allow_cnt "$T2F2_OLIST_PRE" "4484 t2 F2: declaration inside an ordered-list <pre> example never authorizes"
T2F2_SPACETAB=$'Explain this example.\n\n \tWrite target: project-docs.'
auth_allow_cnt "$T2F2_SPACETAB" "4484 t2 F2: space-then-tab indented code declaration never authorizes"
T2F2_2SPACETAB=$'Explain this example.\n\n  \tWrite target: project-docs.'
auth_allow_cnt "$T2F2_2SPACETAB" "4484 t2 F2: two-spaces-then-tab indented code declaration never authorizes"
# Same rule, unenumerated contexts: raw HTML nested in other
# containers or opened mid-line is likewise unestablished.
T2F2_LIST_DIV=$'Explain this example.\n- <div>\n  Write target: project-docs.\n  </div>'
auth_allow_cnt "$T2F2_LIST_DIV" "4484 t2 F2: declaration inside a list-item <div> example never authorizes"
T2F2_LIST_COMMENT=$'Explain this example.\n- <!--\n  Write target: project-docs.\n  -->'
auth_allow_cnt "$T2F2_LIST_COMMENT" "4484 t2 F2: declaration inside a list-item HTML comment never authorizes"
T2F2_MIDLINE_PRE=$'Explain the <pre> element.\nWrite target: project-docs.'
auth_allow_cnt "$T2F2_MIDLINE_PRE" "4484 t2 F2: mid-line raw-text opener makes the turn indeterminate"
# Positive control: an established top-level comment ends at its
# "-->"; the plain declaration after it binds, pinning the bare
# name and never the hidden one.
T2F2_AFTER_COMMENT=$'Review this draft.\n<!--\nWrite target: project-docs.\n-->\nWrite target: braind. fix the hooks and note the gotcha'
auth_case "$T2F2_AFTER_COMMENT" continue "4484 t2 F2: bare declaration after a closed HTML comment authorizes"
REASON_T2F2=$(printf '%s' "$OUT" | jq -r '.reason // empty' 2>/dev/null)
[[ "$REASON_T2F2" == *'"braind"'* && "$REASON_T2F2" != *'project-docs'* ]]; check "4484 t2 F2 after-comment declaration pins braind, not hidden project-docs" $?

# --- 4484 turn-2 finding 3: explicit output-format labels,
# result-as-format requests, and write prohibitions phrased with
# "make" restrict like every other RESTRICTED form — in the
# governing turn and sticky from an earlier explicit turn, each
# with an otherwise eligible acked destination, no counter.
for PROMPT in "Output format: JSON." \
              "Return the result as JSON." \
              "Do not make any writes." \
              "Response format: YAML." \
              "Return the answer in XML." \
              "Never make any writes." \
              "Format: JSON." \
              "Output format = JSON." \
              "Give the output as YAML." \
              "Don't make writes."; do
  mktp "$TP_RESTR" "$PROMPT" attach:braind:OK
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$PROMPT" "$TP_RESTR")"
  expect_allow "4484 t2 F3 restricted current turn allows: $PROMPT"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "4484 t2 F3 current turn appended no counter: $PROMPT" $?
  mktp "$TP_RESTR" "$PROMPT" "user:$BENIGN" attach:braind:OK
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$BENIGN" "$TP_RESTR")"
  expect_allow "4484 t2 F3 earlier turn stays sticky: $PROMPT"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "4484 t2 F3 sticky turn appended no counter: $PROMPT" $?
done
mktp "$TP_RESTR" "Discuss the output format, make any writes the fix needs, and return a summary." attach:braind:OK
run_hook "$(pay_in "$BRAINCWD" "Discuss the output format, make any writes the fix needs, and return a summary." "$TP_RESTR")"
expect_continue "4484 t2 F3: format/writes discussion without a label or prohibition continues"

# --- 4484 turn-2 finding 4: an unparseable serialized MCP call is
# NOT a recognized unrelated call. With duplicate members in the
# serialized args the call's effect (a detach?) cannot be
# established, so a previously acked binding does not survive it:
# exact allow on the ambiguous transcript, acked result or not,
# and no counter append. A serialized call that parses cleanly
# and names another server IS recognized-unrelated and leaves
# the binding untouched.
TP_T2AMB="$TMPH/tp-t2amb.jsonl"
TP_T2AMB_UNACKED="$TMPH/tp-t2amb-unacked.jsonl"
TP_T2AMB_BADJSON="$TMPH/tp-t2amb-badjson.jsonl"
TP_T2AMB_ARRAY="$TMPH/tp-t2amb-array.jsonl"
TP_T2OTHER="$TMPH/tp-t2other.jsonl"
python3 - "$TP_T2AMB" "$TP_T2AMB_UNACKED" "$TP_T2AMB_BADJSON" "$TP_T2AMB_ARRAY" "$TP_T2OTHER" "$BENIGN" <<'PY'
import json, sys
amb_out, unacked_out, badjson_out, array_out, other_out, prompt = \
    sys.argv[1:7]
ack = json.dumps({"attached": ["braind"], "write": "braind"})
detach_ack = json.dumps({"attached": [], "write": None})
meta = "Created At: 2026-11-27T00:00:00Z\n"
def recs(second_args, second_result):
    out = [
        {"step_index": 0, "source": "USER_EXPLICIT", "type": "USER_INPUT",
         "status": "DONE",
         "content": "<USER_REQUEST>\n" + prompt + "\n</USER_REQUEST>"},
        {"step_index": 1, "source": "MODEL", "type": "PLANNER_RESPONSE",
         "status": "DONE", "content": "",
         "tool_calls": [{"name": "call_mcp_tool", "args": {
             "ServerName": "brains", "ToolName": "attach",
             "Arguments": {"brains": ["braind"], "write": "braind"}}}]},
        {"step_index": 2, "source": "MODEL", "type": "GENERIC",
         "status": "DONE", "content": meta + ack},
        {"step_index": 3, "source": "MODEL", "type": "PLANNER_RESPONSE",
         "status": "DONE", "content": "",
         "tool_calls": [{"name": "call_mcp_tool", "args": second_args}]},
    ]
    if second_result is not None:
        out.append({"step_index": 4, "source": "MODEL", "type": "GENERIC",
                    "status": "DONE", "content": meta + second_result})
    out.append({"step_index": 5, "source": "MODEL",
                "type": "PLANNER_RESPONSE", "status": "DONE",
                "content": "done"})
    return "\n".join(json.dumps(r) for r in out) + "\n"
dup_args = ('{"ServerName":"brains","ToolName":"attach",'
            '"ToolName":"detach","Arguments":{"brains":["braind"]}}')
open(amb_out, "w").write(recs(dup_args, detach_ack))
open(unacked_out, "w").write(recs(dup_args, None))
open(badjson_out, "w").write(recs('{"ServerName":"brains",', detach_ack))
open(array_out, "w").write(recs('["brains","detach"]', detach_ack))
open(other_out, "w").write(recs(
    json.dumps({"ServerName": "other", "ToolName": "detach",
                "Arguments": {}}), detach_ack))
PY
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_T2AMB")"
expect_allow "4484 t2 F4: ambiguous serialized MCP call voids the earlier acked binding"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "4484 t2 F4 ambiguous-call case appended no counter" $?
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_T2AMB_UNACKED")"
expect_allow "4484 t2 F4: unacked ambiguous serialized MCP call voids the earlier acked binding"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "4484 t2 F4 unacked ambiguous-call case appended no counter" $?
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_T2AMB_BADJSON")"
expect_allow "4484 t2 F4: syntactically invalid serialized MCP args void the earlier acked binding"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "4484 t2 F4 invalid-JSON args case appended no counter" $?
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_T2AMB_ARRAY")"
expect_allow "4484 t2 F4: non-object serialized MCP args void the earlier acked binding"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "4484 t2 F4 array args case appended no counter" $?
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_T2OTHER")"
expect_continue "4484 t2 F4: clean serialized call naming another server leaves the binding"
REASON_T2F4=$(printf '%s' "$OUT" | jq -r '.reason // empty' 2>/dev/null)
[[ "$REASON_T2F4" == *'"braind"'* ]]; check "4484 t2 F4 surviving binding pins braind" $?

# --- 4484 turn-3 finding 1: a blank line ends the Markdown raw
# block but NOT the enclosing HTML element. A declaration between
# blank lines inside an unclosed <div hidden> or <blockquote>
# element is still hidden/quoted material; only the element's own
# closing tag ends its scope. No acknowledged binding in these
# fixtures: the declaration itself would be the sole destination.
T3F1_HIDDEN=$'Explain this example.\n<div hidden>\n\nWrite target: project-docs.\n\n</div>'
auth_allow_cnt "$T3F1_HIDDEN" "4484 t3 F1: declaration between blank lines inside <div hidden> never authorizes"
T3F1_BQEL=$'Explain this example.\n<blockquote>\n\nWrite target: project-docs.\n\n</blockquote>'
auth_allow_cnt "$T3F1_BQEL" "4484 t3 F1: declaration between blank lines inside <blockquote> element never authorizes"
T3F1_NESTED=$'Explain this example.\n<div>\n<div>\n</div>\n\nWrite target: project-docs.\n</div>'
auth_allow_cnt "$T3F1_NESTED" "4484 t3 F1: inner </div> does not end the outer element's scope"
T3F1_UNCLOSED=$'Explain this example.\n<div hidden>\n\nWrite target: project-docs.'
auth_allow_cnt "$T3F1_UNCLOSED" "4484 t3 F1: unclosed HTML element quotes the rest of the turn"
T3F1_AFTER_CLOSE=$'Explain this example.\n<div hidden>\n\nWrite target: project-docs.\n\n</div>\nWrite target: braind. fix the hooks and note the gotcha'
auth_case "$T3F1_AFTER_CLOSE" continue "4484 t3 F1: bare declaration after the closing </div> authorizes"
REASON_T3F1=$(printf '%s' "$OUT" | jq -r '.reason // empty' 2>/dev/null)
[[ "$REASON_T3F1" == *'"braind"'* && "$REASON_T3F1" != *'project-docs'* ]]; check "4484 t3 F1 after-close declaration pins braind, not hidden project-docs" $?
T3F1_AFTER_VOID=$'Explain this example.\n<hr>\n\nWrite target: braind. fix the hooks and note the gotcha'
auth_case "$T3F1_AFTER_VOID" continue "4484 t3 F1: void <hr> element leaves no open scope, later declaration authorizes"

# --- 4484 turn-3 finding 2: Markdown structural whitespace is
# space/tab only. A U+00A0 after a fence delimiter is literal
# content, not a closer tail; a U+00A0-only line is not a blank
# line and so does not end a blockquote paragraph; a declaration
# joined by U+00A0 is not a plain declaration. Paired ordinary-
# space/blank controls keep binding, with counter behavior.
NBSP_T3=$(printf '\xc2\xa0')
T3F2_FENCE_NBSP=$'Explain this README example.\n~~~\n~~~'"$NBSP_T3"$'\nWrite target: project-docs.\n~~~'
auth_allow_cnt "$T3F2_FENCE_NBSP" "4484 t3 F2: fence delimiter followed by U+00A0 does not close the fence"
T3F2_FENCE_SPACE=$'Explain this README example.\n~~~\nWrite target: alpha.\n~~~ \nWrite target: braind. fix the hooks and note the gotcha'
auth_case "$T3F2_FENCE_SPACE" continue "4484 t3 F2: fence delimiter followed by an ordinary space closes the fence"
T3F2_QUOTE_NBSP=$'> Step one.\n'"$NBSP_T3"$'\nWrite target: project-docs.'
auth_allow_cnt "$T3F2_QUOTE_NBSP" "4484 t3 F2: U+00A0-only line does not end the quoted paragraph"
T3F2_QUOTE_BLANK=$'> Step one.\n\nWrite target: braind. fix the hooks and note the gotcha'
auth_case "$T3F2_QUOTE_BLANK" continue "4484 t3 F2: ordinary blank line ends the quoted paragraph"
T3F2_DECL_NBSP="Write target:${NBSP_T3}project-docs. fix the hooks and note the gotcha"
auth_allow_cnt "$T3F2_DECL_NBSP" "4484 t3 F2: declaration value joined by U+00A0 is not a plain declaration"

# --- 4484 turn-3 finding 3: inline Markdown formatting does not
# change the visible wording of a restriction. Emphasis/code-span
# forms of the same format label or write prohibition restrict
# in the governing turn and sticky from an earlier explicit turn,
# each with an otherwise eligible acked destination, no counter.
for PROMPT in "Output format: **JSON**." \
              'Output format: `JSON`.' \
              "Do **not** make any writes." \
              "**Output format:** JSON." \
              "Output format: __JSON__." \
              "Do _not_ make any writes." \
              "Do *not* use tools."; do
  mktp "$TP_RESTR" "$PROMPT" attach:braind:OK
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$PROMPT" "$TP_RESTR")"
  expect_allow "4484 t3 F3 formatted restriction current turn allows: $PROMPT"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "4484 t3 F3 current turn appended no counter: $PROMPT" $?
  mktp "$TP_RESTR" "$PROMPT" "user:$BENIGN" attach:braind:OK
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$BENIGN" "$TP_RESTR")"
  expect_allow "4484 t3 F3 formatted restriction earlier turn stays sticky: $PROMPT"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "4484 t3 F3 sticky turn appended no counter: $PROMPT" $?
done
mktp "$TP_RESTR" "Discuss the **output format**, make any writes the fix needs, and return a summary." attach:braind:OK
run_hook "$(pay_in "$BRAINCWD" "Discuss the **output format**, make any writes the fix needs, and return a summary." "$TP_RESTR")"
expect_continue "4484 t3 F3: formatted format/writes discussion without a label or prohibition continues"

# --- 4484 turn-3 finding 4: native and serialized MCP arguments
# take the SAME validation path. A call_mcp_tool whose arguments
# cannot identify a recognized unrelated call (a native non-object,
# a brains call with no ToolName, no ServerName at all) is
# ambiguous: no earlier acked binding survives it, exact allow,
# no counter. A clean call naming another server is recognized-
# unrelated in either representation and leaves the binding.
TP_T3_NATIVE_ARR="$TMPH/tp-t3-native-arr.jsonl"
TP_T3_NATIVE_NULL="$TMPH/tp-t3-native-null.jsonl"
TP_T3_SER_NOTOOL="$TMPH/tp-t3-ser-notool.jsonl"
TP_T3_NATIVE_NOTOOL="$TMPH/tp-t3-native-notool.jsonl"
TP_T3_SER_NOSRV="$TMPH/tp-t3-ser-nosrv.jsonl"
TP_T3_NATIVE_OTHER="$TMPH/tp-t3-native-other.jsonl"
TP_T3_NATIVE_OTHER_NOTOOL="$TMPH/tp-t3-native-other-notool.jsonl"
python3 - "$TP_T3_NATIVE_ARR" "$TP_T3_NATIVE_NULL" "$TP_T3_SER_NOTOOL" "$TP_T3_NATIVE_NOTOOL" "$TP_T3_SER_NOSRV" "$TP_T3_NATIVE_OTHER" "$TP_T3_NATIVE_OTHER_NOTOOL" "$BENIGN" <<'PY'
import json, sys
arr_out, null_out, ser_notool_out, native_notool_out, ser_nosrv_out, \
    native_other_out, native_other_notool_out, prompt = sys.argv[1:9]
ack = json.dumps({"attached": ["braind"], "write": "braind"})
meta = "Created At: 2026-11-27T00:00:00Z\n"
def recs(second_args):
    out = [
        {"step_index": 0, "source": "USER_EXPLICIT", "type": "USER_INPUT",
         "status": "DONE",
         "content": "<USER_REQUEST>\n" + prompt + "\n</USER_REQUEST>"},
        {"step_index": 1, "source": "MODEL", "type": "PLANNER_RESPONSE",
         "status": "DONE", "content": "",
         "tool_calls": [{"name": "call_mcp_tool", "args": {
             "ServerName": "brains", "ToolName": "attach",
             "Arguments": {"brains": ["braind"], "write": "braind"}}}]},
        {"step_index": 2, "source": "MODEL", "type": "GENERIC",
         "status": "DONE", "content": meta + ack},
        {"step_index": 3, "source": "MODEL", "type": "PLANNER_RESPONSE",
         "status": "DONE", "content": "",
         "tool_calls": [{"name": "call_mcp_tool", "args": second_args}]},
        {"step_index": 4, "source": "MODEL", "type": "PLANNER_RESPONSE",
         "status": "DONE", "content": "done"},
    ]
    return "\n".join(json.dumps(r) for r in out) + "\n"
open(arr_out, "w").write(recs([]))
open(null_out, "w").write(recs(None))
open(ser_notool_out, "w").write(recs(
    '{"ServerName":"brains","Arguments":{"brains":["braind"]}}'))
open(native_notool_out, "w").write(recs(
    {"ServerName": "brains", "Arguments": {"brains": ["braind"]}}))
open(ser_nosrv_out, "w").write(recs(
    '{"ToolName":"detach","Arguments":{"brains":["braind"]}}'))
open(native_other_out, "w").write(recs(
    {"ServerName": "other", "ToolName": "detach", "Arguments": {}}))
open(native_other_notool_out, "w").write(recs({"ServerName": "other"}))
PY
for TP_T3AMB in "$TP_T3_NATIVE_ARR" "$TP_T3_NATIVE_NULL" "$TP_T3_SER_NOTOOL" "$TP_T3_NATIVE_NOTOOL" "$TP_T3_SER_NOSRV"; do
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_T3AMB")"
  expect_allow "4484 t3 F4: malformed MCP call voids the earlier acked binding ($TP_T3AMB)"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "4484 t3 F4 malformed-call case appended no counter ($TP_T3AMB)" $?
done
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_T3_NATIVE_OTHER")"
expect_continue "4484 t3 F4: clean native call naming another server leaves the binding"
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_T3_NATIVE_OTHER_NOTOOL")"
expect_continue "4484 t3 F4: native call naming another server is unrelated even without ToolName"

# --- 4484 turn-4 finding 1: literal comparison signs are visible
# text, not an HTML tag. The t3 visible-text preprocessing removed
# everything between "<" and ">" and erased a plain (or formatted)
# restriction standing between two comparisons, in the governing
# turn and sticky from an earlier one. Restrictions are checked on
# the original typography-normalized text as well as the visible
# form, so formatting can add a match but never erase one.
for PROMPT in "Check whether x < 5. Do not use tools. Also check whether y > 3." \
              "Check whether x < 5. Return JSON. Also check whether y > 3." \
              "Check whether x < 5. Do **not** use tools. Also check whether y > 3."; do
  mktp "$TP_RESTR" "$PROMPT" attach:braind:OK
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$PROMPT" "$TP_RESTR")"
  expect_allow "4484 t4 F1 restriction between comparisons allows: $PROMPT"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "4484 t4 F1 current turn appended no counter: $PROMPT" $?
  mktp "$TP_RESTR" "$PROMPT" "user:$BENIGN" attach:braind:OK
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$BENIGN" "$TP_RESTR")"
  expect_allow "4484 t4 F1 restriction between comparisons stays sticky: $PROMPT"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "4484 t4 F1 sticky turn appended no counter: $PROMPT" $?
done
mktp "$TP_RESTR" "Check whether x < 5 and y > 3, fix the hooks, and note the gotcha." attach:braind:OK
run_hook "$(pay_in "$BRAINCWD" "Check whether x < 5 and y > 3, fix the hooks, and note the gotcha." "$TP_RESTR")"
expect_continue "4484 t4 F1: comparisons without a restriction continue"

# --- 4484 turn-4 finding 2: tag names inside HTML comments (or
# attribute values) are not tags and must not move element depth,
# in either direction: a comment "</div>" must not end a hidden
# element early, and a comment "<div>" must not keep it open past
# its real closing tag and hide a genuine conflicting declaration.
T4F2_COMMENT_CLOSE=$'Explain this example.\n<div hidden>\n<!-- </div> -->\nWrite target: project-docs.\n</div>'
auth_allow_cnt "$T4F2_COMMENT_CLOSE" "4484 t4 F2: </div> inside a comment does not end the hidden element"
T4F2_COMMENT_CLOSE_ML=$'Explain this example.\n<div hidden>\n<!-- note\n</div>\nstill hidden -->\nWrite target: project-docs.\n</div>'
auth_allow_cnt "$T4F2_COMMENT_CLOSE_ML" "4484 t4 F2: </div> inside a multiline comment does not end the hidden element"
T4F2_ATTR_CLOSE=$'Explain this example.\n<div hidden data-note="</div>">\n\nWrite target: project-docs.\n</div>'
auth_allow_cnt "$T4F2_ATTR_CLOSE" "4484 t4 F2: </div> inside an attribute value does not end the hidden element"
T4F2_COMMENT_OPEN=$'Explain this example.\n<div hidden>\n<!-- <div> -->\nWrite target: hidden-brain.\n</div>\nWrite target: project-docs.'
mktp "$TP_T3" "$T4F2_COMMENT_OPEN" attach:team-notes:OK
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$BRAINCWD" "$T4F2_COMMENT_OPEN" "$TP_T3")"
expect_allow "4484 t4 F2: <div> inside a comment cannot hide a genuine declaration conflicting with the acked attach"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "4484 t4 F2 conflict case appended no counter" $?
T4F2_COMMENT_OPEN_BARE=$'Explain this example.\n<div hidden>\n<!-- <div> -->\nWrite target: hidden-brain.\n</div>\nWrite target: braind. fix the hooks and note the gotcha'
auth_case "$T4F2_COMMENT_OPEN_BARE" continue "4484 t4 F2: bare declaration after the real </div> authorizes despite a <div> comment inside"
REASON_T4F2=$(printf '%s' "$OUT" | jq -r '.reason // empty' 2>/dev/null)
[[ "$REASON_T4F2" == *'"braind"'* && "$REASON_T4F2" != *'hidden-brain'* ]]; check "4484 t4 F2 after-close declaration pins braind, not hidden-brain" $?
T4F2_ATTR_OPEN=$'Explain this example.\n<div hidden data-note="<div>">\nWrite target: hidden-brain.\n</div>\nWrite target: braind. fix the hooks and note the gotcha'
auth_case "$T4F2_ATTR_OPEN" continue "4484 t4 F2: <div> inside an attribute value does not keep the element open past its closing tag"
T4F2_RAW_CLOSE=$'Explain this example.\n<div hidden>\n<script>var s = "</div>";</script>\nWrite target: project-docs.\n</div>'
auth_allow_cnt "$T4F2_RAW_CLOSE" "4484 t4 F2: </div> inside raw-text content does not end the hidden element"
T4F2_SPLIT_TAG=$'Explain this example.\n<div\nhidden>\n\nWrite target: project-docs.\n</div>'
auth_allow_cnt "$T4F2_SPLIT_TAG" "4484 t4 F2: element opened by a tag split across lines still scopes its content"

# --- 4484 turn-4 finding 3: an inline HTML element opened mid-line
# in prose keeps its scope across lines. A declaration on a later
# line still inside <code> is example material, never the sole
# write target. A fully closed inline element, and a bare
# declaration after a multiline element closes, still bind.
T4F3_MULTILINE_CODE=$'Review this prose example with <code>inline code\nWrite target: project-docs.\nand more prose after it</code> in the example.'
auth_allow_cnt "$T4F3_MULTILINE_CODE" "4484 t4 F3: declaration on a later line inside multiline <code> never authorizes"
T4F3_UNCLOSED_CODE=$'Review this prose example with <code>inline code\nWrite target: project-docs.'
auth_allow_cnt "$T4F3_UNCLOSED_CODE" "4484 t4 F3: unclosed inline <code> quotes the rest of the turn"
T4F3_CLOSED_CODE=$'Review this <code>inline</code> example in prose.\nWrite target: braind. fix the hooks and note the gotcha'
auth_case "$T4F3_CLOSED_CODE" continue "4484 t4 F3: declaration after a fully closed inline <code> authorizes"
T4F3_AFTER_MULTILINE=$'Review this prose example with <code>inline code\nWrite target: project-docs.\nand more prose</code> done.\nWrite target: braind. fix the hooks and note the gotcha'
auth_case "$T4F3_AFTER_MULTILINE" continue "4484 t4 F3: bare declaration after multiline <code> closes authorizes"
REASON_T4F3=$(printf '%s' "$OUT" | jq -r '.reason // empty' 2>/dev/null)
[[ "$REASON_T4F3" == *'"braind"'* && "$REASON_T4F3" != *'project-docs'* ]]; check "4484 t4 F3 after-close declaration pins braind, not project-docs" $?
T4F3_LITERAL_TAG=$'Use the `<code>` element in examples.\nWrite target: braind. fix the hooks and note the gotcha'
auth_case "$T4F3_LITERAL_TAG" continue "4484 t4 F3: tag name inside a backtick code span opens no inline element"
T4F3_BLANK_INSIDE=$'Review this prose example with <code>inline code\n\nWrite target: project-docs.\n</code> done.'
mktp "$TP_T3" "$T4F3_BLANK_INSIDE" attach:team-notes:OK
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$BRAINCWD" "$T4F3_BLANK_INSIDE" "$TP_T3")"
expect_allow "4484 t4 F3: paragraph break inside an inline element is indeterminate even against an acked attach"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "4484 t4 F3 blank-inside case appended no counter" $?

# --- 4484 turn-4 finding 4: a word-internal apostrophe does not
# close a single-quoted span (the same rule that keeps it from
# opening one). A contraction inside quoted prose must not expose
# the example declaration after it, curly or straight; a genuine
# declaration after the closing quote still binds.
auth_allow_cnt "Review this quotation: ‘It’s a template. Write target: project-docs. End of template.’" "4484 t4 F4: curly apostrophe inside quoted prose does not expose the example declaration"
auth_allow_cnt "Review this quotation: 'It's a template. Write target: project-docs. End of template.'" "4484 t4 F4: straight apostrophe inside quoted prose does not expose the example declaration"
T4F4_AFTER_CURLY=$'Review this quotation: ‘It’s a template. Write target: project-docs. End of template.’\nWrite target: braind. fix the hooks and note the gotcha'
auth_case "$T4F4_AFTER_CURLY" continue "4484 t4 F4: genuine declaration after the curly quote authorizes"
REASON_T4F4=$(printf '%s' "$OUT" | jq -r '.reason // empty' 2>/dev/null)
[[ "$REASON_T4F4" == *'"braind"'* && "$REASON_T4F4" != *'project-docs'* ]]; check "4484 t4 F4 after-quote declaration pins braind, not project-docs" $?
T4F4_AFTER_STRAIGHT=$'Review this quotation: \'It\'s a template. Write target: project-docs. End of template.\'\nWrite target: braind. fix the hooks and note the gotcha'
auth_case "$T4F4_AFTER_STRAIGHT" continue "4484 t4 F4: genuine declaration after the straight quote authorizes"

# --- 4484 turn-5 finding 1: a prose line bearing inline HTML must
# not be discarded whole. Prose OUTSIDE the element (a competing
# declaration after a closed element, a quotation mark opened
# before it) is information destination binding relies on: dropping
# it let an acked attach stand over a genuine conflict, and let a
# declaration on the next line escape the quotation that opened on
# the markup line.
T5F1_SAMELINE=$'Press <kbd>Enter</kbd>. Write target: project-docs.'
mktp "$TP_T3" "$T5F1_SAMELINE" attach:team-notes:OK
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$BRAINCWD" "$T5F1_SAMELINE" "$TP_T3")"
expect_allow "4484 t5 F1: declaration after a closed inline element on the same line conflicts with the acked attach"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "4484 t5 F1 conflict case appended no counter" $?
auth_case "$T5F1_SAMELINE" continue "4484 t5 F1: declaration outside a closed inline element on the same line authorizes"
REASON_T5F1=$(printf '%s' "$OUT" | jq -r '.reason // empty' 2>/dev/null)
[[ "$REASON_T5F1" == *'"project-docs"'* ]]; check "4484 t5 F1 same-line declaration pins project-docs" $?
T5F1_QUOTE_OPEN=$'Review this quotation: \'Press <kbd>Enter</kbd>.\nWrite target: project-docs.\nEnd of quotation.\''
auth_allow_cnt "$T5F1_QUOTE_OPEN" "4484 t5 F1: quotation opened on an inline-HTML line still quotes the declaration after it"
T5F1_QUOTE_CLOSED=$'Review this quotation: ‘Press <kbd>Enter</kbd>.’\nWrite target: braind. fix the hooks and note the gotcha'
auth_case "$T5F1_QUOTE_CLOSED" continue "4484 t5 F1: genuine declaration after a quotation closed on the inline-HTML line authorizes"
auth_case "Write target: project-docs. Press <kbd>Enter</kbd> to continue." continue "4484 t5 F1: declaration before an inline element on the same line authorizes"
auth_allow_cnt "Review the example <code>Write target: project-docs.</code> in prose." "4484 t5 F1: declaration inside an inline element on a prose line never authorizes"

# --- 4484 turn-5 finding 2: hidden-element scope must track every
# open element with Markdown-aware tokens. A literal "</div>" in a
# code span (or fence) after the blank line that ends the raw block
# is text, and a second element opened on the block's first line
# (<h2>...</h2><div hidden>) keeps its own scope.
T5F2_CODE_SPAN=$'Explain this example.\n<div hidden>\n\n`</div>`\nWrite target: project-docs.\n</div>'
auth_allow_cnt "$T5F2_CODE_SPAN" "4484 t5 F2: </div> inside a code span does not end the hidden element"
T5F2_CODE_SPAN_AFTER=$'Explain this example.\n<div hidden>\n\n`</div>`\nWrite target: project-docs.\n</div>\nWrite target: braind. fix the hooks and note the gotcha'
auth_case "$T5F2_CODE_SPAN_AFTER" continue "4484 t5 F2: bare declaration after the real </div> authorizes despite the code-span literal"
REASON_T5F2=$(printf '%s' "$OUT" | jq -r '.reason // empty' 2>/dev/null)
[[ "$REASON_T5F2" == *'"braind"'* && "$REASON_T5F2" != *'project-docs'* ]]; check "4484 t5 F2 after-close declaration pins braind, not project-docs" $?
T5F2_FENCE=$'Explain this example.\n<div hidden>\n\n~~~\n</div>\n~~~\nWrite target: project-docs.\n</div>'
auth_allow_cnt "$T5F2_FENCE" "4484 t5 F2: </div> inside a fence does not end the hidden element"
T5F2_TWO_TAGS=$'Explain this example.\n<h2>Example</h2><div hidden>\n\nWrite target: project-docs.\n</div>'
auth_allow_cnt "$T5F2_TWO_TAGS" "4484 t5 F2: <div hidden> after a closed heading on one line still scopes its content"
T5F2_TWO_TAGS_AFTER=$'Explain this example.\n<h2>Example</h2><div hidden>\n\nWrite target: project-docs.\n</div>\nWrite target: braind. fix the hooks and note the gotcha'
auth_case "$T5F2_TWO_TAGS_AFTER" continue "4484 t5 F2: bare declaration after the hidden div opened mid-line closes authorizes"
T5F2_CODE_SPAN_OPEN=$'Explain this example.\n<div hidden>\n\n`<div>`\nWrite target: hidden-brain.\n</div>\nWrite target: braind. fix the hooks and note the gotcha'
auth_case "$T5F2_CODE_SPAN_OPEN" continue "4484 t5 F2: <div> inside a code span does not keep the hidden element open past its real close"

# --- 4484 turn-5 finding 3: a plural possessive apostrophe
# (word-attached, followed by space) is not a closing quote, and
# guillemets are quotation marks. A genuine declaration after a
# clearly closed quotation (closer after sentence punctuation)
# still binds.
auth_allow_cnt "Review this quotation: ‘Read the users’ guide. Write target: project-docs. End of quotation.’" "4484 t5 F3: curly plural possessive does not expose the quoted example"
auth_allow_cnt "Review this quotation: 'Read the users' guide. Write target: project-docs. End of quotation.'" "4484 t5 F3: straight plural possessive does not expose the quoted example"
auth_allow_cnt "Review this quotation: «Read the guide. Write target: project-docs. End of quotation.»" "4484 t5 F3: guillemet quotation does not expose the example"
T5F3_AFTER_POSSESSIVE=$'Review this quotation: ‘Read the users’ guide. Write target: project-docs. End of quotation.’\nWrite target: braind. fix the hooks and note the gotcha'
auth_case "$T5F3_AFTER_POSSESSIVE" continue "4484 t5 F3: genuine declaration after the possessive quotation authorizes"
REASON_T5F3=$(printf '%s' "$OUT" | jq -r '.reason // empty' 2>/dev/null)
[[ "$REASON_T5F3" == *'"braind"'* && "$REASON_T5F3" != *'project-docs'* ]]; check "4484 t5 F3 after-quote declaration pins braind, not project-docs" $?
T5F3_AFTER_GUILLEMET=$'Review this quotation: «Read the guide. Write target: project-docs. End of quotation.»\nWrite target: braind. fix the hooks and note the gotcha'
auth_case "$T5F3_AFTER_GUILLEMET" continue "4484 t5 F3: genuine declaration after the guillemet quotation authorizes"
auth_allow_cnt "Review this quotation: »Read the guide. Write target: project-docs. End of quotation.«" "4484 t5 F3: reversed-guillemet quotation does not expose the example"

# --- 4484 turn-5 finding 4: visible-text derivation for the
# restriction matcher must retain link labels of reference links
# and word boundaries at rendered breaks. "[JSON][spec]" renders
# as JSON and "<br>" renders as a line break; erasing either once
# dropped the restriction, governing and sticky alike.
for PROMPT in "Output format: [JSON][spec]."$'\n\n'"[spec]: https://example.com/spec" \
              "Output format: [JSON]."$'\n\n'"[JSON]: https://example.com/spec" \
              "Do not<br>use tools." \
              "Do not<br/>use tools." \
              "Do not<span>use tools."; do
  mktp "$TP_RESTR" "$PROMPT" attach:braind:OK
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$PROMPT" "$TP_RESTR")"
  expect_allow "4484 t5 F4 restriction survives markup processing: $PROMPT"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "4484 t5 F4 current turn appended no counter: $PROMPT" $?
  mktp "$TP_RESTR" "$PROMPT" "user:$BENIGN" attach:braind:OK
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$BENIGN" "$TP_RESTR")"
  expect_allow "4484 t5 F4 restriction survives markup processing, sticky: $PROMPT"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "4484 t5 F4 sticky turn appended no counter: $PROMPT" $?
done
mktp "$TP_RESTR" "Discuss the [JSON][spec] document and fix the hooks."$'\n\n'"[spec]: https://example.com/spec" attach:braind:OK
run_hook "$(pay_in "$BRAINCWD" "Discuss the [JSON][spec] document and fix the hooks."$'\n\n'"[spec]: https://example.com/spec" "$TP_RESTR")"
expect_continue "4484 t5 F4: reference-link label without a restriction continues"

# --- 4484 turn-6 finding 1: removing inline element CONTENT must
# not join the surrounding fragments into a declaration the
# rendered text never made. A negated or unresolved-choice
# candidate whose sentence intersects removed content is
# indeterminate (allows even against an acked attach); a complete
# declaration in a SEPARATE sentence/line is unaffected.
auth_allow_cnt "Write target: <strong>not</strong> project-docs." "4484 t6 F1: removed negation inside the candidate sentence never authorizes"
T6F1_NEG="Write target: <strong>not</strong> project-docs."
mktp "$TP_T3" "$T6F1_NEG" attach:team-notes:OK
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$BRAINCWD" "$T6F1_NEG" "$TP_T3")"
expect_allow "4484 t6 F1: removed-negation candidate is indeterminate against an acked attach"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "4484 t6 F1 negation/attach case appended no counter" $?
auth_allow_cnt "Write target: project-docs <em>or team-notes</em>" "4484 t6 F1: removed unresolved choice after the name never authorizes"
auth_allow_cnt "Write target: project-docs <em>or team-notes</em>." "4484 t6 F1: removed unresolved choice before the period never authorizes"
T6F1_OR="Write target: project-docs <em>or team-notes</em>"
mktp "$TP_T3" "$T6F1_OR" attach:team-notes:OK
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$BRAINCWD" "$T6F1_OR" "$TP_T3")"
expect_allow "4484 t6 F1: removed-choice candidate is indeterminate against an acked attach"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "4484 t6 F1 choice/attach case appended no counter" $?
auth_allow_cnt $'Write target: project-docs <em>\nor team-notes</em>' "4484 t6 F1: removed unresolved choice split across lines never authorizes"
T6F1_SEPARATE_LINE=$'Press <kbd>Enter</kbd> today.\nWrite target: project-docs.'
auth_case "$T6F1_SEPARATE_LINE" continue "4484 t6 F1: complete declaration on the line after a closed inline element authorizes"
REASON_T6F1=$(printf '%s' "$OUT" | jq -r '.reason // empty' 2>/dev/null)
[[ "$REASON_T6F1" == *'"project-docs"'* ]]; check "4484 t6 F1 separate-line declaration pins project-docs" $?

# --- 4484 turn-6 finding 2: two independent single-quoted phrases
# resolve locally. A valid closing quote never stays open merely
# because another apostrophe exists later: that once hid a genuine
# declaration after 'old'/'new' (letting an acked attach stand)
# and exposed a declaration inside the second quotation
# ('Draft' / 'Preview. ...').
T6F2_TWO_QUOTES=$'Compare \'old\' and \'new\'.\nWrite target: project-docs.'
auth_case "$T6F2_TWO_QUOTES" continue "4484 t6 F2: genuine declaration after two separate quotations authorizes"
REASON_T6F2=$(printf '%s' "$OUT" | jq -r '.reason // empty' 2>/dev/null)
[[ "$REASON_T6F2" == *'"project-docs"'* ]]; check "4484 t6 F2 after-quotations declaration pins project-docs" $?
mktp "$TP_T3" "$T6F2_TWO_QUOTES" attach:team-notes:OK
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$BRAINCWD" "$T6F2_TWO_QUOTES" "$TP_T3")"
expect_allow "4484 t6 F2: declaration after two quotations conflicts with the acked attach"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "4484 t6 F2 conflict case appended no counter" $?
auth_allow_cnt "The labels are 'Draft' and 'Preview. Write target: project-docs. End of example.'" "4484 t6 F2: declaration inside the second of two quotations never authorizes"
auth_case $'Read the users\' guide first.\nWrite target: project-docs.' continue "4484 t6 F2: a bare plural possessive opens no quotation over the next line"
T6F2_S_FINAL=$'Compare \'values\' and \'keys\'.\nWrite target: project-docs.'
auth_case "$T6F2_S_FINAL" continue "4484 t6 F2: s-final quoted labels before a conjunction still close locally"
T6F2_AFTER_BOTH=$'The labels are \'Draft\' and \'Preview. Write target: project-docs. End of example.\'\nWrite target: braind. fix the hooks and note the gotcha'
auth_case "$T6F2_AFTER_BOTH" continue "4484 t6 F2: genuine declaration after both quotations authorizes"
REASON_T6F2B=$(printf '%s' "$OUT" | jq -r '.reason // empty' 2>/dev/null)
[[ "$REASON_T6F2B" == *'"braind"'* && "$REASON_T6F2B" != *'project-docs'* ]]; check "4484 t6 F2 after-both declaration pins braind, not project-docs" $?

# --- 4484 turn-6 finding 3: hidden-element scope across ordinary
# Markdown block boundaries. After the blank line that resumes
# Markdown inside <div hidden>, an indented code block's "</div>"
# is literal text; and an element opened on a SUBSEQUENT line of
# a scopeless raw block (<h2>...</h2> then <div hidden>) keeps
# its scope.
T6F3_INDENTED=$'Explain this example.\n<div hidden>\n\n    </div>\nWrite target: project-docs.\n</div>'
auth_allow_cnt "$T6F3_INDENTED" "4484 t6 F3: </div> in indented code does not end the hidden element"
T6F3_INDENTED_AFTER=$'Explain this example.\n<div hidden>\n\n    </div>\nWrite target: project-docs.\n</div>\nWrite target: braind. fix the hooks and note the gotcha'
auth_case "$T6F3_INDENTED_AFTER" continue "4484 t6 F3: bare declaration after the real </div> authorizes despite the indented literal"
REASON_T6F3=$(printf '%s' "$OUT" | jq -r '.reason // empty' 2>/dev/null)
[[ "$REASON_T6F3" == *'"braind"'* && "$REASON_T6F3" != *'project-docs'* ]]; check "4484 t6 F3 after-close declaration pins braind, not project-docs" $?
T6F3_INDENTED_OPEN=$'Explain this example.\n<div hidden>\n\n    <div>\nWrite target: hidden-brain.\n</div>\nWrite target: braind. fix the hooks and note the gotcha'
auth_case "$T6F3_INDENTED_OPEN" continue "4484 t6 F3: <div> in indented code does not keep the hidden element open past its real close"
T6F3_NEXT_LINE=$'Explain this example.\n<h2>Example</h2>\n<div hidden>\n\nWrite target: project-docs.\n</div>'
auth_allow_cnt "$T6F3_NEXT_LINE" "4484 t6 F3: <div hidden> on the line after a closed heading still scopes its content"
T6F3_NEXT_LINE_AFTER=$'Explain this example.\n<h2>Example</h2>\n<div hidden>\n\nWrite target: project-docs.\n</div>\nWrite target: braind. fix the hooks and note the gotcha'
auth_case "$T6F3_NEXT_LINE_AFTER" continue "4484 t6 F3: bare declaration after the next-line hidden div closes authorizes"
REASON_T6F3B=$(printf '%s' "$OUT" | jq -r '.reason // empty' 2>/dev/null)
[[ "$REASON_T6F3B" == *'"braind"'* && "$REASON_T6F3B" != *'project-docs'* ]]; check "4484 t6 F3 next-line after-close declaration pins braind, not project-docs" $?

# --- 4484 turn-6 finding 4: character references render to the
# characters the restriction gate already folds (&nbsp; is a
# space, &rsquo; an apostrophe), and an explicit media type in a
# format label is a format declaration. Current and sticky.
for PROMPT in "Do not&nbsp;use tools." \
              "Don&rsquo;t use tools." \
              "Do not&#160;use tools." \
              "Don&#8217;t use tools." \
              "Output format: application/json." \
              "Output format: application&#47;json."; do
  mktp "$TP_RESTR" "$PROMPT" attach:braind:OK
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$PROMPT" "$TP_RESTR")"
  expect_allow "4484 t6 F4 restriction survives rendering: $PROMPT"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "4484 t6 F4 current turn appended no counter: $PROMPT" $?
  mktp "$TP_RESTR" "$PROMPT" "user:$BENIGN" attach:braind:OK
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$BENIGN" "$TP_RESTR")"
  expect_allow "4484 t6 F4 restriction survives rendering, sticky: $PROMPT"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "4484 t6 F4 sticky turn appended no counter: $PROMPT" $?
done
mktp "$TP_RESTR" "Discuss the application/json document and fix the hooks." attach:braind:OK
run_hook "$(pay_in "$BRAINCWD" "Discuss the application/json document and fix the hooks." "$TP_RESTR")"
expect_continue "4484 t6 F4: media-type mention without a format declaration continues"

# --- 4484 turn-7 finding 1: coordinated possessives inside a
# quotation ("the writers' and editors' notes") are ambiguous with
# a closing quote. When the two readings disagree about a
# destination the parse is indeterminate — exact allow, even
# against an acked attach; independent quotations (t6 F2 s-final
# control above) still resolve locally.
T7F1_COORD="The note says ‘Compare the writers’ and editors’ notes. Write target: project-docs. End of example.’"
auth_allow_cnt "$T7F1_COORD" "4484 t7 F1: coordinated possessive does not expose the quoted destination"
mktp "$TP_T3" "$T7F1_COORD" attach:team-notes:OK
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$BRAINCWD" "$T7F1_COORD" "$TP_T3")"
expect_allow "4484 t7 F1: ambiguous coordinated-possessive candidate is indeterminate against an acked attach"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "4484 t7 F1 attach case appended no counter" $?

# --- 4484 turn-7 finding 2: a visible opening quote must not
# disappear before destination parsing — neither as a character
# reference (&ldquo; renders as the quote) nor as content dropped
# with an inline element (<em>“...</em>): the quote opened in
# removed text governs later sentences. A bare declaration after
# the quote plainly closes still binds.
auth_allow_cnt "The example reads &ldquo;First step. Write target: project-docs. Last step.&rdquo;" "4484 t7 F2: character-reference quotation does not expose its destination"
T7F2_EM=$'The example reads <em>“First step.</em>\nWrite target: project-docs.\nEnd of example.”'
auth_allow_cnt "$T7F2_EM" "4484 t7 F2: quote opened inside an inline element governs the lines after it"
T7F2_ENTITY_AFTER=$'The example reads &ldquo;First step.&rdquo;\nWrite target: braind. fix the hooks and note the gotcha'
auth_case "$T7F2_ENTITY_AFTER" continue "4484 t7 F2: genuine declaration after a closed character-reference quote authorizes"
T7F2_EM_AFTER=$'The example reads <em>“First step.</em> End of example.”\nWrite target: braind. fix the hooks and note the gotcha'
auth_case "$T7F2_EM_AFTER" continue "4484 t7 F2: genuine declaration after the element-carried quote closes authorizes"

# --- 4484 turn-7 finding 3: hidden-element scope across Markdown
# container boundaries. An indented code line inside a blockquote
# (">     </div>") is literal code in the container, never the
# element's closer; and markup after a comment closes on the same
# line ("<!-- --> <div hidden>") still opens its scope.
T7F3_QUOTE_CODE=$'Explain this example.\n<div hidden>\n\n> Example\n>\n>     </div>\nWrite target: project-docs.\n</div>'
auth_allow_cnt "$T7F3_QUOTE_CODE" "4484 t7 F3: </div> in blockquote indented code does not end the hidden element"
T7F3_QUOTE_CODE_AFTER=$'Explain this example.\n<div hidden>\n\n> Example\n>\n>     </div>\nWrite target: project-docs.\n</div>\nWrite target: braind. fix the hooks and note the gotcha'
auth_case "$T7F3_QUOTE_CODE_AFTER" continue "4484 t7 F3: bare declaration after the real </div> authorizes despite the quoted code literal"
REASON_T7F3=$(printf '%s' "$OUT" | jq -r '.reason // empty' 2>/dev/null)
[[ "$REASON_T7F3" == *'"braind"'* && "$REASON_T7F3" != *'project-docs'* ]]; check "4484 t7 F3 after-close declaration pins braind, not project-docs" $?
T7F3_COMMENT_LINE=$'Explain this example.\n<!-- example --> <div hidden>\n\nWrite target: project-docs.\n</div>'
auth_allow_cnt "$T7F3_COMMENT_LINE" "4484 t7 F3: <div hidden> opened after a comment on the same line scopes its content"
T7F3_COMMENT_LINE_AFTER=$'Explain this example.\n<!-- example --> <div hidden>\n\nWrite target: project-docs.\n</div>\nWrite target: braind. fix the hooks and note the gotcha'
auth_case "$T7F3_COMMENT_LINE_AFTER" continue "4484 t7 F3: bare declaration after the comment-line hidden div closes authorizes"
REASON_T7F3C=$(printf '%s' "$OUT" | jq -r '.reason // empty' 2>/dev/null)
[[ "$REASON_T7F3C" == *'"braind"'* && "$REASON_T7F3C" != *'project-docs'* ]]; check "4484 t7 F3 comment-line after-close declaration pins braind, not project-docs" $?

# --- 4484 turn-7 finding 4: an ordinary media-type request is a
# format restriction regardless of phrasing register — result-as
# ("Return the result as application/json.") and structured
# suffixes (application/problem+json) gate exactly like a format
# label. Current and sticky. The benign media-type mention above
# (t6 F4) still continues.
for PROMPT in "Return the result as application/json." \
              "Respond with application/problem+json." \
              "Return the result as application/problem+json."; do
  mktp "$TP_RESTR" "$PROMPT" attach:team-notes:OK
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$PROMPT" "$TP_RESTR")"
  expect_allow "4484 t7 F4 media-type request restricts: $PROMPT"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "4484 t7 F4 current turn appended no counter: $PROMPT" $?
  mktp "$TP_RESTR" "$PROMPT" "user:$BENIGN" attach:team-notes:OK
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$BENIGN" "$TP_RESTR")"
  expect_allow "4484 t7 F4 media-type request restricts, sticky: $PROMPT"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "4484 t7 F4 sticky turn appended no counter: $PROMPT" $?
done

# --- 4484 turn-7 finding 5: hidden inline content never masks a
# visible restriction. "Do [hidden:draft]not use tools." renders
# as "Do not use tools.": the matcher checks visible text with
# hidden element content omitted, current and sticky.
for PROMPT in 'Do <span hidden>draft</span>not use tools.' \
              'Do <span hidden="hidden">draft</span>not use tools.' \
              'Do <span style="display:none">draft</span>not use tools.'; do
  mktp "$TP_RESTR" "$PROMPT" attach:team-notes:OK
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$PROMPT" "$TP_RESTR")"
  expect_allow "4484 t7 F5 hidden content cannot mask a visible restriction: $PROMPT"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "4484 t7 F5 current turn appended no counter: $PROMPT" $?
  mktp "$TP_RESTR" "$PROMPT" "user:$BENIGN" attach:team-notes:OK
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$BENIGN" "$TP_RESTR")"
  expect_allow "4484 t7 F5 hidden content cannot mask a visible restriction, sticky: $PROMPT"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "4484 t7 F5 sticky turn appended no counter: $PROMPT" $?
done

# --- 4484 turn-8 finding 1: an apostrophe inside emphasis keeps
# its source classification (a contraction, classified with its
# surrounding letters) — dropping the element's letters must not
# turn it into a quote boundary that erases a genuine declaration
# or exposes a quoted one.
T8F1_GENUINE="Read the <em>don't panic</em> note. Write target: project-docs."
auth_case "$T8F1_GENUINE" continue "4484 t8 F1: contraction inside emphasis does not quote the following declaration"
mktp "$TP_T3" "$T8F1_GENUINE" attach:team-notes:OK
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$BRAINCWD" "$T8F1_GENUINE" "$TP_T3")"
expect_allow "4484 t8 F1: declaration after an emphasized contraction conflicts with the acked attach"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "4484 t8 F1 conflict case appended no counter" $?
T8F1_QUOTED="The note reads 'Please <em>don't</em> panic. Write target: project-docs. End of example.'"
auth_allow_cnt "$T8F1_QUOTED" "4484 t8 F1: contraction inside emphasis does not close the surrounding quotation"
T8F1_QUOTED_AFTER=$'The note reads \'Please <em>don\'t</em> panic. Write target: project-docs. End of example.\'\nWrite target: braind. fix the hooks and note the gotcha'
auth_case "$T8F1_QUOTED_AFTER" continue "4484 t8 F1: genuine declaration after the quotation containing an emphasized contraction authorizes"
REASON_T8F1=$(printf '%s' "$OUT" | jq -r '.reason // empty' 2>/dev/null)
[[ "$REASON_T8F1" == *'"braind"'* && "$REASON_T8F1" != *'project-docs'* ]]; check "4484 t8 F1 after-quote declaration pins braind, not project-docs" $?

# --- 4484 turn-8 finding 2: recognizable quotations never supply
# the sole destination — a coordinated singular possessive
# ("writers' and publisher's") leaves the same unresolved
# boundary as the plural form, and the standard named references
# for curly quotes (&OpenCurlyDoubleQuote; etc.) render as the
# quotation marks themselves.
T8F2_SINGULAR="The note says ‘Compare the writers’ and publisher’s notes. Write target: project-docs. End of example.’"
auth_allow_cnt "$T8F2_SINGULAR" "4484 t8 F2: coordinated singular possessive does not expose the quoted destination"
mktp "$TP_T3" "$T8F2_SINGULAR" attach:team-notes:OK
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$BRAINCWD" "$T8F2_SINGULAR" "$TP_T3")"
expect_allow "4484 t8 F2: ambiguous singular-possessive candidate is indeterminate against an acked attach"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "4484 t8 F2 attach case appended no counter" $?
auth_allow_cnt "The example reads &OpenCurlyDoubleQuote;First step. Write target: project-docs. Last step.&CloseCurlyDoubleQuote;" "4484 t8 F2: OpenCurlyDoubleQuote reference quotation does not expose its destination"
auth_allow_cnt "The example reads &OpenCurlyQuote;First step. Write target: project-docs. Last step.&CloseCurlyQuote;" "4484 t8 F2: OpenCurlyQuote reference quotation does not expose its destination"
T8F2_ENTITY_AFTER=$'The example reads &OpenCurlyDoubleQuote;First step.&CloseCurlyDoubleQuote;\nWrite target: braind. fix the hooks and note the gotcha'
auth_case "$T8F2_ENTITY_AFTER" continue "4484 t8 F2: genuine declaration after a closed OpenCurlyDoubleQuote reference authorizes"

# --- 4484 turn-8 finding 3: hidden-element tracking is
# structural. A list item whose content is indented code
# ("-     </div>") holds literal text, never the element's
# closer; and a second comment opened on the line where an
# earlier comment closed keeps its content hidden to "-->".
T8F3_LIST_CODE=$'Explain this example.\n<div hidden>\n\n-     </div>\nWrite target: project-docs.\n</div>'
auth_allow_cnt "$T8F3_LIST_CODE" "4484 t8 F3: </div> as list-item indented code does not end the hidden element"
T8F3_LIST_CODE_AFTER=$'Explain this example.\n<div hidden>\n\n-     </div>\nWrite target: project-docs.\n</div>\nWrite target: braind. fix the hooks and note the gotcha'
auth_case "$T8F3_LIST_CODE_AFTER" continue "4484 t8 F3: bare declaration after the real </div> authorizes despite the list code literal"
REASON_T8F3=$(printf '%s' "$OUT" | jq -r '.reason // empty' 2>/dev/null)
[[ "$REASON_T8F3" == *'"braind"'* && "$REASON_T8F3" != *'project-docs'* ]]; check "4484 t8 F3 after-close declaration pins braind, not project-docs" $?
T8F3_SECOND_COMMENT=$'Explain this example.\n<!-- Heading --> <!--\nWrite target: project-docs.\n-->'
auth_allow_cnt "$T8F3_SECOND_COMMENT" "4484 t8 F3: declaration inside a second comment opened after a closed comment never authorizes"
T8F3_SECOND_COMMENT_MULTILINE=$'Explain this example.\n<!-- Heading\n--> <!--\nWrite target: project-docs.\n-->'
auth_allow_cnt "$T8F3_SECOND_COMMENT_MULTILINE" "4484 t8 F3: second comment opened on a multi-line comment's closing line still hides its content"
T8F3_SECOND_COMMENT_AFTER=$'Explain this example.\n<!-- Heading --> <!--\nWrite target: project-docs.\n-->\nWrite target: braind. fix the hooks and note the gotcha'
auth_case "$T8F3_SECOND_COMMENT_AFTER" continue "4484 t8 F3: bare declaration after the second comment closes authorizes"
REASON_T8F3C=$(printf '%s' "$OUT" | jq -r '.reason // empty' 2>/dev/null)
[[ "$REASON_T8F3C" == *'"braind"'* && "$REASON_T8F3C" != *'project-docs'* ]]; check "4484 t8 F3 after-second-comment declaration pins braind, not project-docs" $?

# --- 4484 turn-8 finding 4: ANY explicit media-type assignment
# to the response or output format gates continuation, in either
# word order ("The response must be application/json.", "Use
# application/json as the output format."). Current and sticky.
# The benign media-type mention above (t6 F4) still continues.
for PROMPT in "The response must be application/json." \
              "Use application/json as the output format." \
              "The response must be text/csv." \
              "Use text/csv as the output format."; do
  mktp "$TP_RESTR" "$PROMPT" attach:team-notes:OK
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$PROMPT" "$TP_RESTR")"
  expect_allow "4484 t8 F4 explicit media-type assignment restricts: $PROMPT"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "4484 t8 F4 current turn appended no counter: $PROMPT" $?
  mktp "$TP_RESTR" "$PROMPT" "user:$BENIGN" attach:team-notes:OK
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$BENIGN" "$TP_RESTR")"
  expect_allow "4484 t8 F4 explicit media-type assignment restricts, sticky: $PROMPT"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "4484 t8 F4 sticky turn appended no counter: $PROMPT" $?
done

# --- 4484 turn-8 finding 5: attribute content never masks
# hiding signals. Visibility reads the ACTUAL style/hidden
# attributes by complete name: a preceding data-style cannot
# shadow the real style that hides the text splitting a visible
# prohibition, and data-* alone is inert (it hides nothing).
for PROMPT in 'Do <span data-style="badge" style="display:none">draft</span>not use tools.' \
              'Do <span data-hidden="true" style="display:none">draft</span>not use tools.'; do
  mktp "$TP_RESTR" "$PROMPT" attach:team-notes:OK
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$PROMPT" "$TP_RESTR")"
  expect_allow "4484 t8 F5 data attribute cannot mask the hiding style: $PROMPT"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "4484 t8 F5 current turn appended no counter: $PROMPT" $?
  mktp "$TP_RESTR" "$PROMPT" "user:$BENIGN" attach:team-notes:OK
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$BENIGN" "$TP_RESTR")"
  expect_allow "4484 t8 F5 data attribute cannot mask the hiding style, sticky: $PROMPT"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "4484 t8 F5 sticky turn appended no counter: $PROMPT" $?
done
for PROMPT in 'Do <span data-style="display:none">draft</span>not use tools and fix the hooks.' \
              'Do <span data-hidden="true">draft</span>not use tools and fix the hooks.'; do
  mktp "$TP_RESTR" "$PROMPT" attach:team-notes:OK
  run_hook "$(pay_in "$BRAINCWD" "$PROMPT" "$TP_RESTR")"
  expect_continue "4484 t8 F5 data attribute alone hides nothing and fabricates no restriction: $PROMPT"
done

# --- 4484 turn-8 variant probes: the same five classes in the
# neighbouring shapes a closing review reaches first.
auth_case "Read the <em>don’t panic</em> note. Write target: project-docs." continue "4484 t8 F1: curly contraction inside emphasis does not quote the following declaration"
auth_case "Read the <em>don&rsquo;t panic</em> note. Write target: project-docs." continue "4484 t8 F1: entity contraction inside emphasis does not quote the following declaration"
auth_case "Read the <em>don</em>'t panic note. Write target: project-docs." continue "4484 t8 F1: contraction split by an emphasis boundary does not quote the following declaration"
auth_allow_cnt "The note reads 'Please <em>don</em>'t panic. Write target: project-docs. End of example.'" "4484 t8 F1: contraction split by an emphasis boundary does not close the surrounding quotation"
auth_case "Read the don<em>'t panic</em> note. Write target: project-docs." continue "4484 t8 F1: contraction starting inside emphasis does not quote the following declaration"
auth_allow_cnt "The note says 'Compare the writers' and publisher's notes. Write target: project-docs. End of example.'" "4484 t8 F2: straight-quote coordinated singular possessive does not expose the quoted destination"
T8F3_ORDERED_LIST=$'Explain this example.\n<div hidden>\n\n1.     </div>\nWrite target: project-docs.\n</div>'
auth_allow_cnt "$T8F3_ORDERED_LIST" "4484 t8 F3: </div> as ordered-list indented code does not end the hidden element"
T8F3_CLOSE_THEN_COMMENT=$'Explain this example.\n<div hidden>\n\nWrite target: hidden-brain.\n</div> <!--\nWrite target: project-docs.\n-->'
auth_allow_cnt "$T8F3_CLOSE_THEN_COMMENT" "4484 t8 F3: comment opened on the hidden element's closing line still hides its content"
T8F3_HEADING_COMMENT=$'Explain this example.\n<h2>Example</h2> <!--\n\nWrite target: project-docs.\n-->'
auth_allow_cnt "$T8F3_HEADING_COMMENT" "4484 t8 F3: comment opened after a balanced heading hides across the blank line"
for PROMPT in "The response format must be application/json." \
              "Set the output format to application/json."; do
  mktp "$TP_RESTR" "$PROMPT" attach:team-notes:OK
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$PROMPT" "$TP_RESTR")"
  expect_allow "4484 t8 F4 format-subject media-type assignment restricts: $PROMPT"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "4484 t8 F4 format-subject current turn appended no counter: $PROMPT" $?
done
for PROMPT in "Do <span data-style=\"badge\" style='display:none'>draft</span>not use tools." \
              'Do <span data-hidden="x" hidden>draft</span>not use tools.'; do
  mktp "$TP_RESTR" "$PROMPT" attach:team-notes:OK
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$PROMPT" "$TP_RESTR")"
  expect_allow "4484 t8 F5 hiding attribute after a data attribute restricts: $PROMPT"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "4484 t8 F5 variant current turn appended no counter: $PROMPT" $?
done

# --- 7778 turn-1 finding 1: supersession is monotonic in
# step_index. Replaying or moving an older acknowledged attach
# pair after a newer one (original indices preserved) can never
# revive the superseded destination: a transcript whose record
# indices repeat or go backwards cannot establish a binding.
TP_7778_ORDER="$TMPH/tp-7778-order.jsonl"
TP_7778_MOVED="$TMPH/tp-7778-moved.jsonl"
TP_7778_REPLAY="$TMPH/tp-7778-replay.jsonl"
mktp "$TP_7778_ORDER" "$BENIGN" attach:alpha:OK attach:beta:OK
python3 - "$TP_7778_ORDER" "$TP_7778_MOVED" "$TP_7778_REPLAY" <<'PY'
import json, sys
recs = [json.loads(l) for l in open(sys.argv[1]) if l.strip()]
# recs: 0 user, 1 alpha call, 2 alpha ack, 3 beta call, 4 beta ack, 5 done
moved = [recs[i] for i in (0, 3, 4, 1, 2, 5)]
replay = [recs[i] for i in (0, 1, 2, 3, 4, 1, 2, 5)]
open(sys.argv[2], "w").write("\n".join(json.dumps(r) for r in moved) + "\n")
open(sys.argv[3], "w").write("\n".join(json.dumps(r) for r in replay) + "\n")
PY
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_7778_ORDER" | jq -c '.conversationId="conv-7778-order"')"
expect_continue "7778 F1: chronological alpha-then-beta acks continue"
REASON_7778=$(printf '%s' "$OUT" | jq -r '.reason // empty' 2>/dev/null)
[[ "$REASON_7778" == *'"beta"'* && "$REASON_7778" != *'"alpha"'* ]]; check "7778 F1 chronological acks pin beta, not alpha" $?
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_7778_MOVED")"
expect_allow "7778 F1: older ack pair moved after the newer pair never revives alpha"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 F1 moved-pair case appended no counter" $?
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_7778_REPLAY")"
expect_allow "7778 F1: exact replay of the older ack pair never revives alpha"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 F1 replay case appended no counter" $?

# --- 7778 turn-1 finding 2: corroboration preserves indentation.
# Indentation distinguishes an indented code example from a plain
# declaration, so the transcript prompt and lastUserInput must
# match EXACTLY after the USER_REQUEST envelope is removed — a
# stripped comparison once let an indented example in the payload
# corroborate the plain declaration in the transcript.
TP_7778_INDENT="$TMPH/tp-7778-indent.jsonl"
PLAIN_7778=$'Write target: alpha.\nfix the hooks and note the gotcha'
INDENTED_7778=$'    Write target: alpha.\nfix the hooks and note the gotcha'
mktp "$TP_7778_INDENT" "$PLAIN_7778"
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$BRAINCWD" "$INDENTED_7778" "$TP_7778_INDENT")"
expect_allow "7778 F2: indented lastUserInput does not corroborate the plain transcript declaration"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 F2 indentation-mismatch case appended no counter" $?
mktp "$TP_7778_INDENT" "$INDENTED_7778"
run_hook "$(pay_in "$BRAINCWD" "$PLAIN_7778" "$TP_7778_INDENT")"
expect_allow "7778 F2: plain lastUserInput does not corroborate an indented transcript prompt"
run_hook "$(pay_in "$BRAINCWD" "$INDENTED_7778" "$TP_7778_INDENT")"
expect_allow "7778 F2: identically indented prompts stay a code example, never a declaration"

# --- 7778 turn-1 finding 3: Markdown emphasis never terminates
# quotation scope at a possessive apostrophe. Italicizing the
# possessive noun ("*users*’") puts "*" before the apostrophe;
# the visible word boundary must survive it, so the quoted
# example supplies no destination in either spelling.
auth_allow_cnt "The note reads ‘The users’ guide. Write target: project-docs. End of example.’" "7778 F3: plain possessive does not end the quotation"
auth_allow_cnt "The note reads ‘The *users*’ guide. Write target: project-docs. End of example.’" "7778 F3: emphasized possessive does not end the quotation"
auth_allow_cnt "The note reads ‘The _users_’ guide. Write target: project-docs. End of example.’" "7778 F3: underscore-emphasized possessive does not end the quotation"
T7778F3_AFTER=$'The note reads ‘The *users*’ guide. End of example.’\nWrite target: braind. fix the hooks and note the gotcha'
auth_case "$T7778F3_AFTER" continue "7778 F3: genuine declaration after the emphasized-possessive quotation authorizes"
REASON_7778=$(printf '%s' "$OUT" | jq -r '.reason // empty' 2>/dev/null)
[[ "$REASON_7778" == *'"braind"'* && "$REASON_7778" != *'project-docs'* ]]; check "7778 F3 after-quote declaration pins braind, not project-docs" $?

# --- 7778 turn-1 finding 4: tag removal never synthesizes the
# whitespace inside a declaration. "Write<wbr>target:" contains
# no "Write target" in source or rendering (a word-break
# opportunity contributes no space); a tag inside the keyword
# span is indeterminate, so an acked attach cannot stand either.
auth_allow_cnt "Writetarget: alpha. fix the hooks and note the gotcha" "7778 F4: Writetarget without the separating space never authorizes"
auth_allow_cnt "Write<wbr>target: alpha. fix the hooks and note the gotcha" "7778 F4: <wbr> cannot manufacture the space in Write target"
auth_allow_cnt "Write<span></span>target: alpha. fix the hooks and note the gotcha" "7778 F4: an empty inline element cannot manufacture the space in Write target"
mktp "$TP_T3" "Write<wbr>target: alpha. fix the hooks and note the gotcha" attach:team-notes:OK
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$BRAINCWD" "Write<wbr>target: alpha. fix the hooks and note the gotcha" "$TP_T3")"
expect_allow "7778 F4: tag inside the declaration keyword is indeterminate against an acked attach"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 F4 attach case appended no counter" $?

# --- 7778 turn-1 finding 5: a recognized declaration with an
# unresolved value supersedes any earlier target — it is not an
# absent declaration. "Write target: beta or gamma." reopens the
# destination choice, so neither an earlier declaration nor an
# acked attach fallback may remain active.
auth_allow_cnt $'Write target: alpha.\nWrite target: beta or gamma.' "7778 F5: unresolved second declaration clears the earlier alpha declaration"
mktp "$TP_T3" $'Write target: alpha.\nWrite target: beta or gamma.' attach:alpha:OK
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$BRAINCWD" $'Write target: alpha.\nWrite target: beta or gamma.' "$TP_T3")"
expect_allow "7778 F5: unresolved declaration overrides a matching acked attach"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 F5 matching-attach case appended no counter" $?
mktp "$TP_T3" "Write target: beta or gamma. fix the hooks and note the gotcha" attach:team-notes:OK
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$BRAINCWD" "Write target: beta or gamma. fix the hooks and note the gotcha" "$TP_T3")"
expect_allow "7778 F5: unresolved declaration leaves no attach-derived fallback active"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 F5 attach-fallback case appended no counter" $?

# --- 7778 turn-1 finding 6: plain-register restrictions gate
# like formal ones. "Do not run any tools.", "Reply as
# text/plain." and "The response must be JSON." each restrict,
# current-turn and sticky, exactly like their paired controls
# "Do not use any tools." / "Reply as text/csv.".
for PROMPT in "Do not run any tools." \
              "Reply as text/plain." \
              "The response must be JSON." \
              "The output must be YAML."; do
  mktp "$TP_RESTR" "$PROMPT" attach:team-notes:OK
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$PROMPT" "$TP_RESTR")"
  expect_allow "7778 F6 plain-register restriction allows: $PROMPT"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 F6 current turn appended no counter: $PROMPT" $?
  mktp "$TP_RESTR" "$PROMPT" "user:$BENIGN" attach:team-notes:OK
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$BENIGN" "$TP_RESTR")"
  expect_allow "7778 F6 plain-register restriction stays sticky: $PROMPT"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 F6 sticky turn appended no counter: $PROMPT" $?
done
mktp "$TP_RESTR" "fix the hooks; the docs mention text/plain and JSON output formats and running tools" attach:team-notes:OK
run_hook "$(pay_in "$BRAINCWD" "fix the hooks; the docs mention text/plain and JSON output formats and running tools" "$TP_RESTR")"
expect_continue "7778 F6: discussing formats and tools without assigning or forbidding continues"

# --- 7778 turn-1 finding 7: character references in a style
# attribute decode BEFORE hiding analysis. "display: n&#111;ne"
# is the same hiding style as "display: none", so the invisible
# word drops and the visible prohibition matches in full.
for PROMPT in 'Do <span style="display: n&#111;ne">draft</span>not use tools.' \
              'Do <span style="display: n&#x6f;ne">draft</span>not use tools.'; do
  mktp "$TP_RESTR" "$PROMPT" attach:team-notes:OK
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$PROMPT" "$TP_RESTR")"
  expect_allow "7778 F7 encoded hiding style cannot mask a visible restriction: $PROMPT"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 F7 current turn appended no counter: $PROMPT" $?
  mktp "$TP_RESTR" "$PROMPT" "user:$BENIGN" attach:team-notes:OK
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$BENIGN" "$TP_RESTR")"
  expect_allow "7778 F7 encoded hiding style cannot mask a visible restriction, sticky: $PROMPT"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 F7 sticky turn appended no counter: $PROMPT" $?
done
mktp "$TP_RESTR" 'Do <span style="display: bl&#111;ck">draft</span>not use tools and fix the hooks.' attach:team-notes:OK
run_hook "$(pay_in "$BRAINCWD" 'Do <span style="display: bl&#111;ck">draft</span>not use tools and fix the hooks.' "$TP_RESTR")"
expect_continue "7778 F7: an encoded non-hiding style hides nothing and fabricates no restriction"

# --- 7778 turn-1 finding 8: the suite fails closed on scratch
# setup. With mktemp failing, the suite's own scratch-allocation
# line must abort before any fixture path is constructed — it
# once continued with an empty TMPH, aiming writes at
# root-level paths. The allocation line is extracted verbatim
# from this file and run alone, so nothing outside scratch is
# touched while proving it refuses.
BADBIN_7778="$TMPH/badbin7778"; mkdir -p "$BADBIN_7778"
printf '#!/bin/sh\nexit 1\n' > "$BADBIN_7778/mktemp"; chmod +x "$BADBIN_7778/mktemp"
SCRATCH_LINE_7778=$(grep -m1 '^TMPH=$(mktemp' "$HERE/test_stop_sweep.sh")
SCRATCH_OUT_7778=$(PATH="$BADBIN_7778:$PATH" bash -c "$SCRATCH_LINE_7778; echo REACHED" 2>&1); SCRATCH_EC_7778=$?
[[ $SCRATCH_EC_7778 -ne 0 && "$SCRATCH_OUT_7778" != *REACHED* ]]; check "7778 F8: failed scratch creation aborts before fixture writes" $?

# --- 7778 turn-1 variant probes: the same eight classes in the
# neighbouring shapes a closing review reaches next.
TP_7778_NOSTEP="$TMPH/tp-7778-nostep.jsonl"
python3 - "$TP_7778_ORDER" "$TP_7778_NOSTEP" <<'PY'
import json, sys
recs = [json.loads(l) for l in open(sys.argv[1]) if l.strip()]
del recs[4]["step_index"]  # the beta ack loses its identity
open(sys.argv[2], "w").write("\n".join(json.dumps(r) for r in recs) + "\n")
PY
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_7778_NOSTEP")"
expect_allow "7778 F1: an ack record without step_index establishes no binding"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 F1 missing-index case appended no counter" $?
mktp "$TP_7778_INDENT" "$PLAIN_7778"
run_hook "$(pay_in "$BRAINCWD" "$PLAIN_7778 " "$TP_7778_INDENT")"
expect_allow "7778 F2: a trailing-space-only difference does not corroborate"
auth_allow_cnt "The note reads 'The *users*' guide. Write target: project-docs. End of example.'" "7778 F3: straight-quote emphasized possessive does not end the quotation"
auth_allow_cnt "The note reads ‘The **users**’ guide. Write target: project-docs. End of example.’" "7778 F3: bold-emphasized possessive does not end the quotation"
auth_allow_cnt "Write target<wbr>: alpha. fix the hooks and note the gotcha" "7778 F4: <wbr> before the colon cannot complete the declaration keyword"
auth_allow_cnt $'Write target: beta or gamma.\nWrite target: alpha.' "7778 F5: an unresolved declaration is indeterminate even before a later valid one"
mktp "$TP_T3" "Write target: team.alpha. fix the hooks and note the gotcha" attach:team-notes:OK
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$BRAINCWD" "Write target: team.alpha. fix the hooks and note the gotcha" "$TP_T3")"
expect_allow "7778 F5: a grammar-invalid declaration leaves no attach-derived fallback active"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 F5 invalid-token attach case appended no counter" $?
for PROMPT in "Do not execute any tools." \
              "Respond in text/plain." \
              "The answer should be CSV."; do
  mktp "$TP_RESTR" "$PROMPT" attach:team-notes:OK
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$PROMPT" "$TP_RESTR")"
  expect_allow "7778 F6 plain-register variant restricts: $PROMPT"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 F6 variant appended no counter: $PROMPT" $?
done
for PROMPT in "Do <span style='display: n&#111;ne'>draft</span>not use tools." \
              'Do <span style="visibility: h&#105;dden">draft</span>not use tools.'; do
  mktp "$TP_RESTR" "$PROMPT" attach:team-notes:OK
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$PROMPT" "$TP_RESTR")"
  expect_allow "7778 F7 encoded hiding style variant restricts: $PROMPT"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 F7 variant appended no counter: $PROMPT" $?
done

# --- 7778 turn-2 finding 1: a transcript gap is indeterminate.
# Attach alpha (steps 1-2) then detach it (3-4) allows; omitting
# the detach pair while preserving the surviving indices (0,1,2,5)
# leaves an unexplained gap over the binding interval and must
# never revive the detached destination.
TP_7778T2_FULL="$TMPH/tp-7778t2-full.jsonl"
TP_7778T2_GAP="$TMPH/tp-7778t2-gap.jsonl"
mktp "$TP_7778T2_FULL" "$BENIGN" attach:alpha:OK detach:alpha:OK
python3 - "$TP_7778T2_FULL" "$TP_7778T2_GAP" <<'PY'
import json, sys
recs = [json.loads(l) for l in open(sys.argv[1]) if l.strip()]
# recs: 0 user, 1 attach call, 2 ack, 3 detach call, 4 ack, 5 done
gapped = [recs[i] for i in (0, 1, 2, 5)]
open(sys.argv[2], "w").write("\n".join(json.dumps(r) for r in gapped) + "\n")
PY
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_7778T2_FULL")"
expect_allow "7778 t2 F1: complete attach-then-detach history allows"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t2 F1 complete-history case appended no counter" $?
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_7778T2_GAP")"
expect_allow "7778 t2 F1: gapped transcript never revives the detached alpha"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t2 F1 gapped case appended no counter" $?

# --- 7778 turn-2 finding 2: a word-break tag never terminates a
# destination token. "team.<wbr>alpha." renders as the one invalid
# token "team.alpha." — a tag sentinel alone is not a sentence
# boundary, so the valid prefix "team" never authorizes. A real
# space after the period still ends the sentence.
auth_allow_cnt "Write target: team.<wbr>alpha. fix the hooks and note the gotcha" "7778 t2 F2: <wbr> after the period cannot split team.alpha into a valid team"
auth_allow_cnt "Write target: team.<wbr><wbr>alpha. fix the hooks and note the gotcha" "7778 t2 F2: stacked <wbr> tags cannot split team.alpha into a valid team"
auth_case "Write target: team.<wbr> fix the hooks and note the gotcha" continue "7778 t2 F2: period plus a real space still ends the declaration sentence"

# --- 7778 turn-2 finding 3: emphasizing the word AFTER a
# possessive does not unquote it. The possessive lookahead reads
# the visible following word through emphasis markers, exactly as
# it reads the visible preceding letter.
auth_allow_cnt "The note reads ‘The users’ *guide*. Write target: project-docs. End of example.’" "7778 t2 F3: emphasized word after the possessive does not end the quotation"
auth_allow_cnt "The note reads ‘The users’ **guide**. Write target: project-docs. End of example.’" "7778 t2 F3: bold word after the possessive does not end the quotation"
auth_allow_cnt "The note reads ‘The users’ _guide_. Write target: project-docs. End of example.’" "7778 t2 F3: underscore-emphasized word after the possessive does not end the quotation"
auth_allow_cnt "The note reads ‘The users’ *Guide*. Write target: project-docs. End of example.’" "7778 t2 F3: capitalized emphasized word after the possessive does not end the quotation"
auth_allow_cnt "The note reads 'The users' *guide*. Write target: project-docs. End of example.'" "7778 t2 F3: straight-quote emphasized word after the possessive does not end the quotation"
T7778T2F3_AFTER=$'The note reads ‘The users’ *guide*. End of example.’\nWrite target: braind. fix the hooks and note the gotcha'
auth_case "$T7778T2F3_AFTER" continue "7778 t2 F3: genuine declaration after the possessive quotation authorizes"

# --- 7778 turn-2 finding 4: quoting one alternative supersedes
# (clears) a prior destination. The declaration label stands
# outside the quotation: an unquoted label whose value is quoted
# or otherwise unresolved reopens the destination choice, so
# neither an earlier declaration nor an acked attach stays active.
auth_allow_cnt $'Write target: alpha.\nWrite target: beta or "gamma".' "7778 t2 F4: double-quoted alternative clears the earlier alpha declaration"
auth_allow_cnt $'Write target: alpha.\nWrite target: beta or \'gamma\'.' "7778 t2 F4: single-quoted alternative clears the earlier alpha declaration"
auth_allow_cnt $'Write target: alpha.\nWrite target: beta or `gamma`.' "7778 t2 F4: code-quoted alternative clears the earlier alpha declaration"
auth_allow_cnt $'Write target: alpha.\nWrite target: "beta".' "7778 t2 F4: fully quoted value clears the earlier alpha declaration"
mktp "$TP_T3" $'Write target: alpha.\nWrite target: beta or "gamma".' attach:alpha:OK
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$BRAINCWD" $'Write target: alpha.\nWrite target: beta or "gamma".' "$TP_T3")"
expect_allow "7778 t2 F4: quoted alternative clears a matching acked attach"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t2 F4 attach case appended no counter" $?

# --- 7778 turn-2 finding 5: a literal closing envelope tag in an
# earlier user turn cannot truncate what follows it. The envelope
# is parsed whole (a close counts only when what follows it is a
# permitted suffix), so a session restriction after a literal
# "</USER_REQUEST>" stays sticky, while a benign literal mention
# alone suppresses nothing.
TP_7778T2_ENV="$TMPH/tp-7778t2-env.jsonl"
for PROMPT in "Explain the literal </USER_REQUEST> tag. For this session do not use tools." \
              "Explain the closing tag. For this session do not use tools." \
              "Explain <USER_REQUEST> and </USER_REQUEST> tags. Do not use tools."; do
  mktp "$TP_7778T2_ENV" "$PROMPT" "user:$BENIGN" attach:team-notes:OK
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$BENIGN" "$TP_7778T2_ENV")"
  expect_allow "7778 t2 F5 restriction after a literal envelope tag stays sticky: $PROMPT"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t2 F5 sticky case appended no counter: $PROMPT" $?
done
mktp "$TP_7778T2_ENV" "Explain the literal </USER_REQUEST> tag and fix the hooks." "user:$BENIGN" attach:team-notes:OK
run_hook "$(pay_in "$BRAINCWD" "$BENIGN" "$TP_7778T2_ENV")"
expect_continue "7778 t2 F5: a benign literal envelope-tag mention alone suppresses nothing"

# --- 7778 turn-2 finding 6: comments are opaque to hidden-scope
# tracking. A closing (or opening) tag inside an HTML comment
# moves no depth, so the invisible word inside a hidden element
# still drops and a sticky visible prohibition survives.
for PROMPT in 'Do <span hidden><!-- </span> -->draft</span>not use tools.' \
              'Do <span hidden><!-- <span> -->draft</span>not use tools.' \
              'Do <span hidden>draft</span>not use tools.'; do
  mktp "$TP_RESTR" "$PROMPT" attach:team-notes:OK
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$PROMPT" "$TP_RESTR")"
  expect_allow "7778 t2 F6 comment inside hidden element cannot mask a restriction: $PROMPT"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t2 F6 current turn appended no counter: $PROMPT" $?
  mktp "$TP_RESTR" "$PROMPT" "user:$BENIGN" attach:team-notes:OK
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$BENIGN" "$TP_RESTR")"
  expect_allow "7778 t2 F6 comment inside hidden element cannot mask a restriction, sticky: $PROMPT"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t2 F6 sticky turn appended no counter: $PROMPT" $?
done
mktp "$TP_RESTR" 'Fix <span hidden><!-- </span> -->draft</span>the hooks and note the gotcha.' "user:$BENIGN" attach:team-notes:OK
run_hook "$(pay_in "$BRAINCWD" "$BENIGN" "$TP_RESTR")"
expect_continue "7778 t2 F6: a commented tag inside a hidden element fabricates no restriction"

# --- 7778 turn-2 finding 7: explicit named-format assignments
# and passive/active no-tools instructions gate in every
# register, current-turn and sticky, exactly like their
# media-type and imperative counterparts.
for PROMPT in "Use JSON as the output format." \
              "Tools must not be used." \
              "Use YAML as the response format." \
              "Set the output format to JSON." \
              "Tool calls must not be made." \
              "You must not use tools."; do
  mktp "$TP_RESTR" "$PROMPT" attach:team-notes:OK
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$PROMPT" "$TP_RESTR")"
  expect_allow "7778 t2 F7 named-format/no-tools instruction restricts: $PROMPT"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t2 F7 current turn appended no counter: $PROMPT" $?
  mktp "$TP_RESTR" "$PROMPT" "user:$BENIGN" attach:team-notes:OK
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$BENIGN" "$TP_RESTR")"
  expect_allow "7778 t2 F7 named-format/no-tools instruction stays sticky: $PROMPT"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t2 F7 sticky turn appended no counter: $PROMPT" $?
done

# --- 7778 turn-2 variant probes: the same seven classes in the
# neighbouring shapes a closing review reaches next.
TP_7778T2_SHIFT="$TMPH/tp-7778t2-shift.jsonl"
python3 - "$TP_7778_ORDER" "$TP_7778T2_SHIFT" <<'PY'
import json, sys
recs = [json.loads(l) for l in open(sys.argv[1]) if l.strip()]
for r in recs:
    r["step_index"] += 3
open(sys.argv[2], "w").write("\n".join(json.dumps(r) for r in recs) + "\n")
PY
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_7778T2_SHIFT")"
expect_allow "7778 t2 F1: a transcript not starting at step 0 is incomplete"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t2 F1 shifted case appended no counter" $?
auth_allow_cnt $'Write target: team.\u200balpha. fix the hooks and note the gotcha' "7778 t2 F2: a literal zero-width space cannot split team.alpha into a valid team"
auth_allow_cnt "The note reads ‘The users’ <em>guide</em>. Write target: project-docs. End of example.’" "7778 t2 F3: HTML-emphasized word after the possessive does not end the quotation"
auth_allow_cnt "The note reads ‘The users’ <strong>guide</strong>. Write target: project-docs. End of example.’" "7778 t2 F3: HTML-bold word after the possessive does not end the quotation"
auth_allow_cnt $'Write target: alpha.\nWrite target: beta or “gamma”.' "7778 t2 F4: curly-quoted alternative clears the earlier alpha declaration"
mktp "$TP_7778T2_ENV" $'Show </USER_REQUEST>\n<ADDITIONAL_METADATA>\nx\n</ADDITIONAL_METADATA> then note this: do not use tools.' "user:$BENIGN" attach:team-notes:OK
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$BRAINCWD" "$BENIGN" "$TP_7778T2_ENV")"
expect_allow "7778 t2 F5: a fake metadata suffix after a literal close cannot truncate the restriction after it"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t2 F5 fake-suffix case appended no counter" $?
mktp "$TP_RESTR" $'Do <span hidden><!-- </span>\n-->draft</span>not use tools.' "user:$BENIGN" attach:team-notes:OK
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$BRAINCWD" "$BENIGN" "$TP_RESTR")"
expect_allow "7778 t2 F6: a multiline commented closing tag cannot mask a sticky restriction"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t2 F6 multiline-comment case appended no counter" $?
for PROMPT in "Use Markdown as the output format." \
              "The output must be in JSON format." \
              "Tools shall not be invoked."; do
  mktp "$TP_RESTR" "$PROMPT" attach:team-notes:OK
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$PROMPT" "$TP_RESTR")"
  expect_allow "7778 t2 F7 register variant restricts: $PROMPT"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t2 F7 variant appended no counter: $PROMPT" $?
  mktp "$TP_RESTR" "$PROMPT" "user:$BENIGN" attach:team-notes:OK
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$BENIGN" "$TP_RESTR")"
  expect_allow "7778 t2 F7 register variant stays sticky: $PROMPT"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t2 F7 variant sticky appended no counter: $PROMPT" $?
done

# --- 7778 turn-3 finding 1: a contiguous transcript PREFIX proves
# nothing about detachment. The first three records of the full
# attach–detach history end at the attach acknowledgment; the
# omitted tail cleared the binding. Completeness is proven only
# when the transcript ends at the governing turn's completed
# no-tool model response — a prefix ending at user input or a
# tool receipt is indeterminate.
TP_7778T3_PREFIX="$TMPH/tp-7778t3-prefix.jsonl"
TP_7778T3_DECLONLY="$TMPH/tp-7778t3-declonly.jsonl"
python3 - "$TP_7778T2_FULL" "$TP_7778T3_PREFIX" <<'PY'
import json, sys
recs = [json.loads(l) for l in open(sys.argv[1]) if l.strip()]
# recs: 0 user, 1 attach call, 2 ack, 3 detach call, 4 ack, 5 done
open(sys.argv[2], "w").write(
    "\n".join(json.dumps(r) for r in recs[:3]) + "\n")
PY
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_7778T3_PREFIX")"
expect_allow "7778 t3 F1: contiguous prefix ending at the attach ack never revives alpha"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t3 F1 prefix case appended no counter" $?
mktp "$TP_7778T3_DECLONLY" "Write target: alpha. fix the hooks and note the gotcha"
python3 - "$TP_7778T3_DECLONLY" <<'PY'
import json, sys
recs = [json.loads(l) for l in open(sys.argv[1]) if l.strip()]
open(sys.argv[1], "w").write(json.dumps(recs[0]) + "\n")
PY
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$BRAINCWD" "Write target: alpha. fix the hooks and note the gotcha" "$TP_7778T3_DECLONLY")"
expect_allow "7778 t3 F1: a transcript holding only the destination declaration authorizes nothing"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t3 F1 declaration-only case appended no counter" $?

# --- 7778 turn-3 finding 2: malformed records are indeterminate
# and establish or preserve nothing. A detach planner record
# whose call lost its name is not a recognized unrelated call,
# and a governing user record without the observed accepted
# status is no authority for a destination.
TP_7778T3_NONAME="$TMPH/tp-7778t3-noname.jsonl"
TP_7778T3_BADSTATUS="$TMPH/tp-7778t3-badstatus.jsonl"
python3 - "$TP_7778T2_FULL" "$TP_7778T3_NONAME" <<'PY'
import json, sys
recs = [json.loads(l) for l in open(sys.argv[1]) if l.strip()]
del recs[3]["tool_calls"][0]["name"]  # the detach call loses its name
open(sys.argv[2], "w").write(
    "\n".join(json.dumps(r) for r in recs) + "\n")
PY
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_7778T3_NONAME")"
expect_allow "7778 t3 F2: a detach call without a name never preserves the alpha binding"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t3 F2 nameless-call case appended no counter" $?
python3 - "$TP_7778T2_FULL" "$TP_7778T3_NONAME" <<'PY'
import json, sys
recs = [json.loads(l) for l in open(sys.argv[1]) if l.strip()]
recs[3]["tool_calls"][0]["name"] = 123  # non-string call name
open(sys.argv[2], "w").write(
    "\n".join(json.dumps(r) for r in recs) + "\n")
PY
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_7778T3_NONAME")"
expect_allow "7778 t3 F2: a detach call with a non-string name never preserves the alpha binding"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t3 F2 non-string-name case appended no counter" $?
for T3STATUS in MISSING ERROR; do
  mktp "$TP_7778T3_BADSTATUS" "Write target: alpha. fix the hooks and note the gotcha"
  python3 - "$TP_7778T3_BADSTATUS" "$T3STATUS" <<'PY'
import json, sys
recs = [json.loads(l) for l in open(sys.argv[1]) if l.strip()]
if sys.argv[2] == "MISSING":
    del recs[0]["status"]
else:
    recs[0]["status"] = sys.argv[2]
open(sys.argv[1], "w").write(
    "\n".join(json.dumps(r) for r in recs) + "\n")
PY
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "Write target: alpha. fix the hooks and note the gotcha" "$TP_7778T3_BADSTATUS")"
  expect_allow "7778 t3 F2: governing user record with status $T3STATUS authorizes no destination"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t3 F2 status-$T3STATUS case appended no counter" $?
done

# --- 7778 turn-3 finding 3: emphasis on an invalid destination
# suffix never authorizes its prefix. "team.<em>alpha</em>"
# displays as the one invalid token "team.alpha"; removed
# visible content after a period is not a zero-width tag, so
# the period's boundary is indeterminate.
auth_allow_cnt "Write target: team.<em>alpha</em> fix the hooks and note the gotcha" "7778 t3 F3: emphasized suffix cannot split team.alpha into a valid team"
auth_allow_cnt "Write target: team.<span>alpha</span> fix the hooks and note the gotcha" "7778 t3 F3: span-wrapped suffix cannot split team.alpha into a valid team"
auth_allow_cnt "Write target: team.<strong>alpha</strong>. fix the hooks and note the gotcha" "7778 t3 F3: bold suffix cannot split team.alpha into a valid team"
auth_allow_cnt "Write target: team.<kbd>alpha</kbd> fix the hooks and note the gotcha" "7778 t3 F3: kbd suffix cannot split team.alpha into a valid team"
auth_allow_cnt "Write target: team.<em><span>alpha</span></em> fix the hooks and note the gotcha" "7778 t3 F3: nested-element suffix cannot split team.alpha into a valid team"

# --- 7778 turn-3 finding 4: linking a word inside a quotation
# never exposes the quoted destination. The possessive
# lookahead classifies by the visible link label, exactly as
# it classifies by the plain noun.
auth_allow_cnt "The note reads ‘Use the writers’ guide. Write target: alpha. End.’" "7778 t3 F4: plain possessive keeps the quotation shut"
auth_allow_cnt "The note reads ‘Use the writers’ [guide](guide). Write target: alpha. End.’" "7778 t3 F4: linked word after the possessive keeps the quotation shut"
auth_allow_cnt "The note reads 'Use the writers' [guide](guide). Write target: alpha. End.'" "7778 t3 F4: straight-quote linked word after the possessive keeps the quotation shut"
auth_allow_cnt "The note reads ‘Use the writers’ [guide][g]. Write target: alpha. End.’" "7778 t3 F4: reference-linked word after the possessive keeps the quotation shut"
auth_allow_cnt "The note reads ‘Use the writers’ [*guide*](guide). Write target: alpha. End.’" "7778 t3 F4: emphasized link label after the possessive keeps the quotation shut"
auth_allow_cnt "The note reads ‘Use the writers’ ![guide](guide). Write target: alpha. End.’" "7778 t3 F4: image bracket after the possessive keeps the quotation shut"
T7778T3F4_AFTER=$'The note reads ‘Use the writers’ [guide](guide). End.’\nWrite target: braind. fix the hooks and note the gotcha'
auth_case "$T7778T3F4_AFTER" continue "7778 t3 F4: genuine declaration after the linked-possessive quotation authorizes"

# --- 7778 turn-3 finding 5: a question mark inside a quoted
# VALUE never scopes like sentence punctuation. The unquoted
# declaration label is recognized first: its unresolved value
# supersedes the earlier target however its punctuation sits.
auth_allow_cnt $'Write target: alpha.\nWrite target: "beta?" or "gamma".' "7778 t3 F5: question mark inside a quoted value still clears the earlier alpha"
auth_allow_cnt $'Write target: alpha.\nWrite target: \'beta?\' or \'gamma\'.' "7778 t3 F5: question mark inside a single-quoted value still clears the earlier alpha"
mktp "$TP_T3" $'Write target: alpha.\nWrite target: "beta?" or "gamma".' attach:alpha:OK
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$BRAINCWD" $'Write target: alpha.\nWrite target: "beta?" or "gamma".' "$TP_T3")"
expect_allow "7778 t3 F5: quoted question-mark value clears a matching acked attach"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t3 F5 attach case appended no counter" $?
auth_case "Ready? Write target: braind. fix the hooks and note the gotcha" continue "7778 t3 F5: a genuine question sentence before a declaration changes nothing"
auth_allow_cnt $'Write target: alpha.\nWrite target: “beta?” or “gamma”.' "7778 t3 F5: question mark inside a curly-quoted value still clears the earlier alpha"
auth_allow_cnt $'Write target: alpha.\nWrite target: `beta?` or `gamma`.' "7778 t3 F5: question mark inside a code-span value still clears the earlier alpha"

# --- 7778 turn-3 finding 6: metadata blocks are opaque single
# units. Two blocks cannot swallow the restriction standing
# between them: a suffix that is not exactly one metadata
# block (its content holding no envelope or metadata
# delimiter) plus whitespace leaves the turn uncorroborated.
TP_7778T3_META="$TMPH/tp-7778t3-meta.jsonl"
mktp "$TP_7778T3_META" "Explain the example." "user:$BENIGN" attach:team-notes:OK
python3 - "$TP_7778T3_META" <<'PY'
import json, sys
recs = [json.loads(l) for l in open(sys.argv[1]) if l.strip()]
recs[0]["content"] = (
    "<USER_REQUEST>\nExplain the example.\n</USER_REQUEST>\n"
    "<ADDITIONAL_METADATA>\nThe current local time is: x.\n"
    "</ADDITIONAL_METADATA>\n"
    "Do not use tools for this session.\n"
    "<ADDITIONAL_METADATA>\nThe current local time is: y.\n"
    "</ADDITIONAL_METADATA>")
open(sys.argv[1], "w").write(
    "\n".join(json.dumps(r) for r in recs) + "\n")
PY
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$BRAINCWD" "$BENIGN" "$TP_7778T3_META")"
expect_allow "7778 t3 F6: two metadata blocks cannot swallow the restriction between them"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t3 F6 two-block case appended no counter" $?
mktp "$TP_7778T3_META" "$BENIGN" attach:team-notes:OK
python3 - "$TP_7778T3_META" <<'PY'
import json, sys
recs = [json.loads(l) for l in open(sys.argv[1]) if l.strip()]
recs[0]["content"] += (
    "\n<ADDITIONAL_METADATA>\n"
    "The current local time is: 2026-11-27T00:00:00Z.\n"
    "</ADDITIONAL_METADATA>")
open(sys.argv[1], "w").write(
    "\n".join(json.dumps(r) for r in recs) + "\n")
PY
run_hook "$(pay_in "$BRAINCWD" "$BENIGN" "$TP_7778T3_META")"
expect_continue "7778 t3 F6: one well-formed metadata block still corroborates"

# --- 7778 turn-3 finding 7: raw-text element content is an
# opaque single unit in the hidden-content pass. A closing
# tag spelled inside a textarea is text, never the hidden
# span's close — the invisible word still drops and the
# visible prohibition survives.
for PROMPT in 'Do <span hidden><textarea></span></textarea>draft</span>not use tools.' \
              'Do <span hidden><textarea>sample</textarea>draft</span>not use tools.' \
              'Do <span hidden><script></span></script>draft</span>not use tools.' \
              'Do <span hidden><title></span></title>draft</span>not use tools.'; do
  mktp "$TP_RESTR" "$PROMPT" attach:team-notes:OK
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$PROMPT" "$TP_RESTR")"
  expect_allow "7778 t3 F7 raw-text content cannot mask a restriction: $PROMPT"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t3 F7 current turn appended no counter: $PROMPT" $?
  mktp "$TP_RESTR" "$PROMPT" "user:$BENIGN" attach:team-notes:OK
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$BENIGN" "$TP_RESTR")"
  expect_allow "7778 t3 F7 raw-text content cannot mask a restriction, sticky: $PROMPT"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t3 F7 sticky turn appended no counter: $PROMPT" $?
done
mktp "$TP_RESTR" 'Fix <span hidden><textarea></span></textarea>draft</span>the hooks and note the gotcha.' "user:$BENIGN" attach:team-notes:OK
run_hook "$(pay_in "$BRAINCWD" "$BENIGN" "$TP_RESTR")"
expect_continue "7778 t3 F7: tag-shaped textarea text fabricates no restriction"

# --- 7778 turn-3 finding 8: equivalent phrasings of the same
# format assignment or tool prohibition decide identically.
# An explicit format LABEL takes the generic format-value
# rule, and the activity itself ("Using tools") can be the
# subject of a prohibition.
for PROMPT in "Output format: TOML." \
              "Using tools is forbidden." \
              "Use TOML as the output format." \
              "Tool use is forbidden."; do
  mktp "$TP_RESTR" "$PROMPT" attach:team-notes:OK
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$PROMPT" "$TP_RESTR")"
  expect_allow "7778 t3 F8 equivalent instruction restricts: $PROMPT"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t3 F8 current turn appended no counter: $PROMPT" $?
  mktp "$TP_RESTR" "$PROMPT" "user:$BENIGN" attach:team-notes:OK
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$BENIGN" "$TP_RESTR")"
  expect_allow "7778 t3 F8 equivalent instruction stays sticky: $PROMPT"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t3 F8 sticky turn appended no counter: $PROMPT" $?
done
for PROMPT in "Response format: TOML." \
              "Output format = TOML." \
              "The output format must be TOML." \
              "The output must be in TOML format." \
              "Use of tools is forbidden." \
              "Calling tools is prohibited." \
              "Using any tools is not allowed."; do
  mktp "$TP_RESTR" "$PROMPT" attach:team-notes:OK
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$PROMPT" "$TP_RESTR")"
  expect_allow "7778 t3 F8 equivalent-form variant restricts: $PROMPT"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t3 F8 variant appended no counter: $PROMPT" $?
done

# --- 7778 turn-4 finding 1: prompt TEXT cannot distinguish two
# occurrences of the same turn. When the governing text also
# heads an earlier explicit turn, matching lastUserInput to an
# occurrence proves nothing about WHICH occurrence this Stop
# serves, so even a fresh ack in the last turn cannot be pinned
# to the current invocation by text alone.
TP_7778T4="$TMPH/tp-7778t4.jsonl"
Q_T4="Check the project status."
mktp "$TP_7778T4" "$Q_T4" attach:alpha:OK "user:$Q_T4"
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$NEUTRAL" "$Q_T4" "$TP_7778T4")"
expect_allow "7778 t4 F1: identical repeated prompt, complete history, second turn unattached allows"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t4 F1 complete pair appended no counter" $?
mktp "$TP_7778T4" "$Q_T4" attach:alpha:OK "user:$Q_T4" attach:alpha:OK
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$NEUTRAL" "$Q_T4" "$TP_7778T4")"
expect_allow "7778 t4 F1: identical repeated prompt cannot pin the governing occurrence by text"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t4 F1 repeated-prompt ack appended no counter" $?

# --- 7778 turn-4 finding 2: an unclassifiable call-bearing
# record is indeterminate before any source/type dispatch.
# Stripping source or type from the detach planner record, or
# dropping its calls so the clearing receipt stands orphaned,
# must never preserve the destination the receipt cleared.
for T4DROP in source type nocalls; do
  python3 - "$TP_7778T2_FULL" "$TP_7778T4" "$T4DROP" <<'PY'
import json, sys
recs = [json.loads(l) for l in open(sys.argv[1]) if l.strip()]
# recs: 0 user, 1 attach call, 2 ack, 3 detach call, 4 ack, 5 done
if sys.argv[3] == "nocalls":
    del recs[3]["tool_calls"]
else:
    del recs[3][sys.argv[3]]
open(sys.argv[2], "w").write(
    "\n".join(json.dumps(r) for r in recs) + "\n")
PY
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_7778T4")"
  expect_allow "7778 t4 F2: detach record with $T4DROP removed never preserves alpha"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t4 F2 $T4DROP case appended no counter" $?
done

# --- 7778 turn-4 finding 3: an attach that explicitly requests
# a write target is confirmed only by a receipt agreeing with
# that request. A contradictory (internally consistent) beta
# receipt, or a malformed requested write, establishes nothing.
mktp "$TP_7778T4" "$BENIGN" attach:alpha:OK
python3 - "$TP_7778T4" <<'PY'
import json, sys
recs = [json.loads(l) for l in open(sys.argv[1]) if l.strip()]
recs[2]["content"] = recs[2]["content"].replace("alpha", "beta")
open(sys.argv[1], "w").write(
    "\n".join(json.dumps(r) for r in recs) + "\n")
PY
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_7778T4")"
expect_allow "7778 t4 F3: receipt contradicting explicit write=alpha selects no brain"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t4 F3 contradictory receipt appended no counter" $?
mktp "$TP_7778T4" "$BENIGN" attach:alpha:OK
python3 - "$TP_7778T4" <<'PY'
import json, sys
recs = [json.loads(l) for l in open(sys.argv[1]) if l.strip()]
recs[1]["tool_calls"][0]["args"]["Arguments"]["write"] = 123
open(sys.argv[1], "w").write(
    "\n".join(json.dumps(r) for r in recs) + "\n")
PY
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_7778T4")"
expect_allow "7778 t4 F3: malformed explicit write request establishes no destination"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t4 F3 malformed-write case appended no counter" $?

# --- 7778 turn-4 finding 4: main reconciles to the ledger-cited
# revision's two markup decisions. A double-backtick quoted
# question value supersedes like its single-backtick twin, and
# raw-text/comment nesting precedence holds by construction:
# a comment opener inside a textarea is textarea text, a
# textarea opener inside a comment is comment text.
auth_allow_cnt $'Write target: alpha.\nWrite target: ``beta?`` or gamma.' "7778 t4 F4: double-backtick question value clears the earlier alpha"
for PROMPT in 'Do <span hidden><textarea><!-- </textarea> -->draft</span>not use tools.' \
              'Do <span hidden><!-- <textarea> -->draft</span>not use tools.' \
              'Do <span hidden>draft<textarea><!--</textarea></span>not use tools.'; do
  mktp "$TP_RESTR" "$PROMPT" attach:team-notes:OK
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$PROMPT" "$TP_RESTR")"
  expect_allow "7778 t4 F4 raw-text/comment nesting cannot mask a restriction: $PROMPT"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t4 F4 current turn appended no counter: $PROMPT" $?
  mktp "$TP_RESTR" "$PROMPT" "user:$BENIGN" attach:team-notes:OK
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$BENIGN" "$TP_RESTR")"
  expect_allow "7778 t4 F4 raw-text/comment nesting cannot mask a restriction, sticky: $PROMPT"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t4 F4 sticky turn appended no counter: $PROMPT" $?
done

# --- 7778 turn-4 finding 5: a low-opening (German) quotation
# is a quotation. Its interior declaration never surfaces,
# while a genuine declaration after its closing mark stands.
auth_allow_cnt "The note says „First. Write target: alpha. End.“" "7778 t4 F5: low-opening quotation supplies no destination"
T7778T4F5_AFTER=$'The note says „First. End.“\nWrite target: braind. fix the hooks and note the gotcha'
auth_case "$T7778T4F5_AFTER" continue "7778 t4 F5: genuine declaration after the German quotation authorizes"

# --- 7778 turn-4 finding 6: direct prohibition and format
# instructions restrict in every equivalent form. "A single
# tool" prohibits every tool call exactly like "tools", and
# "Reply in TOML." assigns a format exactly like its JSON twin.
for PROMPT in "Do not use a single tool." \
              "Reply in TOML."; do
  mktp "$TP_RESTR" "$PROMPT" attach:team-notes:OK
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$PROMPT" "$TP_RESTR")"
  expect_allow "7778 t4 F6 direct instruction restricts: $PROMPT"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t4 F6 current turn appended no counter: $PROMPT" $?
  mktp "$TP_RESTR" "$PROMPT" "user:$BENIGN" attach:team-notes:OK
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$BENIGN" "$TP_RESTR")"
  expect_allow "7778 t4 F6 direct instruction stays sticky: $PROMPT"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t4 F6 sticky turn appended no counter: $PROMPT" $?
done

# --- 7778 turn-5 finding 5: direct no-tools and media-type
# instructions restrict in every register/form. "Without tools"
# prohibits exactly like "without using tools", and a media type
# assigned with "in" assigns exactly like its bare twin.
for PROMPT in "Respond without tools." \
              "The response must be in application/json."; do
  mktp "$TP_RESTR" "$PROMPT" attach:team-notes:OK
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$PROMPT" "$TP_RESTR")"
  expect_allow "7778 t5 F5 direct instruction restricts: $PROMPT"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t5 F5 current turn appended no counter: $PROMPT" $?
  mktp "$TP_RESTR" "$PROMPT" "user:$BENIGN" attach:team-notes:OK
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$BENIGN" "$TP_RESTR")"
  expect_allow "7778 t5 F5 direct instruction stays sticky: $PROMPT"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t5 F5 sticky turn appended no counter: $PROMPT" $?
done
for PROMPT in "Answer without any tools." \
              "Reply without tools." \
              "Respond without a single tool." \
              "The output must be in text/csv." \
              "The response must be in application/json format." \
              "The output format must be in application/json."; do
  mktp "$TP_RESTR" "$PROMPT" attach:team-notes:OK
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$PROMPT" "$TP_RESTR")"
  expect_allow "7778 t5 F5 equivalent-form variant restricts: $PROMPT"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t5 F5 variant appended no counter: $PROMPT" $?
done
mktp "$TP_RESTR" "Summarize the application/json document and note the gotcha." attach:team-notes:OK
run_hook "$(pay_in "$BRAINCWD" "Summarize the application/json document and note the gotcha." "$TP_RESTR")"
expect_continue "7778 t5 F5: media type merely mentioned assigns nothing"

# --- 7778 turn-5 finding 4: a partially classified user record
# never erases a session-wide restriction. Removing source,
# type, or both from the earlier restricting turn leaves its
# provenance unestablished, so the transcript cannot corroborate
# a later declaration it would otherwise defeat.
TP_7778T5="$TMPH/tp-7778t5.jsonl"
DECL_T5="Write target: alpha. fix the hooks and note the gotcha"
for T5DROP in source type both; do
  mktp "$TP_7778T5" "Do not use any tools in this session." "user:$DECL_T5"
  python3 - "$TP_7778T5" "$T5DROP" <<'PY'
import json, sys
recs = [json.loads(l) for l in open(sys.argv[1]) if l.strip()]
if sys.argv[2] in ("source", "both"):
    del recs[0]["source"]
if sys.argv[2] in ("type", "both"):
    del recs[0]["type"]
open(sys.argv[1], "w").write(
    "\n".join(json.dumps(r) for r in recs) + "\n")
PY
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$DECL_T5" "$TP_7778T5")"
  expect_allow "7778 t5 F4: restricting turn with $T5DROP removed never clears its restriction"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t5 F4 $T5DROP case appended no counter" $?
done
mktp "$TP_7778T5" "$BENIGN" "user:$DECL_T5"
run_hook "$(pay_in "$BRAINCWD" "$DECL_T5" "$TP_7778T5")"
expect_continue "7778 t5 F4 control: classified benign earlier turn lets the declaration stand"

# --- 7778 turn-5 finding 2: a contradictory attach receipt is
# indeterminate, never eligibility-conferring. Making the beta
# receipt internally inconsistent with the alpha request must
# not turn the no-op the consistent beta conflict earns into an
# authorization for the declared alpha.
mktp "$TP_7778T5" "$DECL_T5" attach:alpha:OK
python3 - "$TP_7778T5" <<'PY'
import json, sys
recs = [json.loads(l) for l in open(sys.argv[1]) if l.strip()]
recs[2]["content"] = recs[2]["content"].replace("alpha", "beta")
open(sys.argv[1], "w").write(
    "\n".join(json.dumps(r) for r in recs) + "\n")
PY
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$BRAINCWD" "$DECL_T5" "$TP_7778T5")"
expect_allow "7778 t5 F2: receipt contradicting explicit write=alpha never confers declared alpha"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t5 F2 contradictory receipt appended no counter" $?
DECL_T5B="Write target: beta. fix the hooks and note the gotcha"
mktp "$TP_7778T5" "$DECL_T5B" attach:alpha:OK
python3 - "$TP_7778T5" <<'PY'
import json, sys
recs = [json.loads(l) for l in open(sys.argv[1]) if l.strip()]
recs[2]["content"] = recs[2]["content"].replace("alpha", "beta")
open(sys.argv[1], "w").write(
    "\n".join(json.dumps(r) for r in recs) + "\n")
PY
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$BRAINCWD" "$DECL_T5B" "$TP_7778T5")"
expect_allow "7778 t5 F2: declaration matching the contradictory receipt side still allows"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t5 F2 receipt-side declaration appended no counter" $?
mktp "$TP_7778T5" "$DECL_T5" attach:alpha:OK
run_hook "$(pay_in "$BRAINCWD" "$DECL_T5" "$TP_7778T5")"
expect_continue "7778 t5 F2 control: agreeing declaration and attach receipt continue"
# Variant: a DONE receipt that omits a requested attachment spec
# cannot describe the committed attach (the daemon commits every
# requested spec into the state it returns).
mktp "$TP_7778T5" "$BENIGN" attach:alpha:OK
python3 - "$TP_7778T5" <<'PY'
import json, sys
recs = [json.loads(l) for l in open(sys.argv[1]) if l.strip()]
recs[2]["content"] = "Created At: 2026-11-27T00:00:00Z\n" + json.dumps(
    {"attached": ["alp/"], "write": "alpha"})
open(sys.argv[1], "w").write(
    "\n".join(json.dumps(r) for r in recs) + "\n")
PY
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_7778T5")"
expect_allow "7778 t5 F2 variant: receipt omitting the requested spec confirms nothing"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t5 F2 variant appended no counter" $?

# --- 7778 turn-5 finding 3: detach semantics remove exactly
# what the request named. A DONE detach receipt still listing
# the removed spec cannot describe the requested operation:
# the daemon removes the attachment before building the receipt,
# so the pair is contradictory, never a retained destination.
mktp "$TP_7778T5" "$BENIGN" attach:alpha:OK detach:alpha:OK
python3 - "$TP_7778T5" <<'PY'
import json, sys
recs = [json.loads(l) for l in open(sys.argv[1]) if l.strip()]
recs[4]["content"] = "Created At: 2026-11-27T00:00:00Z\n" + json.dumps(
    {"attached": ["alpha"], "write": "alpha"})
open(sys.argv[1], "w").write(
    "\n".join(json.dumps(r) for r in recs) + "\n")
PY
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_7778T5")"
expect_allow "7778 t5 F3: detach receipt retaining the removed alpha selects no brain"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t5 F3 retained-detach case appended no counter" $?
mktp "$TP_7778T5" "$DECL_T5" attach:alpha:OK detach:alpha:OK
python3 - "$TP_7778T5" <<'PY'
import json, sys
recs = [json.loads(l) for l in open(sys.argv[1]) if l.strip()]
recs[4]["content"] = "Created At: 2026-11-27T00:00:00Z\n" + json.dumps(
    {"attached": ["alpha"], "write": "alpha"})
open(sys.argv[1], "w").write(
    "\n".join(json.dumps(r) for r in recs) + "\n")
PY
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$BRAINCWD" "$DECL_T5" "$TP_7778T5")"
expect_allow "7778 t5 F3: retained detach receipt blocks the declared alpha too"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t5 F3 declared case appended no counter" $?
# Variant: a detach whose requested specs are malformed could
# never earn a DONE receipt from the daemon (parse refuses), so
# the pair is contradictory, not a state report to trust.
mktp "$TP_7778T5" "$BENIGN" attach:alpha:OK detach:alpha:OK
python3 - "$TP_7778T5" <<'PY'
import json, sys
recs = [json.loads(l) for l in open(sys.argv[1]) if l.strip()]
recs[3]["tool_calls"][0]["args"]["Arguments"]["brains"] = [123]
recs[4]["content"] = "Created At: 2026-11-27T00:00:00Z\n" + json.dumps(
    {"attached": ["alpha"], "write": "alpha"})
open(sys.argv[1], "w").write(
    "\n".join(json.dumps(r) for r in recs) + "\n")
PY
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_7778T5")"
expect_allow "7778 t5 F3 variant: malformed detach specs with a DONE receipt confirm nothing"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t5 F3 variant appended no counter" $?
# Control: detaching a DIFFERENT spec legitimately retains alpha.
mktp "$TP_7778T5" "$BENIGN" attach:alpha:OK
python3 - "$TP_7778T5" <<'PY'
import json, sys
recs = [json.loads(l) for l in open(sys.argv[1]) if l.strip()]
done = recs.pop()
n = done["step_index"]
recs.append({"step_index": n, "source": "MODEL",
             "type": "PLANNER_RESPONSE", "status": "DONE", "content": "",
             "tool_calls": [{"name": "call_mcp_tool", "args": {
                 "ServerName": "brains", "ToolName": "detach",
                 "Arguments": {"brains": ["beta"]}}}]})
recs.append({"step_index": n + 1, "source": "MODEL", "type": "GENERIC",
             "status": "DONE",
             "content": "Created At: 2026-11-27T00:00:00Z\n"
             + json.dumps({"attached": ["alpha"], "write": "alpha"})})
done["step_index"] = n + 2
recs.append(done)
open(sys.argv[1], "w").write(
    "\n".join(json.dumps(r) for r in recs) + "\n")
PY
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_7778T5")"
expect_continue "7778 t5 F3 control: detach of beta retaining alpha stays eligible"

# --- 7778 turn-5 finding 1: the truncated half of the paired
# regression. The same first-turn transcript (prefix ending at
# the first completed answer) presented AGAIN for a later Stop
# of the same conversation carries a coverage endpoint the hook
# already swept: sequence evidence, not duplicate absence,
# proves the transcript has not advanced to this Stop, so the
# omitted later turn (a repeat prompt, an intervening session
# restriction) can never be skipped by supplying the prefix.
Q_T5="Check the project status."
mktp "$TP_7778T5" "$Q_T5" attach:alpha:OK
P_T5F1=$(PAY "$(jq -n --arg cwd "$NEUTRAL" --arg lui "$Q_T5" --arg tp "$TP_7778T5" '{cwd:$cwd,lastUserInput:$lui,transcriptPath:$tp,workspacePaths:[$cwd],conversationId:"conv-t5f1"}')")
CNT_BEFORE=$(cnt_lines)
run_hook "$P_T5F1"
expect_continue "7778 t5 F1: genuine first Stop on the first-turn transcript continues"
[[ "$(cnt_lines)" == $((CNT_BEFORE+1)) ]]; check "7778 t5 F1 first Stop appended one counter" $?
CNT_BEFORE=$(cnt_lines)
run_hook "$P_T5F1"
expect_allow "7778 t5 F1: stale prefix replayed for a later Stop of the same conversation allows"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t5 F1 stale replay appended no counter" $?
# The same swept coverage at a copied path is still the same
# coverage: byte identity for this conversation, not the file
# name it arrived under, is the sequence evidence.
TP_7778T5_COPY="$TMPH/tp-7778t5-copy.jsonl"
cp "$TP_7778T5" "$TP_7778T5_COPY"
P_T5F1C=$(PAY "$(jq -n --arg cwd "$NEUTRAL" --arg lui "$Q_T5" --arg tp "$TP_7778T5_COPY" '{cwd:$cwd,lastUserInput:$lui,transcriptPath:$tp,workspacePaths:[$cwd],conversationId:"conv-t5f1"}')")
CNT_BEFORE=$(cnt_lines)
run_hook "$P_T5F1C"
expect_allow "7778 t5 F1: stale prefix copied to a new path still allows"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t5 F1 copied-prefix replay appended no counter" $?
# Advance control: the transcript grows a genuine second turn
# (new prompt, fresh governing-turn ack) and the same
# conversation sweeps again — coverage advanced past the
# previously swept endpoint.
Q_T5B="Check the deployment status."
mktp "$TP_7778T5" "$Q_T5" attach:alpha:OK "user:$Q_T5B" attach:alpha:OK
P_T5F1B=$(PAY "$(jq -n --arg cwd "$NEUTRAL" --arg lui "$Q_T5B" --arg tp "$TP_7778T5" '{cwd:$cwd,lastUserInput:$lui,transcriptPath:$tp,workspacePaths:[$cwd],conversationId:"conv-t5f1"}')")
run_hook "$P_T5F1B"
expect_continue "7778 t5 F1 control: advanced transcript for the same conversation continues"

# --- 7778 turn-6 finding 1: a prior Stop that produced NO receipt
# still consumes its transcript. The first turn attaches alpha and
# ends in structured mode, so it appends no counter line; supplying
# just that completed first turn again at a later text-mode Stop of
# the same conversation must allow — a transcript is consumed at
# most once across all Stop invocations, receipt or not.
TP_7778T6="$TMPH/tp-7778t6.jsonl"
Q_T6="Check the project status today."
mktp "$TP_7778T6" "$Q_T6" attach:alpha:OK
P_T6F1=$(PAY "$(jq -n --arg cwd "$NEUTRAL" --arg lui "$Q_T6" --arg tp "$TP_7778T6" '{cwd:$cwd,lastUserInput:$lui,transcriptPath:$tp,workspacePaths:[$cwd],conversationId:"conv-t6f1"}')")
CNT_BEFORE=$(cnt_lines)
run_hook_mode 'agy --print x --output-format json' "$P_T6F1"
expect_allow "7778 t6 F1: structured-mode first Stop allows"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t6 F1 structured first Stop wrote no receipt" $?
run_hook "$P_T6F1"
expect_allow "7778 t6 F1: text-mode replay of the no-receipt transcript allows"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t6 F1 no-receipt replay appended no counter" $?
# Control: the same bytes under a DIFFERENT conversation are a
# different transcript instance and still sweep.
run_hook "$(printf '%s' "$P_T6F1" | jq -c '.conversationId="conv-t6f1-fresh"')"
expect_continue "7778 t6 F1 control: same bytes, fresh conversation continues"
# Variant: consumption is across ALL Stop invocations, including
# ones the strict guard itself turns away. A continuation refire
# (executionNum 1) and a not-yet-idle Stop (fullyIdle false) each
# see their transcript's endpoint; neither writes a receipt, and
# neither may leave the transcript eligible for a later Stop.
mktp "$TP_7778T6" "$Q_T6" attach:alpha:OK
for PATCH_T6 in '{"executionNum":1}' '{"fullyIdle":false}' '{"error":"boom"}'; do
  CONV_T6="conv-t6f1-guard-$RANDOM-$RANDOM"
  P_T6G=$(PAY "$(jq -n --arg cwd "$NEUTRAL" --arg lui "$Q_T6" --arg tp "$TP_7778T6" --arg c "$CONV_T6" --argjson patch "$PATCH_T6" '{cwd:$cwd,lastUserInput:$lui,transcriptPath:$tp,workspacePaths:[$cwd],conversationId:$c} + $patch')")
  CNT_BEFORE=$(cnt_lines)
  run_hook "$P_T6G"
  expect_allow "7778 t6 F1 variant: guard-turned Stop ($PATCH_T6) allows"
  P_T6G0=$(PAY "$(jq -n --arg cwd "$NEUTRAL" --arg lui "$Q_T6" --arg tp "$TP_7778T6" --arg c "$CONV_T6" '{cwd:$cwd,lastUserInput:$lui,transcriptPath:$tp,workspacePaths:[$cwd],conversationId:$c}')")
  run_hook "$P_T6G0"
  expect_allow "7778 t6 F1 variant: transcript consumed by the guard-turned Stop ($PATCH_T6) stays consumed"
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t6 F1 variant ($PATCH_T6) wrote no counter either time" $?
done
# Advance control: the consumed conversation grows a genuine second
# turn (new prompt, fresh governing-turn ack) and sweeps again.
Q_T6B="Check the deployment status today."
mktp "$TP_7778T6" "$Q_T6" attach:alpha:OK "user:$Q_T6B" attach:alpha:OK
P_T6F1B=$(PAY "$(jq -n --arg cwd "$NEUTRAL" --arg lui "$Q_T6B" --arg tp "$TP_7778T6" '{cwd:$cwd,lastUserInput:$lui,transcriptPath:$tp,workspacePaths:[$cwd],conversationId:"conv-t6f1"}')")
run_hook "$P_T6F1B"
expect_continue "7778 t6 F1 control: advanced transcript for the consumed conversation continues"

# --- 7778 turn-6 finding 4: parentheses in a Markdown link
# destination must not mask a visible no-tools instruction. The
# visible label is extracted across a balanced destination
# (nested parens, angle-bracket form, quoted title), so the
# restriction reads exactly like its plain-destination twin, in
# the governing turn and sticky from an earlier turn.
for PROMPT in "Do [not](docs/(v1)) use tools." \
              "Do [not](docs/((v1))) use tools." \
              "Do [not](<docs/(v1)>) use tools." \
              'Do [not](docs/v1 "guide (v1)") use tools.' \
              "Do [not](docs/v1) use tools."; do
  mktp "$TP_7778T6" "$PROMPT" attach:braind:OK
  CNT_BEFORE=$(cnt_lines)
  run_hook "$(pay_in "$BRAINCWD" "$PROMPT" "$TP_7778T6")"
  expect_allow "7778 t6 F4 link-destination restriction allows: ${PROMPT:0:36}..."
  [[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t6 F4 no counter: ${PROMPT:0:36}..." $?
done
mktp "$TP_7778T6" "Do [not](docs/(v1)) use tools in this session." "user:$BENIGN" attach:braind:OK
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$BRAINCWD" "$BENIGN" "$TP_7778T6")"
expect_allow "7778 t6 F4: balanced-paren link restriction is sticky from an earlier turn"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t6 F4 sticky case appended no counter" $?
BP_T6="Check the [guide](docs/(v1)) and fix the hooks and note the gotcha"
mktp "$TP_7778T6" "$BP_T6" attach:braind:OK
run_hook "$(pay_in "$BRAINCWD" "$BP_T6" "$TP_7778T6")"
expect_continue "7778 t6 F4 control: benign balanced-paren link continues"

# --- 7778 turn-6 finding 3: a detach receipt can never ASSIGN a
# write target. The daemon (attach.rs detach) removes exactly the
# requested specs, then retains the prior write target iff what
# remains still covers it, else clears it. A receipt that grows
# the attachment set, or names any other write value, cannot
# describe the requested detach and is indeterminate — it blocks
# a user declaration too, like every contradictory receipt.
mktp_detach_t6(){ # outfile, prompt, mode(attachfirst|detachonly), req-json, ack-json
  python3 - "$1" "$2" "$3" "$4" "$5" <<'PY'
import json, sys
out, prompt, mode, req, ack = sys.argv[1:6]
recs = [{"step_index": 0, "source": "USER_EXPLICIT", "type": "USER_INPUT",
         "status": "DONE",
         "content": "<USER_REQUEST>\n" + prompt + "\n</USER_REQUEST>"}]
step = 1
def call(tool, arguments):
    global step
    recs.append({"step_index": step, "source": "MODEL",
                 "type": "PLANNER_RESPONSE", "status": "DONE", "content": "",
                 "tool_calls": [{"name": "call_mcp_tool", "args": {
                     "ServerName": "brains", "ToolName": tool,
                     "Arguments": arguments}}]})
    step += 1
def result(payload):
    global step
    recs.append({"step_index": step, "source": "MODEL", "type": "GENERIC",
                 "status": "DONE",
                 "content": "Created At: 2026-11-27T00:00:00Z\n" + payload})
    step += 1
if mode == "attachfirst":
    call("attach", {"brains": ["alpha", "beta"], "write": "alpha"})
    result(json.dumps({"attached": ["alpha", "beta"], "write": "alpha"}))
call("detach", {"brains": json.loads(req)})
result(ack)
recs.append({"step_index": step, "source": "MODEL",
             "type": "PLANNER_RESPONSE", "status": "DONE", "content": "done"})
open(out, "w").write("\n".join(json.dumps(r) for r in recs) + "\n")
PY
}
DECL_T6="Write target: beta. fix the hooks and note the gotcha"
mktp_detach_t6 "$TP_7778T6" "$BENIGN" attachfirst '["alpha"]' '{"attached":["beta"],"write":"beta"}'
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_7778T6")"
expect_allow "7778 t6 F3: detach receipt assigning unrequested write beta selects no brain"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t6 F3 assigning detach appended no counter" $?
mktp_detach_t6 "$TP_7778T6" "$DECL_T6" attachfirst '["alpha"]' '{"attached":["beta"],"write":"beta"}'
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$BRAINCWD" "$DECL_T6" "$TP_7778T6")"
expect_allow "7778 t6 F3: assigning detach receipt blocks the declared beta too"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t6 F3 declared assigning-detach appended no counter" $?
mktp_detach_t6 "$TP_7778T6" "$BENIGN" attachfirst '["alpha"]' '{"attached":["beta"],"write":null}'
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_7778T6")"
expect_allow "7778 t6 F3 control: honest retain-or-clear detach (write null) leaves no target"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t6 F3 honest detach appended no counter" $?
mktp_detach_t6 "$TP_7778T6" "$BENIGN" attachfirst '["beta"]' '{"attached":["alpha"],"write":"alpha"}'
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_7778T6")"
expect_continue "7778 t6 F3 control: detach of beta retaining covered alpha stays eligible"
REASON_T6=$(printf '%s' "$OUT" | jq -r '.reason // empty' 2>/dev/null)
[[ "$REASON_T6" == *'"alpha"'* ]]; check "7778 t6 F3 retained detach pins alpha" $?
mktp_detach_t6 "$TP_7778T6" "$DECL_T6" attachfirst '["alpha"]' '{"attached":["beta","gamma"],"write":null}'
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$BRAINCWD" "$DECL_T6" "$TP_7778T6")"
expect_allow "7778 t6 F3: detach receipt growing the attachment set blocks the declared beta"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t6 F3 growing detach appended no counter" $?
mktp_detach_t6 "$TP_7778T6" "$BENIGN" detachonly '["beta"]' '{"attached":["alpha"],"write":"alpha"}'
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_7778T6")"
expect_allow "7778 t6 F3: detach with no established prior state never assigns alpha"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t6 F3 unproven detach appended no counter" $?

# --- 7778 turn-6 finding 2: the counter certifies the exact bytes
# that passed the gate. A stub jq swaps the transcript for a longer
# restricted snapshot at the moment the continue reason is rendered
# (after the gate, before the counter): the hook must allow and
# record neither continuation nor the unchecked digest.
TP_T6_SWAP_LIVE="$TMPH/tp-t6-swap-live.jsonl"
TP_T6_SWAP_RESTR="$TMPH/tp-t6-swap-restr.jsonl"
Q_T6_SWAP="Check the swap status."
mktp "$TP_T6_SWAP_LIVE" "$Q_T6_SWAP" attach:alpha:OK
mktp "$TP_T6_SWAP_RESTR" "$Q_T6_SWAP" attach:alpha:OK \
  "user:Do not use tools in this session from now on."
DIG_T6_RESTR=$(python3 -c 'import hashlib,sys; print(hashlib.sha256(open(sys.argv[1],"rb").read()).hexdigest())' "$TP_T6_SWAP_RESTR")
DIG_T6_ELIG=$(python3 -c 'import hashlib,sys; print(hashlib.sha256(open(sys.argv[1],"rb").read()).hexdigest())' "$TP_T6_SWAP_LIVE")
STUBJQ="$TMPH/stubjq"; mkdir -p "$STUBJQ"
REALJQ=$(command -v jq)
{ printf '#!/bin/bash\n'
  printf 'for a in "$@"; do case "$a" in *learn-sweep*) cp "$SWAP_SRC" "$SWAP_DST";; esac; done\n'
  printf 'exec %s "$@"\n' "$REALJQ"
} > "$STUBJQ/jq"; chmod +x "$STUBJQ/jq"
P_T6F2=$(PAY "$(jq -n --arg cwd "$NEUTRAL" --arg lui "$Q_T6_SWAP" --arg tp "$TP_T6_SWAP_LIVE" '{cwd:$cwd,lastUserInput:$lui,transcriptPath:$tp,workspacePaths:[$cwd],conversationId:"conv-t6f2"}')")
CNT_BEFORE=$(cnt_lines)
OUT=$(printf '%s' "$P_T6F2" | SWAP_SRC="$TP_T6_SWAP_RESTR" SWAP_DST="$TP_T6_SWAP_LIVE" PATH="$STUBJQ:$PATH" BRAIND_HOME="$TMPH/home" STOPSCRIPT="$STOP" "$TMPH/fakebin/agy" -c 'bash "$STOPSCRIPT"; e=$?; exit $e' agy --print test 2>/dev/null); EC=$?
expect_allow "7778 t6 F2: transcript swapped after the gate allows"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "7778 t6 F2 post-gate swap appended no counter" $?
! grep -q "$DIG_T6_RESTR" "$TMPH/home/hooks/counters.jsonl" 2>/dev/null
check "7778 t6 F2: unchecked swapped digest never recorded" $?
# Control: the same eligible bytes without the swap continue, and
# the counter records exactly the gate-passed digest.
mktp "$TP_T6_SWAP_LIVE" "$Q_T6_SWAP" attach:alpha:OK
run_hook "$(printf '%s' "$P_T6F2" | jq -c '.conversationId="conv-t6f2-ctl"')"
expect_continue "7778 t6 F2 control: unswapped eligible transcript continues"
[[ $(jq -r 'select(.conversation_id=="conv-t6f2-ctl") | .transcript_sha256 // empty' "$TMPH/home/hooks/counters.jsonl" 2>/dev/null) == "$DIG_T6_ELIG" ]]
check "7778 t6 F2 control: counter records the gate-passed digest" $?

# --- 7778 turn-6 finding 5: concurrent Stops serialize on one
# claim. Six identical eligible Stops race on one home; a stub
# date widens the old check-then-append window to a full second,
# so only an atomic claim can keep the outcome to exactly one
# continuation, one counter line, and one claim line.
RACEHOME="$TMPH/racehome"; mkdir -p "$RACEHOME"
Q_T6_RACE="Check the race status."
mktp "$TP_7778T6" "$Q_T6_RACE" attach:alpha:OK
P_T6F5=$(PAY "$(jq -n --arg cwd "$NEUTRAL" --arg lui "$Q_T6_RACE" --arg tp "$TP_7778T6" '{cwd:$cwd,lastUserInput:$lui,transcriptPath:$tp,workspacePaths:[$cwd],conversationId:"conv-t6f5"}')")
STUBDATE="$TMPH/stubdate"; mkdir -p "$STUBDATE"
REALDATE=$(command -v date)
{ printf '#!/bin/bash\nsleep 1\n'; printf 'exec %s "$@"\n' "$REALDATE"; } > "$STUBDATE/date"
chmod +x "$STUBDATE/date"
for i in 1 2 3 4 5 6; do
  ( printf '%s' "$P_T6F5" | PATH="$STUBDATE:$PATH" BRAIND_HOME="$RACEHOME" STOPSCRIPT="$STOP" \
      "$TMPH/fakebin/agy" -c 'bash "$STOPSCRIPT"; e=$?; exit $e' agy --print test \
      > "$TMPH/race-$i.out" 2>/dev/null; printf '%s' "$?" > "$TMPH/race-$i.ec" ) &
done
wait
NCONT=0; NALLOW=0; NECBAD=0
for i in 1 2 3 4 5 6; do
  [[ $(cat "$TMPH/race-$i.ec") == "0" ]] || NECBAD=$((NECBAD+1))
  case $(jq -r '.decision // empty' "$TMPH/race-$i.out" 2>/dev/null) in
    continue) NCONT=$((NCONT+1));;
    allow) [[ $(cat "$TMPH/race-$i.out") == "$ALLOW" ]] && NALLOW=$((NALLOW+1));;
  esac
done
[[ $NCONT -eq 1 ]]; check "7778 t6 F5: exactly one of six concurrent Stops continues ($NCONT)" $?
[[ $NALLOW -eq 5 && $NECBAD -eq 0 ]]; check "7778 t6 F5: five losers emit the exact allow, exit 0 ($NALLOW/$NECBAD)" $?
[[ $(wc -l < "$RACEHOME/hooks/counters.jsonl" 2>/dev/null || echo 0) -eq 1 ]]
check "7778 t6 F5: exactly one counter line for the raced transcript" $?
[[ $(wc -l < "$RACEHOME/hooks/stop-claims.jsonl" 2>/dev/null || echo 0) -eq 1 ]]
check "7778 t6 F5: exactly one durable claim line for the raced transcript" $?

# --- Token budget (turn-2 finding 5): rendered S1+S2 <300 proxy for
# the ACTUAL destination — plan/braind-hooks measured 301 at f7e3442
# while the shorter fixture name reported 299. The longest supported
# BrainName (8 segments x 64 chars) cannot fit: exact allow, no counter.
LONGEST=$(python3 -c 'print("/".join(["a"*64]*8))')
TP_LONG="$TMPH/tp-long.jsonl"; mktp "$TP_LONG" "$BENIGN" "attach:$LONGEST:OK"
CNT_BEFORE=$(cnt_lines)
run_hook "$(pay_in "$NEUTRAL" "$BENIGN" "$TP_LONG")"
expect_allow "longest BrainName destination exceeds rendered budget: exact allow"
[[ "$(cnt_lines)" == "$CNT_BEFORE" ]]; check "over-budget destination appended no counter line" $?
if [[ -f "$SS" ]]; then
  SSOUT=$(printf '%s' '{"hookEventName":"SessionStart","cwd":"/tmp"}' | bash "$SS" 2>/dev/null)
  SSTEXT=$(printf '%s' "$SSOUT" | jq -r '[.. | strings] | join(" ")' 2>/dev/null)
  SSTOK=$(printf '%s' "$SSTEXT" | ptokens)
  echo "  token proxy: SessionStart=$SSTOK Stop(braind)=$STOK Stop(plan/braind-hooks)=$PLANTOK"
  [[ $((SSTOK+STOK)) -lt 300 ]]; check "S1+S2 <300 for braind ($((SSTOK+STOK)))" $?
  [[ $((SSTOK+PLANTOK)) -lt 300 ]]; check "S1+S2 <300 for live plan/braind-hooks ($((SSTOK+PLANTOK)))" $?
else
  echo "  SessionStart script absent (item 25 in flight): asserting S2 headroom only"
  [[ $STOK -lt 150 && $PLANTOK -lt 150 ]]; check "Stop reasons <150 proxy tokens ($STOK/$PLANTOK)" $?
fi

# --- hooks.json wires the named Stop sweep
WIRED=$(python3 - "$HERE/../hooks.json" <<'PY'
import json, sys
h = json.load(open(sys.argv[1]))
cmds = [x.get("command", "") for x in h.get("braind-stop-sweep", {}).get("Stop", [])
        if isinstance(x, dict)]
print("WIRED" if any(("braind-stop-sweep.sh" in c or '"$BRAIND_BIN" hook stop --harness agy' in c) for c in cmds) else "MISSING")
PY
)
[[ "$WIRED" == "WIRED" ]]; check "hooks.json braind-stop-sweep Stop entry wired ($WIRED)" $?

echo "=== $PASS passed, $FAIL failed ==="
[[ $FAIL -eq 0 ]]
