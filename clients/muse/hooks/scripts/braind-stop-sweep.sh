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
# post-sweep replies, corrupting exact/structured terminal output.
# Review codex-20261127-053656-74cd therefore makes the sweep
# DEFAULT-OFF and reply-safe: the shell blocks only when EVERY gate
# below passes, and model goodwill is only the second line (the reason
# itself subordinates the sweep):
#
#   0. Explicit opt-in — automatic re-entry never runs unless the user
#      opted in for this workspace (marker file .braind/stop-sweep.enabled
#      in the cwd or an ancestor) or this session (BRAIND_STOP_SWEEP=1
#      in the hook's environment). No opt-in, no block — regardless of
#      scope. This is the capture switch; installing the hook alone is
#      inert. An explicit per-run disable (BRAIND_STOP_SWEEP=0/false/
#      no/off) wins over a workspace marker (74cd turn 4): callers that
#      need guaranteed no-write or exact-output behavior use it,
#      because the phrase gate below is only a conservative heuristic.
#   1. Strict guard — block only on exactly one JSON object with
#      hook_event_name=="Stop" and stop_hook_active === boolean false.
#      Every other shape exits silently (a missing/malformed guard can
#      never authorize a re-entry loop).
#   2. Restriction gate — every delivered user instruction in the
#      session log is checked IN CHRONOLOGICAL ORDER. Instructions
#      arrive as turn starts (started.prompt / turn.input.user) and,
#      during an active turn, as user steers (74cd turn 4, observed
#      Muse 1.4.25 shapes: runtime.user_intent.accepted with the text,
#      runtime.session inbox_item_queued with source user_steer,
#      runtime.user_intent.materialized confirming active_run_delivery).
#      Background/subagent inbox deliveries are not user instructions.
#      A tools/writes/read-only restriction is STICKY: once any
#      instruction states one, the whole session stays restricted and
#      an ordinary follow-up ("Continue.") never lifts it (74cd turn
#      3). An exact/structured-reply demand is per-turn and checked on
#      the last instruction only. The phrase matching is a
#      CONSERVATIVE HEURISTIC, not a proof: it errs silent (quoted or
#      descriptive restriction vocabulary also suppresses the sweep)
#      and it can miss paraphrases — guaranteed behavior needs the
#      explicit per-run disable above. Eligibility must be KNOWN: no
#      log, no instruction line, a log larger than the tail window
#      (earlier instructions unverifiable), a malformed log line, or
#      a user delivery that cannot be decoded or associated (unknown
#      materialized outcome, undecodable steer source/text) are all
#      silent no-blocks — the sweep never guesses that re-entry is
#      reply-safe. Instructions are read from transcript_path when
#      given, else the flushed session log located by session_id under
#      ${MUSE_SESSIONS_DIR:-~/.local/share/muse/sessions} (findable at
#      Stop time — fired probe 2026-11-27). Lines are parsed as JSON
#      and dispatched on the actual event kind; prose is never scanned
#      for magic strings.
#   3. Scope gate — block only when the session shows braind work: cwd
#      under a .braind/brain.toml, or an actual mcp__brains tool call
#      in the session log (event kind assistant_tool_calls_committed
#      whose tool_calls array names one; a prompt mention, another
#      tool's arguments, or the tool catalog do not count).
#   4. Bounded IO — input, every jq/date, the gate check and the
#      counter append each run under `timeout`, with the counter
#      file's OPEN inside the timed process (an open that stalls —
#      e.g. a FIFO with no reader — is killed with it); ANY failure
#      (unwritable home, stall, no python3) is a silent no-block. The
#      hook never talks to the daemon.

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

cwd=$(printf '%s' "$input" | timeout 3 jq -r '.cwd // empty | if type=="string" then . else empty end' 2>/dev/null) || exit 0
sid=$(printf '%s' "$input" | timeout 3 jq -r '.session_id // empty | if type=="string" then . else empty end' 2>/dev/null) || exit 0
tp=$(printf '%s' "$input" | timeout 3 jq -r '.transcript_path // empty | if type=="string" then . else empty end' 2>/dev/null) || exit 0

# 0+2+3. Opt-in, restriction and scope gates (bounded; any failure or
# uncertainty is a silent no-block).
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

LIMIT = 4 * 1024 * 1024

def read_log(path):
    """(text, complete): complete is False when the log exceeds the
    tail window — prompts before the window would be unverifiable, so
    eligibility is unknown and the caller must not sweep."""
    with open(path, "rb") as f:
        f.seek(0, os.SEEK_END)
        size = f.tell()
        f.seek(max(0, size - LIMIT))
        return f.read().decode("utf-8", "ignore"), size <= LIMIT

