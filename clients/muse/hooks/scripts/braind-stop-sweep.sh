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
#      3). An exact/structured-reply demand binds every instruction
#      contributing to the same reply/run — an additive steer to the
#      same run never clears it; it resets only at a verified new
#      top-level turn (74cd turn 5). Materialized deliveries must
#      associate by intent/delivery/record ID with an already-decoded
#      instruction, and an empty run start is decoded only when a
#      decoded inbox drain (user_steer snapshot text, or a classified
#      non-user snapshot) backs that run. The FIRST start
#      confirmation for the active run retains every decoded
#      accepted block of that turn alongside intervening same-run
#      steers; only subsequent confirmations are idempotent, and a
#      split non-user drain backs only its explicit target run
#      (the recording run is a fallback only when no target is
#      named) (74cd turn 7). A delayed first confirmation for an
#      already-started run that is no longer active is recorded
#      only — it never switches the active run back or unions its
#      blocks into the active segment — and a non-user drain whose
#      target is present but undecodable backs no run at all (74cd
#      turn 8). A repeated start confirmation never clears
#      that run's later steers; a recognized user event (by
#      payload_type) with a malformed non-object payload, and a
#      drained user_steer whose receiving-run identifiers disagree,
#      are unverifiable (74cd turn 6). The phrase matching is a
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
# Per-reply: an exact/structured-reply demand binds its whole
# reply/run segment (turn start plus any same-run steers), and resets
# only at a verified new top-level turn (74cd turn 5).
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
seg_prompts = []  # instructions contributing to the CURRENT reply/run:
# exact/structured demands bind this segment as a whole, so an additive
# steer to the same run never clears one; the segment resets only at a
# verified new top-level turn (74cd turn 5).
verifiable = True
current_run = None
started_runs = set()  # runs whose top-level start was already processed:
# a repeated start confirmation for one of these is idempotent and
# must preserve steers delivered to that run since (74cd turn 6)
confirmed_runs = set()  # runs whose FIRST associated start confirmation
# was processed: that first one must retain every decoded block of its
# turn even when the started line already ran (74cd turn 7)
decoded_ids = {}  # intent/delivery/record id -> decoded instruction texts
drained_runs = set()  # runs whose empty started a decoded drain explains
pending_drain = False  # drain seen, its (run-id-less) empty start pending

def register(ids, texts):
    for i in ids:
        if isinstance(i, str) and i:
            decoded_ids[i] = list(texts)

def seg_add(text):
    if not seg_prompts or seg_prompts[-1] != text:
        seg_prompts.append(text)

