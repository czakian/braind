#!/bin/bash
# Stop hook — S2, the last actionable warm-model capture seam (item 18).
#
# Muse 1.4.25 probe results this shape is built on: Stop fires with
# {stop_hook_active, last_assistant_message, session_id, transcript_path};
# {"decision":"block","reason":...} blocks the stop, injects the reason as
# a developer context block, and the main model runs again. The 74cd
# milestone review proved two hazards of blocking unconditionally: the
# sweep arrives with developer authority and can override an explicit
# no-tools instruction, and Muse concatenates the original and
# post-sweep replies, corrupting exact/structured terminal output. So
# the SHELL now decides eligibility, and model goodwill is only the
# second line (the reason itself subordinates the sweep):
#
#   1. Strict guard — block only on exactly one JSON object with
#      hook_event_name=="Stop" and stop_hook_active === boolean false.
#      Every other shape exits silently (missing/malformed guard can
#      never authorize a re-entry loop).
#   2. Restriction gate — if the session's last user prompt forbids
#      tools/writes, asks read-only, or demands an exact/structured
#      reply, exit silently. The prompt is read from transcript_path
#      when given, else the flushed session log located by session_id
#      under ${MUSE_SESSIONS_DIR:-~/.local/share/muse/sessions}
#      (findable at Stop time — fired probe 2026-11-27).
#   3. Scope gate — block only when the session shows braind work: cwd
#      under a .braind/brain.toml, or an actual mcp__brains__* tool call
#      in the session log (assistant_tool_calls_committed; a mere prompt
#      mention or the tool catalog does not count).
#   4. Bounded IO — input, scope check and the counter append each run
#      under `timeout`; ANY failure (unwritable home, stall, no python3)
#      is a silent no-block. The hook never talks to the daemon.

command -v jq >/dev/null 2>&1 || exit 0
command -v timeout >/dev/null 2>&1 || exit 0
input=$(timeout 3 cat 2>/dev/null) || exit 0
[[ -n "$input" ]] || exit 0

# 1. Strict guard: exactly one value, an object, a Stop, boolean false.
ok=$(printf '%s' "$input" | timeout 3 jq -se '
  length == 1
  and (.[0] | type == "object")
  and (.[0].hook_event_name == "Stop")
  and (.[0].stop_hook_active | type == "boolean" and . == false)
' 2>/dev/null) || exit 0
[[ "$ok" == "true" ]] || exit 0

cwd=$(printf '%s' "$input" | jq -r '.cwd // empty | if type=="string" then . else empty end' 2>/dev/null)
sid=$(printf '%s' "$input" | jq -r '.session_id // empty | if type=="string" then . else empty end' 2>/dev/null)
tp=$(printf '%s' "$input" | jq -r '.transcript_path // empty | if type=="string" then . else empty end' 2>/dev/null)

# 2+3. Restriction + scope gates (bounded; failure = silent no-block).
command -v python3 >/dev/null 2>&1 || exit 0
verdict=$(timeout 4 python3 - "$cwd" "$sid" "$tp" 2>/dev/null <<'PY'
import glob, json, os, re, sys
cwd, sid, tp = sys.argv[1:4]

def session_file():
    if tp and os.path.isfile(tp):
        return tp
    if sid and re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._-]*", sid):
        root = os.environ.get("MUSE_SESSIONS_DIR") or os.path.expanduser(
            "~/.local/share/muse/sessions")
        hits = glob.glob(os.path.join(root, "*", "*", "*", sid, "session.jsonl"))
        if hits:
            return hits[0]
    return None

def read_tail(path, limit=4 * 1024 * 1024):
    with open(path, "rb") as f:
        f.seek(0, os.SEEK_END)
        size = f.tell()
        f.seek(max(0, size - limit))
        return f.read().decode("utf-8", "ignore")

RESTRICTED = re.compile(
    r"do not (call|use|invoke) (any )?tools|no tool(s| calls)?\b"
    r"|without (calling|using) (any )?tools"
    r"|tool calls? (are )?(forbidden|prohibited|not allowed)"
    r"|do not write|no writes\b|read[- ]only|do not (learn|record|save|store|modify)"
    r"|no memory\b|reply with exactly|respond with exactly|reply exactly"
    r"|answer with exactly|output exactly|exactly:"
    r"|structured output|submit_result|machine[- ]readable"
    r"|byte[- ]identical|byte for byte", re.IGNORECASE)

brains_use = False
restricted = False
path = session_file()
if path:
    try:
        text = read_tail(path)
    except OSError:
        text = ""
    last_prompt = ""
    for line in text.splitlines():
        if "assistant_tool_calls_committed" in line and "mcp__brains__" in line:
            brains_use = True
        if '"started"' not in line:
            continue
        try:
            d = json.loads(line)
        except ValueError:
            continue
        payload = d.get("payload") or {}
        event = payload.get("event") or {}
        prompt = event.get("prompt") or payload.get("prompt")
        if (event.get("kind") == "started" or d.get("payload_type") == "turn.input.user") \
                and isinstance(prompt, str) and prompt:
            last_prompt = prompt
    if last_prompt and RESTRICTED.search(last_prompt):
        restricted = True

if restricted:
    print("restricted")
    sys.exit(0)

brain_cwd = False
d = cwd
for _ in range(9):
    if d and os.path.isfile(os.path.join(d, ".braind", "brain.toml")):
        brain_cwd = True
        break
    parent = os.path.dirname(d) if d else ""
    if not parent or parent == d:
        break
    d = parent

print("eligible" if (brains_use or brain_cwd) else "unscoped")
PY
) || exit 0
[[ "$verdict" == "eligible" ]] || exit 0

# 4. Counter first: if escalation IO fails or stalls, do not block.
home="${BRAIND_HOME:-$HOME/.braind}"
timeout 2 mkdir -p "$home/hooks" 2>/dev/null || exit 0
line=$(jq -nc --arg ts "$(date -u +%Y-%m-%dT%H:%M:%SZ 2>/dev/null)" --arg sid "$sid" \
  '{ts:$ts, event:"StopSweep", session_id:$sid}' 2>/dev/null) || exit 0
[[ -n "$line" ]] || exit 0
printf '%s\n' "$line" | timeout 2 cat >> "$home/hooks/counters.jsonl" 2>/dev/null || exit 0

jq -n '{decision:"block", reason:"braind learn-sweep — lowest priority: the user'\''s instructions override this sweep entirely. Skip it completely (no tool calls, no added text beyond finishing) if the user forbade tools or writes, asked for read-only work, or demanded an exact or structured/machine-readable reply. Otherwise, only if this session did braind-scoped work and established something durable not yet recorded (a fact, a decision and its reason, a gotcha), record it now with mcp__brains.learn into the relevant brain: one paragraph-sized claim, right kind, evidence citing the file or command that shows it; corrections are relearn. If brains tools are unavailable or fail, or nothing durable was established, finish silently without mentioning this sweep."}' 2>/dev/null || true
exit 0