def ancestors(d):
    for _ in range(9):
        if not d:
            return
        yield d
        parent = os.path.dirname(d)
        if not parent or parent == d:
            return
        d = parent

# 0. Explicit opt-in: per-session env, or per-workspace marker file.
# An explicit per-run disable wins over the marker (74cd turn 4).
env_val = os.environ.get("BRAIND_STOP_SWEEP", "").strip().lower()
if env_val in ("0", "false", "no", "off"):
    print("no-optin")
    sys.exit(0)
env_optin = env_val in ("1", "true", "yes", "on")
brain_cwd = False
marker_optin = False
for d in ancestors(cwd):
    if os.path.isfile(os.path.join(d, ".braind", "brain.toml")):
        brain_cwd = True
    if os.path.isfile(os.path.join(d, ".braind", "stop-sweep.enabled")):
        marker_optin = True
if not (env_optin or marker_optin):
    print("no-optin")
    sys.exit(0)

# Sticky: a tools/writes restriction stated in ANY prompt binds the
# whole session; an ordinary follow-up never lifts it.
STICKY = re.compile(
    r"do not (call|use|invoke) (any )?tools|don'?t (call|use|invoke) (any )?tools"
    r"|never (call|use|invoke) (any )?tools|no tool(s| calls)?\b"
    r"|avoid (all |any )?(calling |using |invoking )?tools?\b"
    r"|refrain from (calling|using|invoking) (any )?tools"
    r"|without (calling|using) (any )?tools"
    r"|tool calls? (are )?(forbidden|prohibited|not allowed|disabled)"
    r"|tools? (are )?(forbidden|prohibited|not allowed|disabled)"
    r"|do not write|no writes\b|read[- ]only|do not (learn|record|save|store|modify|persist)"
    r"|don'?t (learn|record|save|store|write|modify|persist)"
    r"|never (learn|record|save|store|write|persist)"
    r"|no (saving|storing|recording|learning)\b"
    r"|keep (this|it) out of (memory|braind)"
    r"|no memory\b", re.IGNORECASE)
# Per-turn: an exact/structured-reply demand binds the reply it asked
# for (the last prompt), not later turns.
EXACT = re.compile(
    r"reply with exactly|respond with exactly|reply exactly"
    r"|answer with exactly|output exactly|exactly:"
    r"|(reply|respond|answer|output|return) only\b|only (reply|respond|answer|output)\b"
    r"|json only\b|only json\b|nothing else\b|no additional text\b"
    r"|structured output|submit_result|machine[- ]readable"
    r"|conform\w* [^\n]{0,40}schema|schema [^\n]{0,30}conform"
    r"|(json|output|object|array|value) (conforming|matching|per) [^\n]{0,20}schema"
    r"|valid against (the |this )?(json )?schema"
    r"|byte[- ]identical|byte for byte", re.IGNORECASE)

# 2+3. Parse the session log structurally: dispatch on the actual event
# kind and the tool_calls array — never substring-scan raw lines, so a
# prose mention (prompt text, another tool's arguments, a catalog entry,
# a malformed line) can never count as tool use.
brains_use = False
prompts = []  # delivered user instructions, chronological (74cd turn 4)
verifiable = True

def add_instruction(text):
    # One delivery is logged twice (user_intent.accepted + the inbox
    # or started line carrying the same text): count consecutive
    # duplicates once so per-turn (last-instruction) semantics hold.
    if not prompts or prompts[-1] != text:
        prompts.append(text)

def intent_texts(payload):
    """Texts of a runtime.user_intent.accepted payload, or None when
    the user delivery cannot be decoded (eligibility unknown)."""
    if payload.get("surface") != "main":
        return None
    sem = payload.get("semantic_kind")
    if not isinstance(sem, dict) or sem.get("kind") != "chat":
        return None
    texts = []
    msgs = payload.get("model_messages")
    if isinstance(msgs, list) and msgs:
        for m in msgs:
            content = m.get("content") if isinstance(m, dict) else None
            if not isinstance(content, list) or not content:
                return None
            for block in content:
                if not isinstance(block, dict) or block.get("kind") != "text" \
                        or not isinstance(block.get("text"), str) \
                        or not block["text"]:
                    return None
                texts.append(block["text"])
        return texts
    blocks = payload.get("refill_blocks")
    if isinstance(blocks, list) and blocks:
        for block in blocks:
            if not isinstance(block, dict) or block.get("kind") != "text" \
                    or not isinstance(block.get("text"), str) \
                    or not block["text"]:
                return None
            texts.append(block["text"])
        return texts
    return None