def add_instruction(text, new_turn=False):
    # One delivery is logged twice (user_intent.accepted + the inbox
    # or started line carrying the same text): count consecutive
    # duplicates once in each list, so a re-logged delivery neither
    # clears nor duplicates the segment it belongs to.
    if new_turn:
        seg_prompts.clear()
    if not prompts or prompts[-1] != text:
        prompts.append(text)
    seg_add(text)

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
        ptype = d.get("payload_type")
        payload = d.get("payload") or {}
        if not isinstance(payload, dict):
            # Identify recognized user events by payload_type BEFORE
            # skipping a malformed payload (74cd turn 6): the type
            # names a user delivery whose text/association is
            # undecodable, so eligibility is unknown. Other types
            # name no user instruction and stay ignored.
            if ptype in ("runtime.user_intent.accepted",
                         "runtime.user_intent.materialized",
                         "turn.input.user"):
                verifiable = False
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
        rec_id = d.get("id")
        run_id = payload.get("run_id") if isinstance(
            payload.get("run_id"), str) and payload.get("run_id") else None
        if ptype == "runtime.user_intent.accepted":
            texts = intent_texts(payload)
            if texts is None:
                verifiable = False  # user delivery we cannot decode
            else:
                register([payload.get("intent_id"), rec_id], texts)
                for t in texts:
                    add_instruction(t)
        elif ptype == "runtime.user_intent.materialized":
            outcome = payload.get("outcome")
            okind = outcome.get("kind") if isinstance(outcome, dict) else None
            if okind not in ("top_level_turn_started", "active_run_delivery"):
                verifiable = False  # delivery we cannot associate
            else:
                # The delivery must associate by an available intent /
                # delivery / record ID with an instruction already
                # decoded (74cd turn 5): an unmatched materialized
                # line names user text the gate has never seen.
                # outcome.run_id alone never associates an active
                # delivery — it names the receiving (already known)
                # run, not the delivered instruction.
                candidates = [payload.get("intent_id"),
                              payload.get("envelope_record_id"),
                              outcome.get("delivery_record_id"),
                              outcome.get("run_started_session_record_id"),
                              outcome.get("run_started_source_record_id")]
                matched = None
                for c in candidates:
                    if isinstance(c, str) and c in decoded_ids:
                        matched = decoded_ids[c]
                        break
                if matched is None:
                    verifiable = False  # unmatched user delivery
                elif okind == "top_level_turn_started":
                    # The FIRST associated confirmation for the
                    # ACTIVE run retains ALL decoded accepted blocks
                    # of that turn (74cd turn 7): the started line
                    # may carry only the first block and reset the
                    # segment to it, so it unions the full decoded
                    # texts back in, alongside any intervening
                    # same-run steers. A first confirmation for an
                    # already-started run that is NOT active is
                    # delayed evidence for an earlier segment (74cd
                    # turn 8): record it only — neither union its
                    # texts into the active segment nor switch
                    # current_run back (a repeated active-run start
                    # would then reset the active segment). Only SUBSEQUENT
                    # confirmations are idempotent — they preserve
                    # steers delivered since (74cd turn 6). A first
                    # confirmation for a run that has not started is a
                    # verified distinct turn and resets the segment to
                    # exactly its own decoded texts (this also covers
                    # a materialized turn whose started line is
                    # absent). A confirmation naming no run proves no
                    # distinct turn, so it resets nothing.
                    orun = outcome.get("run_id")
                    if isinstance(orun, str) and orun \
                            and orun not in confirmed_runs:
                        confirmed_runs.add(orun)
                        if orun == current_run:
                            started_runs.add(orun)
                            for t in matched:
                                if t not in seg_prompts:
                                    seg_add(t)
                        elif orun in started_runs:
                            pass  # record only (74cd turn 8)
                        else:
                            if seg_prompts != matched:
                                seg_prompts.clear()
                                for t in matched:
                                    seg_add(t)
                            started_runs.add(orun)
                            current_run = orun
                elif run_id or isinstance(outcome.get("run_id"), str):
                    orun = outcome.get("run_id")
                    if isinstance(orun, str) and orun:
                        current_run = orun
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
                    register([rec_id, event.get("item_id")], [text])
                    add_instruction(text)
                    if run_id:
                        current_run = run_id
                else:
                    verifiable = False  # user steer with no decodable text
            # background_task_terminal / subagent_* / goal_* deliveries
            # are not user instructions: never gated on, never counted.
        elif kind == "inbox_item_drained":
            # Consumption of a queued item into its receiving run. A
            # decoded user_steer snapshot IS that run's user
            # instruction (its started line then carries an empty
            # prompt — 74cd turn 5); a decoded non-user snapshot
            # explains the empty start without gating on its text. A
            # drain with no snapshot classifies nothing new (the
            # queued line already did) and is ignored.
            snap = event.get("delivery_snapshot")
            ssrc = snap.get("source") if isinstance(snap, dict) else None
            sname = ssrc.get("source") if isinstance(ssrc, dict) else None
            tgt_present = "drain_target_run_stream" in event
            tgt = event.get("drain_target_run_stream")
            tgt_id = tgt.get("id") if isinstance(tgt, dict) else None
            tgt_id = tgt_id if isinstance(tgt_id, str) and tgt_id else None
            # The receiver is the explicit drain target when named;
            # the recording (payload) run is only a fallback when
            # the target key is ABSENT (74cd turn 7): native non-user
            # drains legitimately split parent/target runs, and the
            # parent delivery supplies no instruction for an empty
            # parent start, so it must not be registered beside the
            # target. A NON-USER target that is present but
            # undecodable (non-object target, or an id that is not
            # a non-empty string) names a receiver the gate cannot
            # identify (74cd turn 8): it registers no run at all —
            # the fallback would credit the recording parent with
            # a delivery the log never shows it receiving. Scoped
            # to non-user drains: for a user_steer the payload run
            # is itself an available receiving-run identifier
            # (74cd turn 6), while for a split non-user drain it
            # is only the recording parent (74cd turn 7).
            no_fallback = tgt_present and not tgt_id \
                and sname != "user_steer"
            if tgt_id:
                targets = [tgt_id]
            elif no_fallback:
                targets = []
            else:
                targets = [run_id] if run_id else []
            if isinstance(snap, dict) and isinstance(sname, str) and sname:
                if sname == "user_steer" and tgt_id and run_id \
                        and tgt_id != run_id:
                    # The available receiving-run identifiers
                    # (drain_target_run_stream.id, payload.run_id)
                    # disagree about which run received this user
                    # instruction: unverifiable for an empty start
                    # naming either (74cd turn 6). Register neither.
                    verifiable = False
                else:
                    drained_runs.update(targets)
                    if not no_fallback:
                        pending_drain = True
                    if targets:
                        current_run = targets[0]
                if sname == "user_steer":
                    inner = snap.get("payload")
                    text = inner.get("prompt") if isinstance(
                        inner, dict) else None
                    if not (isinstance(text, str) and text):
                        text = snap.get("body")
                    if isinstance(text, str) and text:
                        register([rec_id, event.get("item_id")], [text])
                        add_instruction(text)
                    else:
                        verifiable = False  # drained steer, no text
        elif ptype == "turn.input.user":
            # An explicit user-input event opens a top-level turn; a
            # prompt that is not decodable text is a user instruction
            # whose restrictions are unknown (74cd turn 5).
            prompt = payload.get("prompt")
            if not (isinstance(prompt, str) and prompt):
                prompt = event.get("prompt")
            if isinstance(prompt, str) and prompt:
                register([rec_id], [prompt])
                add_instruction(prompt, new_turn=True)
                if run_id:
                    started_runs.add(run_id)
                    current_run = run_id
            else:
                verifiable = False
        elif kind == "started":
            prompt = event["prompt"] if "prompt" in event else payload.get(
                "prompt")
            if isinstance(prompt, str) and prompt:
                # A non-empty started prompt for a run other than the
                # current one (or with no run ids logged) is a new
                # top-level turn; a re-logged start of the SAME run
                # never resets its own segment.
                new_turn = not (run_id and current_run
                                and run_id == current_run)
                register([rec_id, payload.get("source_run_record_id")],
                         [prompt])
                add_instruction(prompt, new_turn=new_turn)
                if run_id:
                    started_runs.add(run_id)
                    current_run = run_id
                pending_drain = False
            elif "prompt" in event or "prompt" in payload:
                # Empty prompt: decoded only when a decoded drain
                # backs THIS run (74cd turn 5); unmatched empty
                # starts stay conservative. Non-text prompts are
                # undecodable user deliveries.
                if prompt == "" and ((run_id and run_id in drained_runs)
                                      or (not run_id and pending_drain)):
                    if run_id:
                        started_runs.add(run_id)
                        current_run = run_id
                    pending_drain = False
                else:
                    verifiable = False

# Reply-safety is never guessed: without verifiable user instructions
# the sweep cannot prove re-entry would not override the user.
if not verifiable or not prompts:
    print("unverifiable" if not verifiable else "no-prompt")
    sys.exit(0)
if any(STICKY.search(p) for p in prompts):
    print("restricted")
    sys.exit(0)
if any(EXACT.search(p) for p in seg_prompts):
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
