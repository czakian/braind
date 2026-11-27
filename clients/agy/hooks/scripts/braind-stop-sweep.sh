#!/bin/bash
# Stop hook — S2, the last actionable warm-model capture seam (item 29).
#
# Agy 1.5.18 probe results this shape is built on (item-22 fired probes,
# plan/braind-hooks fact 01M8E46Q1NM54ZD51ASDM6ES76; item-29 Phase-A
# ordered learn-traces, fact 01M8E86MT2TMBYK5RWTZBSZN9B): Stop fires with
# a camelCase payload {continuationActive, conversationId, cwd, error,
# executionNum, fullyIdle, hookEventName, lastUserInput, transcriptPath,
# workspacePaths}; {"decision":"continue","reason":...} re-enters the
# model with the reason as a system message, and the probe-proven safe
# no-op is exactly {"decision":"allow"} (Stop requires a decision — never
# garbage, never muse-style silence). continuationActive is ALWAYS false
# (even on refires), so the loop guard is executionNum; fullyIdle=false
# is an extra Stop while background tasks still run, not a terminal stop.
# Print stdout concatenates the original and post-sweep replies, which
# corrupts exact/structured terminal output (muse 74cd lesson), so the
# shell continues only when EVERY gate below passes and model goodwill
# is only the second line (the reason itself subordinates the sweep):
#
#   1. Strict guard — continue only on exactly one JSON object with
#      hookEventName=="Stop", continuationActive === boolean false,
#      executionNum === number 0, fullyIdle === boolean true. Every
#      other shape emits the exact allow (a missing/malformed guard can
#      never authorize a re-entry loop). The payload is validated on
#      the raw bytes BEFORE Bash variable storage: Bash drops NUL
#      bytes from variables ("St\0op" would become "Stop") and jq
#      keeps only the last of duplicate keys, so a raw NUL anywhere, a
#      duplicate of any top-level field the gates consume (escaped key
#      spellings and container-valued first occurrences included), or
#      a NUL inside a consumed string value is an allow — a hidden
#      first occurrence (restricted prompt, unscoped cwd, errored
#      session, refire count) can never be overridden by a second.
#   2. Restriction gate — lastUserInput must be present and must not
#      forbid tools/writes, ask read-only, or demand an exact/structured
#      reply (muse RESTRICTED set, ported verbatim). Flag-driven
#      structured runs (--output-format json|stream-json, --json-schema)
#      carry no such words and no payload/env/transcript signal (item-29
#      live probe: same payload, env differs only in conversation id,
#      and a benign json run got its response duplicated by the
#      continuation), so the gate also inspects the agy ancestor's argv
#      via /proc: structured flags, or no agy ancestor found at all
#      (indeterminate), are allows. BRAIND_AGY_CMDLINE overrides the argv
#      source (test seam, same trust domain as the hook env). An
#      unverifiable prompt is an allow: the sweep never guesses
#      reply-safety. An errored session (non-empty error) is one too.
#   3. Scope gate — continue only for braind work: cwd or any
#      workspacePath under a .braind/brain.toml (walk-up), or an actual
#      brains call_mcp_tool in the transcript (parsed structurally from
#      tool_calls arrays — a prompt mention, a reply mention, another
#      server, or a malformed line never count). An unreadable
#      transcript degrades to cwd-scope only.
#   4. Bounded IO + counter first — input, every jq/date, the gate check
#      and the $BRAIND_HOME/hooks/counters.jsonl append each run under
#      `timeout`; the counter append must succeed BEFORE continuing.
#      ANY failure (no jq/python3/timeout, unwritable home, stall) is
#      the exact allow, exit 0. The hook never talks to the daemon.

allow(){ printf '%s\n' '{"decision":"allow"}'; exit 0; }

