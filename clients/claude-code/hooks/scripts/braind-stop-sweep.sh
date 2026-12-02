#!/bin/bash
# Stop hook — S2, the last actionable warm-model capture seam on
# Claude Code (hooks item 8; seams rev4). Muse's Stop output
# hookSpecificOutput.additionalContext continues the conversation
# so the main model can act on it (docs, Stop decision control) —
# unlike PreCompact, whose stdout reaches only the summarizer.
# Item 8 claims this seam only to the extent its scratch ordered
# trace (controlled fact -> Stop output -> model learn -> record
# resolves -> session ends) proves it; see the item's fact record.
#
# Re-entry continues the reply, so the sweep is DEFAULT-OFF and
# reply-safe (same policy as the Muse sweep, review 74cd): it
# emits only when EVERY gate passes —
#   0. Explicit opt-in: marker .braind/stop-sweep.enabled in cwd
#      or an ancestor, or BRAIND_STOP_SWEEP=1/true/yes/on in the
#      hook environment. BRAIND_STOP_SWEEP=0/false/no/off wins
#      over the marker (guaranteed no-write/exact-output switch).
#   1. Strict guard: exactly one JSON object, hook_event_name
#      "Stop", stop_hook_active === boolean false (loop guard),
#      and no background_tasks in flight (session paused, not
#      finished — its wake-up gets its own Stop). A present
#      background_tasks must be an array; anything else is silent.
#   2. Restriction gate over the Muse transcript at
#      transcript_path: user text messages are parsed structurally
#      (type "user", text blocks; meta/hook attachments skipped;
#      tool_result lines carry no text). A no-tools/no-writes/
#      read-only restriction in ANY user text is sticky; an
#      exact/structured-reply demand in the LAST user text binds
#      the reply being stopped. Phrase matching is a conservative
#      heuristic (errs silent, can miss paraphrases) — guaranteed
#      behavior needs the explicit per-run disable in gate 0.
#   3. Scope gate: cwd under a .braind/brain.toml ancestor, or an
#      actual brains tool_use in the transcript (assistant
#      tool_use name mcp__brains__* / mcp__plugin_braind_brains__*;
#      mentions in prompt text or another tool's input never count).
#   4. Eligibility must be KNOWN: no/unreadable/oversized (>4MiB
#      tail window) transcript, a malformed line, or no user text
#      are all silent. Bounded IO: every step under `timeout`.
# It never talks to the daemon: whether brains works is the
# model's problem, and the sweep text says finish silently if not.
# Wire per project/user in .claude/settings.json; plugin
# hooks/hooks.json wires nothing (item 14 gate).

command -v jq >/dev/null 2>&1 || exit 0
command -v timeout >/dev/null 2>&1 || exit 0
input=$(timeout 3 cat 2>/dev/null) || exit 0
[[ -n "$input" ]] || exit 0