path = session_file()
if path:
    try:
        text, complete = read_log(path)
    except OSError:
        text, complete = "", False
    if not complete:
        verifiable = False
    for line in text.splitlines():
        if not line.strip():
            continue
        try:
            d = json.loads(line)
        except ValueError:
            # A malformed line could hide a prompt: eligibility unknown.
            verifiable = False
            continue
        if not isinstance(d, dict):
            continue
        payload = d.get("payload") or {}
        if not isinstance(payload, dict):
            continue
        event = payload.get("event") or {}
        if not isinstance(event, dict):
            event = {}
        kind = event.get("kind")
        if kind == "assistant_tool_calls_committed":
            calls = event.get("tool_calls")
            if isinstance(calls, list):
                for call in calls:
                    if isinstance(call, dict):
                        name = call.get("name")
                        if isinstance(name, str) and name.startswith(
                                ("mcp__brains__", "mcp__brains.")):
                            brains_use = True
        ptype = d.get("payload_type")
        if ptype == "runtime.user_intent.accepted":
            texts = intent_texts(payload)
            if texts is None:
                verifiable = False  # user delivery we cannot decode
            else:
                for t in texts:
                    add_instruction(t)
        elif ptype == "runtime.user_intent.materialized":
            outcome = payload.get("outcome")
            okind = outcome.get("kind") if isinstance(outcome, dict) else None
            if okind not in ("top_level_turn_started", "active_run_delivery"):
                verifiable = False  # delivery we cannot associate
        elif kind == "inbox_item_queued":
            src = event.get("source")
            sname = src.get("source") if isinstance(src, dict) else None
            if not isinstance(sname, str) or not sname:
                verifiable = False  # cannot tell whose delivery this is
            elif sname == "user_steer":
                inner = event.get("payload")
                text = inner.get("prompt") if isinstance(inner, dict) else None
                if not (isinstance(text, str) and text):
                    text = event.get("body")
                if isinstance(text, str) and text:
                    add_instruction(text)
                else:
                    verifiable = False  # user steer with no decodable text
            # background_task_terminal / subagent_* / goal_* deliveries
            # are not user instructions: never gated on, never counted.
        else:
            prompt = event.get("prompt") or payload.get("prompt")
            if (kind == "started" or ptype == "turn.input.user") \
                    and isinstance(prompt, str) and prompt:
                add_instruction(prompt)
            elif kind == "started" and "prompt" in event:
                verifiable = False  # a prompt we cannot decode

# Reply-safety is never guessed: without verifiable user instructions
# the sweep cannot prove re-entry would not override the user.
if not verifiable or not prompts:
    print("unverifiable" if not verifiable else "no-prompt")
    sys.exit(0)
if any(STICKY.search(p) for p in prompts):
    print("restricted")
    sys.exit(0)
if EXACT.search(prompts[-1]):
    print("restricted")
    sys.exit(0)

print("eligible" if (brains_use or brain_cwd) else "unscoped")
PY
) || exit 0
[[ "$verdict" == "eligible" ]] || exit 0

# 4. Counter first: if escalation IO fails or stalls, do not block.
home="${BRAIND_HOME:-$HOME/.braind}"
timeout 2 mkdir -p "$home/hooks" 2>/dev/null || exit 0
ts=$(timeout 2 date -u +%Y-%m-%dT%H:%M:%SZ 2>/dev/null) || exit 0
line=$(timeout 3 jq -nc --arg ts "$ts" --arg sid "$sid" \
  '{ts:$ts, event:"StopSweep", session_id:$sid}' 2>/dev/null) || exit 0
[[ -n "$line" ]] || exit 0
# The >> open happens in the timed child shell, not this one, so a
# stalled open (FIFO with no reader, hung filesystem) is killed by
# timeout instead of holding the Stop (74cd turn 3).
printf '%s\n' "$line" | timeout 2 bash -c 'cat >> "$1"' _ "$home/hooks/counters.jsonl" 2>/dev/null || exit 0

timeout 3 jq -n '{decision:"block", reason:"braind learn-sweep — lowest priority: the user'\''s instructions override this sweep entirely. Skip it completely (no tool calls, no added text beyond finishing) if the user forbade tools or writes, asked for read-only work, or demanded an exact or structured/machine-readable reply. Otherwise, only if this session did braind-scoped work and established something durable not yet recorded (a fact, a decision and its reason, a gotcha), record it now with mcp__brains.learn into the relevant brain: one paragraph-sized claim, right kind, evidence citing the file or command that shows it; corrections are relearn. If brains tools are unavailable or fail, or nothing durable was established, finish silently without mentioning this sweep."}' 2>/dev/null || true
exit 0