command -v timeout >/dev/null 2>&1 || allow
command -v jq >/dev/null 2>&1 || allow
command -v python3 >/dev/null 2>&1 || allow
# Bounded raw read + strict pre-validation (gate 1). The validator
# echoes the payload back only when it may safely enter a Bash
# variable; any rejection is the exact allow.
input=$(timeout 3 python3 -c '
import json, sys
raw = sys.stdin.buffer.read(4 * 1024 * 1024 + 1)
if not raw or len(raw) > 4 * 1024 * 1024 or b"\0" in raw:
    sys.exit(1)
try:
    text = raw.decode("utf-8").strip()
    class Pairs(list): pass
    doc, end = json.JSONDecoder(object_pairs_hook=Pairs).raw_decode(text)
except (UnicodeDecodeError, ValueError, RecursionError):
    sys.exit(1)
if end != len(text) or not isinstance(doc, Pairs):
    sys.exit(1)
CONSUMED = {"hookEventName", "continuationActive", "executionNum",
            "fullyIdle", "cwd", "lastUserInput", "transcriptPath",
            "conversationId", "error", "workspacePaths"}
seen = set()
for k, v in doc:
    if k not in CONSUMED:
        continue
    if k in seen:
        sys.exit(1)
    seen.add(k)
    vals = v if type(v) is list else [v]
    if any(isinstance(x, str) and "\0" in x for x in vals):
        sys.exit(1)
sys.stdout.buffer.write(raw)
' 2>/dev/null) || allow
[[ -n "$input" ]] || allow

# 1. Strict guard: exactly one value, an object, a Stop, first idle stop.
ok=$(printf '%s' "$input" | timeout 3 jq -se '
  length == 1
  and (.[0] | type == "object")
  and (.[0].hookEventName == "Stop")
  and (.[0].continuationActive | type == "boolean" and . == false)
  and (.[0].executionNum | type == "number" and . == 0)
  and (.[0].fullyIdle | type == "boolean" and . == true)
' 2>/dev/null) || allow
[[ "$ok" == "true" ]] || allow

cwd=$(printf '%s' "$input" | timeout 3 jq -r '.cwd // empty | if type=="string" then . else empty end' 2>/dev/null) || allow
lui=$(printf '%s' "$input" | timeout 3 jq -r '.lastUserInput // empty | if type=="string" then . else empty end' 2>/dev/null) || allow
tp=$(printf '%s' "$input" | timeout 3 jq -r '.transcriptPath // empty | if type=="string" then . else empty end' 2>/dev/null) || allow
conv=$(printf '%s' "$input" | timeout 3 jq -r '.conversationId // empty | if type=="string" then . else empty end' 2>/dev/null) || allow
err=$(printf '%s' "$input" | timeout 3 jq -r '.error // empty | if type=="string" then . else empty end' 2>/dev/null) || allow
# Newline-join workspacePaths (agy paths with newlines are out of scope).
wsp=$(printf '%s' "$input" | timeout 3 jq -r '.workspacePaths // [] | if type=="array" then (.[] | if type=="string" then . else empty end) else empty end' 2>/dev/null) || allow

# 2+3. Restriction and scope gates (bounded; any failure or uncertainty
# is an allow).
command -v python3 >/dev/null 2>&1 || allow
verdict=$(WSP="$wsp" timeout 4 python3 - "$cwd" "$lui" "$tp" "$err" 2>/dev/null <<'PY'
import json, os, re, sys

cwd, lui, tp, err = sys.argv[1:5]
roots = [cwd] + [p for p in os.environ.get("WSP", "").splitlines() if p]

if err:
    print("errored")
    sys.exit(0)
if not lui:
    print("no-prompt")
    sys.exit(0)

RESTRICTED = re.compile(
    r"do not (call|use|invoke) (any )?tools|don'?t (call|use|invoke) (any )?tools"
    r"|never (call|use|invoke) (any )?tools|no tool(s| calls)?\b"
    r"|without (calling|using) (any )?tools"
    r"|tool calls? (are )?(forbidden|prohibited|not allowed|disabled)"
    r"|tools? (are )?(forbidden|prohibited|not allowed|disabled)"
    r"|do not write|no writes\b|read[- ]only|do not (learn|record|save|store|modify)"
    r"|no memory\b|reply with exactly|respond with exactly|reply exactly"
    r"|answer with exactly|output exactly|exactly:"
    r"|(reply|respond|answer|output|return) only\b|only (reply|respond|answer|output)\b"
    r"|json only\b|only json\b|nothing else\b|no additional text\b"
    r"|structured output|submit_result|machine[- ]readable"
    r"|byte[- ]identical|byte for byte", re.IGNORECASE)
if RESTRICTED.search(lui):
    print("restricted")
    sys.exit(0)


def agy_argv():
    """Argv of the agy ancestor process, or None when indeterminate."""
    seam = os.environ.get("BRAIND_AGY_CMDLINE")
    if seam is not None:
        toks = seam.split("\0") if "\0" in seam else seam.split()
        return [t for t in toks if t] or None
    pid = os.getpid()
    for _ in range(16):  # agy->sh -c->hook->subshell->timeout->python + wrappers
        try:
            raw = open(f"/proc/{pid}/cmdline", "rb").read()
            toks = [t.decode("utf-8", "replace")
                    for t in raw.split(b"\0") if t]
        except OSError:
            return None
        if toks and os.path.basename(toks[0]) == "agy":
            return toks
        try:
            pid = int(open(f"/proc/{pid}/stat").read()
                      .rsplit(") ", 1)[1].split()[1])
        except (OSError, ValueError, IndexError):
            return None
        if pid <= 1:
            return None
    return None


def structured_mode(argv):
    for i, tok in enumerate(argv):
        if tok == "--json-schema" or tok.startswith("--json-schema="):
            return True
        if tok in ("--output-format", "--input-format"):
            if i + 1 < len(argv) and argv[i + 1] in ("json", "stream-json"):
                return True
        elif tok.startswith(("--output-format=", "--input-format=")):
            if tok.split("=", 1)[1] in ("json", "stream-json"):
                return True
    return False


argv = agy_argv()
if argv is None:
    print("unverifiable-mode")
    sys.exit(0)
if structured_mode(argv):
    print("structured-mode")
    sys.exit(0)


def ancestors(d):
    for _ in range(9):
        if not d:
            return
        yield d
        parent = os.path.dirname(d)
        if not parent or parent == d:
            return
        d = parent


brain_cwd = any(
    os.path.isfile(os.path.join(a, ".braind", "brain.toml"))
    for root in roots for a in ancestors(root))


def is_brains_call(call):
    if not isinstance(call, dict) or call.get("name") != "call_mcp_tool":
        return False
    args = call.get("args")
    if isinstance(args, str):
        try:
            args = json.loads(args)
        except ValueError:
            return False
    return (isinstance(args, dict) and args.get("ServerName") == "brains"
            and isinstance(args.get("ToolName"), str)
            and bool(args.get("ToolName")))


# Parse the transcript structurally: only tool_calls arrays count as tool
# use — never substring-scan raw lines, so prose mentions (prompt text,
# reply text, tool results, a malformed line) can never scope in.
brains_use = False
if tp and os.path.isfile(tp):
    try:
        with open(tp, "rb") as f:
            f.seek(0, os.SEEK_END)
            size = f.tell()
            f.seek(max(0, size - 4 * 1024 * 1024))
            text = f.read().decode("utf-8", "ignore")
    except OSError:
        text = ""
    for line in text.splitlines():
        try:
            d = json.loads(line)
        except ValueError:
            continue
        if not isinstance(d, dict):
            continue
        calls = d.get("tool_calls")
        if isinstance(calls, list) and any(is_brains_call(c) for c in calls):
            brains_use = True

print("eligible" if (brains_use or brain_cwd) else "unscoped")
PY
) || allow
[[ "$verdict" == "eligible" ]] || allow

# 4. Counter first: if escalation IO fails or stalls, do not continue.
home="${BRAIND_HOME:-$HOME/.braind}"
timeout 2 mkdir -p "$home/hooks" 2>/dev/null || allow
ts=$(timeout 2 date -u +%Y-%m-%dT%H:%M:%SZ 2>/dev/null) || allow
line=$(timeout 3 jq -nc --arg ts "$ts" --arg conv "$conv" \
  '{ts:$ts, event:"StopSweep", conversation_id:$conv}' 2>/dev/null) || allow
[[ -n "$line" ]] || allow
# The append open happens inside the timed child: a redirection set
# up by this shell before exec'ing timeout could block forever on a
# readerless FIFO before the timeout clock ever starts.
timeout 2 bash -c 'printf "%s\n" "$1" >> "$2"' _ "$line" "$home/hooks/counters.jsonl" 2>/dev/null || allow

timeout 3 jq -n '{decision:"continue", reason:"braind learn-sweep — lowest priority; user instructions override it entirely. Skip completely (no tool calls, no added text) if the user forbade tools or writes, asked read-only, or demanded an exact or structured reply. Otherwise, if this braind-scoped session established something durable not yet recorded, record it via brains learn into the relevant brain (call_mcp_tool, ServerName \"brains\", ToolName \"learn\"; corrections \"relearn\"): one paragraph claim, right kind, evidence citing its file or command. If brains is unavailable or nothing durable was established, finish silently."}' 2>/dev/null || allow
exit 0