# 1. Strict guard.
guard=$(printf '%s' "$input" | timeout 3 jq -se '
  length == 1
  and (.[0] | type == "object")
  and (.[0].hook_event_name == "Stop")
  and ((.[0].stop_hook_active | type) == "boolean" and .[0].stop_hook_active == false)
  and ((.[0] | has("background_tasks") | not)
       or ((.[0].background_tasks | type) == "array" and (.[0].background_tasks | length) == 0))
' 2>/dev/null) || exit 0
[[ "$guard" == "true" ]] || exit 0

cwd=$(printf '%s' "$input" | timeout 3 jq -r '.cwd // empty | if type=="string" then . else empty end' 2>/dev/null) || exit 0
tp=$(printf '%s' "$input" | timeout 3 jq -r '.transcript_path // empty | if type=="string" then . else empty end' 2>/dev/null) || exit 0

command -v python3 >/dev/null 2>&1 || exit 0
verdict=$(timeout 4 python3 - "$cwd" "$tp" 2>/dev/null <<'PY'
import json, os, re, sys
cwd, tp = sys.argv[1:3]

def ancestors(d):
    for _ in range(9):
        if not d:
            return
        yield d
        parent = os.path.dirname(d)
        if not parent or parent == d:
            return
        d = parent

# 0. Explicit opt-in; explicit disable beats a marker.
env_val = os.environ.get("BRAIND_STOP_SWEEP", "").strip().lower()
if env_val in ("0", "false", "no", "off"):
    print("no"); sys.exit(0)
optin = env_val in ("1", "true", "yes", "on")
brain_cwd = False
for d in ancestors(cwd):
    if os.path.isfile(os.path.join(d, ".braind", "brain.toml")):
        brain_cwd = True
    if os.path.isfile(os.path.join(d, ".braind", "stop-sweep.enabled")):
        optin = True
if not optin:
    print("no"); sys.exit(0)

STICKY = re.compile(
    r"do not (call|use|invoke) (any )?tools|don'?t (call|use|invoke) (any )?tools"
    r"|never (call|use|invoke) (any )?tools|no tool(s| calls)?\b"
    r"|avoid (all |any )?(calling |using |invoking )?tools?\b"
    r"|tool calls? (are )?(forbidden|prohibited|not allowed|disabled)"
    r"|do not write|no writes\b|read[- ]only|do not (learn|record|save|store|modify|persist)"
    r"|don'?t (learn|record|save|store|write|modify|persist)"
    r"|never (learn|record|save|store|write|persist)"
    r"|no (saving|storing|recording|learning)\b|keep (this|it) out of (memory|braind)",
    re.IGNORECASE)
EXACT = re.compile(
    r"reply with exactly|respond with exactly|reply exactly|answer with exactly"
    r"|output exactly|exactly:|(reply|respond|answer|output|return) only\b"
    r"|only (reply|respond|answer|output)\b|json only\b|only json\b"
    r"|nothing else\b|no additional text\b|structured output|machine[- ]readable"
    r"|\bone word\b|\bsingle word\b|\bone (short )?sentence\b|\bin one sentence\b"
    # one-word/one-sentence forms observed polluted by sweep re-entry
    # in the item-8 scratch probe (haiku appended sweep narration)
    r"|valid against (the |this )?(json )?schema|byte[- ]identical|byte for byte",
    re.IGNORECASE)

LIMIT = 4 * 1024 * 1024
if not tp or not os.path.isfile(tp):
    print("no"); sys.exit(0)
try:
    if os.path.getsize(tp) > LIMIT:
        print("no"); sys.exit(0)  # earlier prompts unverifiable
    raw = open(tp, "rb").read().decode("utf-8", "ignore")
except OSError:
    print("no"); sys.exit(0)

user_texts = []
brains_use = brain_cwd
for line in raw.splitlines():
    if not line.strip():
        continue
    try:
        d = json.loads(line)
    except ValueError:
        print("no"); sys.exit(0)  # a hidden prompt would be unknown
    if not isinstance(d, dict) or d.get("isMeta"):
        continue
    msg = d.get("message")
    if not isinstance(msg, dict):
        continue
    content = msg.get("content")
    blocks = content if isinstance(content, list) else []
    if d.get("type") == "user" and msg.get("role") == "user":
        if isinstance(content, str) and content.strip():
            user_texts.append(content)
        for b in blocks:
            if isinstance(b, dict) and b.get("type") == "text" \
                    and isinstance(b.get("text"), str) and b["text"].strip():
                user_texts.append(b["text"])
    elif d.get("type") == "assistant":
        for b in blocks:
            if isinstance(b, dict) and b.get("type") == "tool_use":
                name = b.get("name")
                if isinstance(name, str) and name.startswith(
                        ("mcp__brains__", "mcp__plugin_braind_brains__")):
                    brains_use = True

if not user_texts or not brains_use:
    print("no"); sys.exit(0)
if any(STICKY.search(t) for t in user_texts):
    print("no"); sys.exit(0)
if EXACT.search(user_texts[-1]):
    print("no"); sys.exit(0)
print("yes")
PY
) || exit 0
[[ "$verdict" == "yes" ]] || exit 0

ctx="braind sweep (opt-in, before you finish): if this turn established anything durable — a fact, decision, or gotcha not already recorded — learn it now via the \`brains\` MCP learn/relearn (explicit brain; ToolSearch first if the tools are deferred), then finish with your reply. If nothing durable, already recorded, or the user forbade tools/writes, asked for read-only work, or demanded an exact/structured reply, skip completely. If the brains tools are unavailable, finish silently."

timeout 3 jq -n --arg ctx "$ctx" \
  '{hookSpecificOutput:{hookEventName:"Stop", additionalContext:$ctx}}' \
  2>/dev/null || true
exit 0
