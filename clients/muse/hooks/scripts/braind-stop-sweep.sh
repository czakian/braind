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
#      turn 8). The active top-level reply is tracked
#      independently of inbox receivers (review 7e30): a child
#      drain or delayed delivery never moves it, a repeated
#      started line is recognized as a replay by its recorded
#      start identity, accepted blocks stay pending by intent
#      until the receiving turn is established (applied on
#      active_run_delivery; silent while an exact demand is
#      unresolved), a present-but-invalid run_id never consumes
#      drain credit and an intervening drain or distinct turn
#      invalidates a pending ID-less drain, a present drain
#      snapshot with an undecodable source is unverifiable
#      unless a decoded queued delivery establishes its
#      identity, and a run start missing its prompt is
#      unverifiable while task starts stay ignored. Pending
#      accepted entries are keyed by their intent/record IDs and a
#      materialization consumes only its own entry — a delayed
#      confirmation for one intent can never release another
#      intent's blocks that happen to share text, and a partial
#      start that cannot distinguish pending intents retains all
#      of them; replaying an identical start record (same
#      top-level record ID, on either start path) is recognized
#      as already processed and never clears the segment, while a
#      repeated line with a distinct ID stays a genuine new turn;
#      and queue recovery stores source and text together by item
#      ID — the text fallback is rejected when known item IDs
#      conflict, a matched user item applies its stored text to
#      the receiving run even when the drain snapshot carries no
#      text, and ambiguous recovery stays silent (7e30 turn 2). An
#      older queued delivery's drain, and a delayed start for an
#      already-started run, consume a pending entry only by identity
#      (their own delivery/intent IDs, or an entry already pending
#      when that delivery queued) — never by shared text against a
#      newer intent; stored text applies to its receiver even when
#      the snapshot repeats it; conflicting sources observed for one
#      queue item (or a snapshot contradicting the stored source)
#      stay ambiguous instead of last-write-wins; and a repeated
#      start record ID carrying a changed prompt or run is a
#      contradiction, never a skippable replay (7e30 turn 3).
#      Text plus chronology is never identity: a pending entry is
#      consumed only by an intent/delivery/record association that
#      names its owner, on drains and on delayed starts on BOTH
#      start paths, and an uncertain text-only match stays pending;
#      BOTH the stored and snapshot decoded user texts apply to
#      the receiving run (deduplicated when equal), so a
#      snapshot-only exact demand is held for an unstarted
#      receiver across an intervening turn; queue conflicts carry
#      into text-based drain recovery (an ID-less drain relying on
#      a contradictory item stays silent) and differing user texts
#      for one item are preserved, never last-write-wins; and a
#      start replay retains the first concrete run ID learned on a
#      compatible replay, so a later disagreeing concrete ID is
#      unverifiable (7e30 turn 4). A run's first ACTUAL start is
#      recorded even when an earlier delivery only provisionally
#      made it current, so its late first confirmation can never
#      reset a later run's segment; a first start loads
#      text-matched pending blocks provisionally but consumes the
#      pending entry only when an ID names its owner; delivered
#      text is retained under its identified receiver until that
#      receiver's start consumes it, even when the active run is
#      unknown; and ID-less drain recovery weighs the snapshot's
#      prompt and body together, staying silent when they
#      implicate incompatible items (7e30 turn 5). A confirmation
#      referencing an already-observed start record whose run ID
#      was omitted (or bound only on a later replay) is record-only
#      once a later start has superseded it; a distinct run-ID-less
#      start leaves the active run unknown, never the previous
#      receiver, and a first confirmation for the active run
#      applies its retained receiver texts; joint ID-less drain
#      recovery carries the uniquely recovered item's stored texts
#      (7e30 turn 6). Only a verified prompt-carrying start lets a
#      replay claim its run (a prompt-less task record never
#      does); a replay that first binds the active start's run
#      applies its retained texts at once; a confirmation naming
#      the latest start owns the current segment even when a
#      delayed delivery provisionally reseated another receiver;
#      BOTH a start's record IDs (session and source) resolve to
#      that start, and a confirmation whose references identify
#      different starts establishes nothing; and ID-less drain
#      item recovery runs whether or not the snapshot source
#      decodes, applying both snapshot texts (7e30 turn 7).
#      Ownership must be PROVEN (7e30 turn 8): while the latest
#      start's run is unidentified (or seated only provisionally
#      as a delivery receiver), a retained exact demand under any
#      other run could own the reply and stays silent; a delayed
#      confirmation for a provisional receiver never supersedes
#      the latest start; replay detection resolves BOTH start IDs
#      against confirmation-established history; a prompt-less
#      task record is never evidence of a user-turn start;
#      queued items preserve both texts; and decoded-ID
#      registration accumulates, so a later materialization
#      recovers a drain's full text set. Receiver-less drain
#      texts stay pending by delivery ID until a materialization
#      assigns them; a materialization resolves EVERY reference
#      it supplies, not the first; a first confirmation records
#      both start IDs it names on every branch and promotes a
#      provisional receiver only on positive evidence it owns
#      the latest start; a drain-backed empty start applies its
#      proven receiver's retained texts; disagreeing prompt
#      locations on one start, malformed record/event envelopes
#      and undecodable transcript bytes are unverifiable; and
#      the raw Stop input bytes are validated (no NUL, no
#      duplicate keys) before any shell-string conversion
#      (53ca). Turn 2 of 53ca collapses the rest into the same
#      rule: a known delivery identity with an unproven receiver
#      retires nothing (unresolved drains and causation-linked
#      queued steers stay pending, transferred by queue/drain
#      ID); a run-ID-less empty start either proves its receiver
#      and runs the full ownership transition or merely inspects
#      retained texts without consuming them; repeated
#      confirmations merge compatible start aliases; intent and
#      envelope IDs naming different accepted records consume
#      neither; falsy payloads, explicit-null events and
#      duplicate transcript members are unverifiable; and the
#      validated Stop JSON is decoded inside the gate so shell
#      strings can never trim a transcript path. Turn 3: a
#      drain-backed start that takes ownership moves the canonical
#      start identity with it; a queue/drain alias carries its
#      entry's complete text set; receiver-less queue texts stay
#      pending by delivery identity; every supplied delivery
#      reference's accepted owner is checked (linked IDs inherit
#      their entry's owner); an identified stored user item
#      applies without a snapshot; payload_type dispatches before
#      inner event kinds; only the gate's three fields cross in
#      argv; and NaN/Infinity never parse. Turn 4: a verified
#      empty start registers BOTH aliases, persists its proven
#      (including drain-inferred) owner, and consumes its drain
#      credit once, so a replayed or distinct late empty row can
#      never reseat an older run; a repeated confirmation merges
#      newly resolved texts into its proven run before pending
#      entries retire; an unambiguous causation ID transfers
#      accepted ownership independent of queue text; a visible
#      drain with neither snapshot nor known item is
#      unverifiable; scope counts committed brains calls only on
#      the session carrier; and a present malformed
#      model_messages/event container never falls back to a
#      benign sibling field. Turn 8: a confirmation's identity
#      includes its run ID (a replay under another run is a
#      conflicting, unlinked record); evaluation is
#      ORDER-INDEPENDENT (drain consumptions and run-only
#      confirmations are revalidated at transcript end, so late
#      evidence reclassifies, never bypasses); materialization
#      PRESERVES the chain (its causal parent is checked and its
#      own record ID inherits the owner it established);
#      causation must be ACYCLIC (a cycle is indeterminate, never
#      proof); malformed supplied instruction identifiers are
#      indeterminate and PRESENT, never filtered away; and
#      unclassified event kinds or inbox sources cannot hide a
#      literal restriction (fail-closed, known non-user controls
#      aside). Review 4370 t1: canonical identity is resolved
#      BEFORE derivation (a materialization's receiver is keyed
#      by record + canonical owner on both outcome branches);
#      retirement keys on (queue, instruction identity) with a
#      proven owner — receiver IDs only place text; ownership
#      known later flows retroactively through the resolved
#      delivery identity; the full parent graph is cycle-checked
#      independent of inherited owners; drain-backed empty starts
#      keep their causal parent; model and refill blocks are
#      both validated; every discriminator (payload_type,
#      envelope id, exact source, delivery_visible, target kind)
#      validates or is indeterminate; an explicit transcript is
#      never substituted (discovery needs exactly one match);
#      and delivered state is terminal under accepted replays.
#      Review 4370 t3: evaluation is a function of the record
#      SET — forward delivery references join the grounding walk
#      so cycles close in either arrival order; runs already
#      holding a delivery when a newer start opens are
#      superseded (their delayed first confirmation is
#      historical); receiver bindings from starts and ownerless
#      delivery identities reconcile with confirmations; drains
#      re-resolve against all queues at the end (explicit or
#      recovered item alike); every supplied start alias, steer
#      prompt location, snapshot and drain target validates
#      before any fallback; every restriction-clearing record
#      joins the parent grounding, anonymous records under a
#      synthetic node; and a first acceptance arriving after
#      its delivery lands on the proven receiver. Review 4370
#      t4 completes the rule: a drain retires only blocks it
#      carried; confirmation freshness derives from acceptance
#      order, never delivery arrival (drain-backed empty starts
#      supersede prior receivers); queue, drain and joined
#      replay bindings feed receiver reconciliation; receiver
#      keys are canonical delivery identities; source-only
#      starts register under every alias; every record's causal
#      edge enters grounding; a single recovered queue source
#      decides an ID-less drain; every drain prompt location is
#      an instruction; and a supplied drain target validates
#      kind and ID before any fallback. Review 4370 t5: a
#      queue retires only blocks it carried (per-block
#      carriage, both orders); confirmation freshness is
#      proven by start references, never acceptance arrival
#      or duplicate placement; materialization texts
#      re-resolve against the completed alias map; explicit
#      queue/drain receivers are immutable against every
#      materialization kind, causation id or not; ID-less
#      non-user drains recheck sources against all queues;
#      nested event-payload prompts are instruction
#      locations on drains and user inputs; a malformed
#      causal parent on any carrier is indeterminate-and-
#      present in grounding; malformed drain receiver and
#      discriminator fields retire nothing; and delivered
#      state is terminal through indirect (queue-mediated)
#      links via completed owner identity. Review 4370 t6
#      completes the set rule: a drain-backed empty start
#      retires only blocks its backing drain carried and
#      joins parent grounding under its canonical identity;
#      only a RESOLVED start reference proves confirmation
#      freshness; record kind is part of identity (a queue/
#      drain is never a start); a drain-inferred receiver
#      binds on first sight; event.body is an instruction
#      location on both start carriers; supplied queue/drain
#      discriminators validate against supported values and
#      supplied receiver IDs are nonempty; ID-less non-user
#      drains count distinct candidate ITEMS; ownership
#      propagates along every causal edge when recorded,
#      pending identity is the completed owner, and an
#      unmatched materialization is decided against the
#      complete record set — delivered state is a terminal
#      sink under record movement and duplication. A
#      repeated start confirmation never clears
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
command -v python3 >/dev/null 2>&1 || exit 0
# Validate the ORIGINAL input bytes before any shell-string conversion
# (53ca #8): bash command substitution silently drops NUL bytes and
# jq keeps the last duplicate key, so a raw NUL or a duplicated gate
# field must be rejected here, on the bytes as delivered. The
# validator re-emits a normalized single JSON value (or nothing).
input=$(timeout 3 python3 -c '
import json, sys
raw = sys.stdin.buffer.read()
if not raw or b"\x00" in raw:
    sys.exit(1)
def no_dup(pairs):
    obj = {}
    for k, v in pairs:
        if k in obj:
            raise ValueError("duplicate key")
        obj[k] = v
    return obj
def no_const(c):
    raise ValueError("non-JSON constant")
try:
    obj = json.loads(raw.decode("utf-8"), object_pairs_hook=no_dup,
                     parse_constant=no_const)
except Exception:
    sys.exit(1)
sys.stdout.write(json.dumps(obj))
' 2>/dev/null) || exit 0
[[ -n "$input" ]] || exit 0

# 1. Strict guard: exactly one value, an object, a Stop, boolean false.
ok=$(printf '%s' "$input" | timeout 3 jq -se '
  length == 1
  and (.[0] | type == "object")
  and (.[0].hook_event_name == "Stop")
  and (.[0].stop_hook_active | type == "boolean" and . == false)
' 2>/dev/null) || exit 0
[[ "$ok" == "true" ]] || exit 0

sid=$(printf '%s' "$input" | timeout 3 jq -r '.session_id // empty | if type=="string" then . else empty end' 2>/dev/null) || exit 0

# 0+2+3. Opt-in, restriction and scope gates (bounded; any failure or
# uncertainty is a silent no-block). The validated JSON itself goes
# to the gate (53ca t2 #7): extracting cwd/transcript_path through
# shell strings would drop a decoded NUL or trailing newline, so
# eligibility could be established from a different path than the
# one supplied. The gate decodes the fields itself, rejects NULs,
# and preserves every other path character through lookup. (sid
# above is only the counter label, gated after the verdict.) Only
# the three fields the gate reads cross in argv (53ca t3 #7): the
# full payload put the entire last_assistant_message in one
# argument and E2BIG silenced eligible sweeps on large replies.
# jq -c re-encodes them as JSON, so decoded NULs and trailing
# newlines in paths survive exactly as with the whole object.
# Values cross UNCHANGED (4370 t2 #8): `//null` rewrote a supplied
# false transcript_path to null, re-enabling session discovery the
# gate reserves for absent/null paths.
command -v python3 >/dev/null 2>&1 || exit 0
small=$(printf '%s' "$input" | timeout 3 jq -c '{cwd:(if has("cwd") then .cwd else null end),session_id:(if has("session_id") then .session_id else null end),transcript_path:(if has("transcript_path") then .transcript_path else null end)}' 2>/dev/null) || exit 0
[[ -n "$small" ]] || exit 0
verdict=$(timeout 4 python3 - "$small" 2>/dev/null <<'PY'
import glob, json, os, re, sys
def _no_const(c):
    raise ValueError("non-JSON constant")
try:
    _stop = json.loads(sys.argv[1], parse_constant=_no_const)
except Exception:
    print("unverifiable")
    sys.exit(0)
def _field(name):
    v = _stop.get(name) if isinstance(_stop, dict) else None
    return v if isinstance(v, str) else ""
cwd, sid, tp = _field("cwd"), _field("session_id"), _field(
    "transcript_path")
if any("\x00" in v for v in (cwd, sid, tp)):
    print("unverifiable")
    sys.exit(0)

def session_file():
    # The named transcript is the ONLY transcript (4370 #8): an
    # explicit transcript_path (any present non-null value) is
    # authoritative — if it cannot be read as a file, no other log
    # may be substituted. Session-ID discovery serves only the
    # supported absent/null case and requires exactly one match.
    _raw_tp = _stop.get("transcript_path") \
        if isinstance(_stop, dict) else None
    if _raw_tp is not None:
        return tp if tp and os.path.isfile(tp) else None
    if sid and re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._-]*", sid):
        root = os.environ.get("MUSE_SESSIONS_DIR") or os.path.expanduser(
            "~/.local/share/muse/sessions")
        hits = glob.glob(os.path.join(root, "*", "*", "*", sid, "session.jsonl"))
        if len(hits) == 1:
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
        data = f.read()
        try:
            # Strict decode (53ca #7): discarding undecodable bytes
            # could hide an instruction, so the log is unverifiable.
            return data.decode("utf-8"), size <= LIMIT
        except UnicodeDecodeError:
            return "", False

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
current_provisional = False  # True when current_run was seated
# only as a delivery RECEIVER (no verified start owns the reply):
# a confirmation or replay establishing the latest start's owner
# may supersede it (7e30 t7 #2)
started_runs = set()  # runs whose top-level start was already processed:
# a repeated start confirmation for one of these is idempotent and
# must preserve steers delivered to that run since (74cd turn 6)
confirmed_runs = set()  # runs whose FIRST associated start confirmation
# was processed: that first one must retain every decoded block of its
# turn even when the started line already ran (74cd turn 7)
seen_ids = set()  # every top-level record id observed (53ca t7 #1):
# a causation target in this set resolved to a real record,
# however it classified; one absent everywhere is unresolved.
decoded_ids = {}  # intent/delivery/record id -> decoded instruction texts
accepted_owner = {}  # accepted intent/record id -> canonical id of
# the ONE accepted record it names (53ca t2 #5): a materialization
# whose intent_id and envelope_record_id name DIFFERENT accepted
# records is contradictory and consumes neither
accepted_conflicts = set()  # ids claimed by two accepted records
owner_dep_edges = {}  # unresolved reference id -> {materialization
# record ids that named it} (4370 t2 #4): explicit intent/envelope/
# delivery references are retained even while unresolved, so an
# acceptance arriving late propagates its owner through the
# materialization. Propagation-only: these are not causation
# parents and never enter the grounding graph.
drain_sources = {}  # item id -> {snapshot sources a drain decoded
# for it} (4370 t2 #6): reconciled against the queue's source for
# the same item at transcript end, in either arrival order.
pending_causation = {}  # causation id -> {ids first seen chaining
# to it}: provenance is durable at first sight (53ca t5 #3) — the
# link is recorded when the queue/drain/start record is read and
# reconciled by identity when the referenced accepted record
# appears, never reconstructed later from weaker evidence (shared
# text, chronology). The graph is RETAINED (53ca t6 #2): ownership
# and conflicts propagate transitively along it (intent -> queue
# -> drain) whenever an upstream id resolves, however late.
provisional_claims = []  # id sets a retirement (materialization /
# queue / user drain) treated as naming ONE accepted instruction
# (53ca t6 #1): retirement is provisional until the transcript
# ends, then every claim is revalidated against the COMPLETE
# ownership evidence — a claim a late record contradicts never
# released anything, whatever order the records arrived in.
mat_top_runs = {}  # top-level materialization record id -> the
# run its FIRST sighting established (53ca t8 #1): a confirmation's
# identity includes its run ID, so the same record replayed under
# a different run is a conflicting, unlinked record.
mat_runs = {}  # materialization identity key -> receiver run of
# its FIRST sighting (4370 #1): keys are derived AFTER canonical
# owner resolution ("rec:" record id, "owner:" accepted owner), so
# renaming the same accepted instruction (intent vs envelope vs
# causation) or replaying one record under a second receiver —
# on EITHER outcome branch — is one conflicting receiver.
mat_sightings = []  # (candidate ids, record id, outcome kind,
# receiver, delivery ids) per materialization (4370 #1/#3):
# receiver consistency is revalidated at transcript end, so an
# owner that arrives only after both sightings still unifies
# their canonical identity — and two sightings naming one
# delivery (intent / envelope / delivery record / causation)
# keep one receiver even when no acceptance ever owned it
# (4370 t3 #3).
receiver_bindings = []  # (id set, run, kind) per START that
# consumed an accepted entry by identity, or QUEUE that named
# its receiver (4370 t3 #3, t5 #4): kind is "start" or "queue",
# so carriage and reconciliation can tell turn ownership from
# a delivery receiver. The final receiver reconciliation
# weighs all record types together.
queue_carriage = []  # (id set, texts, run) per user queue that
# named a receiver (4370 t5 #1): a queue proves delivery only
# of the texts IT carried, exactly like a drain (t4 #1) —
# acceptance blocks no carrier delivered stay pending in
# either arrival order.
nonuser_drain_sightings = []  # (texts, source) per ID-less
# decoded non-user drain (4370 t5 #5): rechecked against the
# complete queue set at transcript end, symmetric with the
# user-drain re-resolution (t4 #7) — a late user queue with
# the same text is a disputed attribution whenever it arrived.
malformed_caus_ids = set()  # record ids whose supplied
# causation_id is present but not a string (4370 t5 #7), on
# ANY carrier: the record is indeterminate-and-present, so a
# claim grounding through it is ungrounded, never a leaf.
unmatched_mats = []  # candidate id sets of materializations
# no decoded instruction matched YET (4370 t6 #9): unmatched is
# decided against the COMPLETE record set at transcript end —
# a delivery whose acceptance arrives after it was delivered,
# not an unverifiable first sighting.
queue_drain_ids = set()  # record/item ids observed on queue
# or drain records (4370 t6 #4): record KIND is part of
# identity, so no start reference may resolve to one of these,
# whichever record arrived first.
start_ref_ids = set()  # every run_started_* reference a
# confirmation supplied (4370 t6 #4), checked against
# queue_drain_ids when the record set is complete.
owner_first_seq = {}  # accepted owner -> seq its acceptance was
# first seen (4370 t4 #2): a top-level confirmation whose
# instruction was accepted before the start that opened the
# current reply is historical, whenever its delivery arrived.
owner_seqs = {}  # accepted owner -> [seq of EVERY sighting,
# duplicates included] (4370 t5 #2): stale-by-sequence holds
# only when every copy precedes the current start, so a
# byte-identical duplicate's placement alone never decides.
latest_start_seq = 0  # seq of the start that opened the segment
del_parent = {}  # union-find over co-supplied delivery ids
# (4370 t4 #4): a queue's record ID and item ID name ONE delivery.
start_link_caus = {}  # canonical start -> {causation ids any
# compatible sighting supplied} (4370 t4 #3): owner and run may
# arrive on different replays of one start.
start_link_emitted = set()  # (canon, run, caus) bindings emitted
drain_sightings = []  # (item id or None, snapshot texts,
# targets, drain ids) per decoded user drain (4370 t3 #4):
# drain-to-queue resolution is repeated against the COMPLETE
# queue set at transcript end — a queue arriving after its
# drain still contributes its stored texts to the receiver,
# and a late conflicting queue still poisons ID-less recovery.
superseded_receivers = set()  # runs that already held a
# delivered instruction when a later verified top-level start
# opened (4370 t3 #2): a delayed first confirmation for one of
# these is historical evidence, never a reopening of the newer
# reply, unless it positively names that reply's start.
accepted_seen = {}  # canonical accepted key -> (intent, rec,
# texts) of its first sighting (4370 #9): delivered state is
# terminal, so a compatible replay appends no fresh pending
# entry; a conflicting replay is indeterminate.
drain_retirements = []  # (drain core ids, consumed entry) pairs
# (53ca t8 #2): when the accepted-owner evidence arrives only
# after a drain consumed an entry, the final check revalidates
# the IDENTITY actually consumed against the drain's owner.
confirmation_checks = []  # (run_id, candidate ids) per matched
# top-level confirmation (53ca t8 #3): run-only ownership is
# resolved again against ALL start evidence for that run at
# transcript end, whenever that evidence arrived.
drained_runs = set()  # runs whose empty started a decoded drain explains
pending_drain = False  # drain seen, its (run-id-less) empty start pending
pending_drain_receiver = None  # that pending drain's receiver, when
# the drain record itself proves one (53ca #5); None = unproven
unresolved = []  # user drain texts whose receiver no record has
# proven yet, each {"ids": {...}, "texts": [...]} (53ca #1): an
# exact demand here could belong to any later start, so it stays
# silent until a materialization assigns it by ID
# The active top-level reply (current_run + seg_prompts) is tracked
# independently of inbox receivers (review 7e30 #1): a child drain or a
# delayed delivery names a RECEIVING run, never a new top-level turn,
# so neither may move current_run. started_identity records each
# run's first start (record id + prompt) so a repeated started line
# is recognized as a replay of that run, not a new turn.
started_identity = {}  # run_id -> (record id, prompt) of its first start
start_records = {}  # top-level record id -> (prompt, run_id) of the
# start record first processed under it (either start path): native
# logs carry a unique id on every start record, so an identical
# start record seen again is a replay, never a new turn, and must
# not clear the segment — while a repeated line with a DISTINCT id
# stays a genuine new turn (7e30 t2 #2). The same ID carrying a
# DIFFERENT prompt or run is contradictory evidence, never a replay
# (7e30 t3 #4); an omitted run_id on either sighting is compatible.
latest_start_rec = None  # record id of the prompt-carrying start
# that opened the active reply (a per-seq sentinel when that start
# carried no record id): a confirmation referencing an observed
# start record OTHER than this one is delayed evidence for a
# superseded turn, never a reopening (7e30 t6 #1)
start_alias = {}  # observed start identifier (session record id
# OR source_run_record_id) -> canonical start_records key: both
# IDs a native start carries name the SAME start, so a
# confirmation referencing either resolves to it (7e30 t7 #4)
non_user_start_recs = set()  # start identifiers observed on
# prompt-less records (task starts): cached for replay detection
# only — they supplied no user instruction, so a confirmation
# referencing one proves no user-turn start (7e30 t8 #4)
cur_seq = 0  # log-line counter (queue observation order)
unbound = []  # decoded accepted entries not yet associated with a
# receiving run, each {"ids": {intent/record ids}, "texts": [...]}
# (7e30 #2, keyed by intent per 7e30 t2 #1): materialization consumes
# only its OWN entry by id; a partial start matching several pending
# entries by shared text retains all of them until an id resolves the
# association, and an unbound exact demand stays silent at the end.
run_texts = {}  # run_id -> user texts delivered to it before its start
drained_user_runs = set()  # drained_runs subset fed by a user_steer
queued_items = {}  # item_id -> (source, [texts], first-queued seq)
# of a decoded queued delivery, stored together by item id (7e30
# t2 #3); differing texts observed for one item are ALL preserved,
# never last-write-wins (7e30 t4 #3)
queued_conflicts = set()  # item ids observed queued under CONFLICTING
# sources: neither observation wins, and a drain relying on the item
# is unverifiable (7e30 t3 #3)
queued_by_text = {}  # text -> {(source, item_id, seq)} (drain identity
# fallback, 7e30 #4): a set, so conflicting sources/ids for one text
# read as ambiguity instead of last-write-wins (7e30 t2 #3)

def register(ids, texts):
    # Registration ACCUMULATES the deduplicated text set under
    # each id (7e30 t8 #6): one delivery identity can carry
    # several decoded texts (snapshot prompt + body + stored),
    # and a later materialization resolving that id must recover
    # all of them — last-write-wins silently dropped all but one.
    for i in ids:
        if isinstance(i, str) and i:
            cur = decoded_ids.setdefault(i, [])
            for t in texts:
                if t not in cur:
                    cur.append(t)

def seg_add(text):
    if not seg_prompts or seg_prompts[-1] != text:
        seg_prompts.append(text)

def seg_load(texts):
    seg_prompts.clear()
    for t in texts:
        seg_add(t)

def apply_run_texts(run):
    for t in run_texts.pop(run, []):
        if t not in seg_prompts:
            seg_add(t)

def note_new_top_start(new_run):
    # A verified new top-level start supersedes every run that
    # ALREADY held a delivered instruction at this moment (4370
    # t3 #2): retained receiver texts, started/confirmed runs,
    # and the provisionally seated receiver alike. Their later
    # first confirmations are historical unless they name THIS
    # start.
    superseded_receivers.update(
        r for r in (set(run_texts) | started_runs | confirmed_runs
                    | drained_user_runs | {current_run})
        if r and r != new_run)

def claim_parent_check(node_ids, caus):
    # Every restriction-clearing record joins the final parent
    # grounding under a node of its own (4370 t3 #6): when the
    # record supplies a causal parent but no identifier a claim
    # could attach to, a synthetic per-record node carries the
    # edge, so an absent or cyclic parent is seen instead of
    # the edge vanishing with the missing child id.
    nodes = [i for i in node_ids if isinstance(i, str) and i]
    if isinstance(caus, str) and caus and not nodes:
        nodes = [f"\x00anon:{cur_seq}"]
        note_causation(caus, nodes)
    if nodes:
        provisional_claims.append(set(nodes))

def _as_id_list(v):
    # Normalize a supplied-alias argument (one id or several,
    # 4370 t3 #5) to the list of usable string ids.
    if isinstance(v, str):
        return [v] if v else []
    if isinstance(v, (list, tuple)):
        return [i for i in v if isinstance(i, str) and i]
    return []

def inspect_run_texts(run):
    # Weigh a run's retained texts in the segment WITHOUT removing
    # them (53ca t2 #3): when no record proves who an empty start
    # belongs to, the eventual receiver still needs its texts at
    # ITS start, so inspecting must preserve them.
    for t in run_texts.get(run, []):
        if t not in seg_prompts:
            seg_add(t)

def unresolved_resolve(ids, texts):
    # An unresolved drain retires only after a VALIDATED receiver
    # has taken ownership of its COMPLETE text set (53ca t2 #1):
    # callers invoke this only on receiver-proven paths, and an
    # entry leaves only when every one of its texts is in the set
    # that receiver was assigned — naming the delivery ID alone
    # proves nothing about who received it.
    unresolved[:] = [e for e in unresolved if not (
        any(isinstance(i, str) and i and i in e["ids"] for i in ids)
        and all(t in texts for t in e["texts"]))]

def apply_receiver_text(text, targets):
    # Apply a user text recovered by queue item id to its RECEIVING
    # run (7e30 t2 #3): into the segment when that run owns the
    # active reply, held for its start when it has not started, and
    # bind-only for an older non-active run.
    global current_run, current_provisional
    if text not in prompts:
        prompts.append(text)
    recv = targets[0] if targets else None
    if recv is None or recv == current_run or current_run is None:
        if text not in seg_prompts:
            seg_add(text)
        if recv and recv not in started_runs \
                and text not in run_texts.get(recv, []):
            # Retain under the identified receiver until ITS start
            # consumes it (7e30 t5 #3): when the active run is
            # unknown this branch also provisionally seats the text
            # in the segment, which an intervening turn would clear
            # before the receiver's own start.
            run_texts.setdefault(recv, []).append(text)
        if recv and current_run is None:
            current_run = recv
            current_provisional = True  # receiver only (t7 #2)
    elif recv not in started_runs:
        if text not in run_texts.get(recv, []):
            run_texts.setdefault(recv, []).append(text)

def expand_ids(ids):
    # Canonical expansion of an id set (53ca t7 #2): every alias
    # of ONE start, decided before any text or ownership use.
    out = set()
    for i in ids:
        if isinstance(i, str) and i:
            out.update(canonical_ids(i) or {i})
    return out

def unbound_consume_text(text, ids=(), owner=None):
    # One delivery logged twice (accepted + queued/drained line): the
    # re-logged text leaves its pending entry ONLY when an intent /
    # delivery / record identity on the consuming line names that
    # entry as its owner (7e30 t2 #1, t4 #1). Text plus chronology
    # is never identity — being already pending when another
    # delivery queued does not make this delivery its owner — so a
    # text-only match stays pending on queue and drain lines.
    # When the consuming line's own instruction owner is proven
    # (53ca t7 #4), an entry owned by a DIFFERENT accepted record
    # never retires here — in particular not through a receiver
    # run id that merely collides with that entry's intent id:
    # retirement keys on (queue, instruction identity).
    xids = expand_ids(ids)
    # Completed-owner identity, as in unbound_link (4370 t6 #9).
    _cowners, _cconf = owners_for(
        [i for i in ids if isinstance(i, str) and i])
    hits = [e for e in unbound if text in e["texts"]
            and (any(i in e["ids"] for i in xids)
                 or (not _cconf and len(_cowners) == 1
                     and e.get("owner") in _cowners))
            and (owner is None or e.get("owner") in (None, owner))]
    if len(hits) == 1:
        # Report the entry ACTUALLY consumed (53ca t8 #2): a
        # caller whose owner evidence can still arrive records
        # this identity for end-of-transcript revalidation.
        consumed = {"owner": hits[0].get("owner"),
                    "ids": set(hits[0]["ids"])}
        while text in hits[0]["texts"]:
            hits[0]["texts"].remove(text)
        if not hits[0]["texts"]:
            unbound.remove(hits[0])
        return consumed
    return None

def assign_accepted_owner(new_id, owner):
    # Set one id's accepted owner; a different established owner
    # turns the id into a conflict. Returns whether state changed.
    if not (isinstance(new_id, str) and new_id) or owner is None:
        return False
    if new_id in accepted_owner:
        if accepted_owner[new_id] != owner \
                and new_id not in accepted_conflicts:
            accepted_conflicts.add(new_id)
            return True
        return False
    accepted_owner[new_id] = owner
    return True

def propagate_causation(seeds):
    # Push resolved ownership AND conflicts transitively along the
    # durable causation graph (53ca t6 #2): intent -> queue ->
    # drain, until no dependent changes. A conflicting parent
    # taints every descendant, so no descendant stays claimable by
    # another intent. Each work item is (re)queued only when its
    # own state changed, so the walk terminates.
    work = [i for i in seeds if isinstance(i, str) and i]
    while work:
        cur = work.pop()
        # Canonicalize FIRST (53ca t7 #2): the owner, conflict
        # state and dependent edges of ONE start live on whichever
        # alias each record happened to use, so all of them decide
        # together — including an alias a replay supplied only
        # after dependent records had already arrived.
        expanded = canonical_ids(cur) or {cur}
        _ows, conflicted = owners_for(sorted(expanded))
        owner = next(iter(_ows)) if len(_ows) == 1 else None
        if len(_ows) > 1:
            conflicted = True
        if owner is None and not conflicted:
            continue
        _deps = set()
        for _e in expanded:
            _deps.update(pending_causation.get(_e, ()))
            _deps.update(owner_dep_edges.get(_e, ()))
        for dep in list(_deps):
            changed = False
            if conflicted and dep not in accepted_conflicts:
                accepted_conflicts.add(dep)
                changed = True
            if owner is not None and assign_accepted_owner(dep, owner):
                changed = True
            if changed:
                work.append(dep)

def inherit_accepted_owner(ids, new_ids):
    # Ownership by unambiguous identity alone (53ca t4 #4): when
    # the supplied ids name exactly ONE accepted owner (a
    # causation_id chaining to its intent), the new queue/drain
    # ids inherit that owner whether or not their text matches a
    # pending block — a distinct text must not strip a known
    # provenance and leave the ids claimable by another intent.
    # A supplied id claimed by two accepted records (or naming
    # two owners) taints the new ids instead (53ca t6 #2).
    new_ids = [i for i in new_ids if isinstance(i, str) and i]
    owners, _ic = owners_for([i for i in ids
                              if isinstance(i, str) and i])
    if _ic or len(owners) > 1:
        for i in new_ids:
            accepted_conflicts.add(i)
        propagate_causation(new_ids)
        return False
    if len(owners) != 1:
        return False
    owner = next(iter(owners))
    for i in new_ids:
        assign_accepted_owner(i, owner)
    propagate_causation(new_ids)
    return True

def note_causation(caus_id, new_ids):
    # Record a causation link at FIRST SIGHT (53ca t5 #2/#3) in
    # the durable graph, known target or not (53ca t6 #2): when
    # the referenced id already has an owner/conflict, propagation
    # resolves the new ids immediately; otherwise the edge stays
    # until the target resolves — including through intermediate
    # queue/drain ids that are themselves still pending. A link
    # whose target never arrives proves nothing.
    if not (isinstance(caus_id, str) and caus_id):
        return
    ids = [i for i in new_ids if isinstance(i, str) and i]
    if not ids:
        return
    pending_causation.setdefault(caus_id, set()).update(ids)
    propagate_causation([caus_id])

def unbound_link(text, ids, new_ids):
    # Transfer, don't retire (53ca t2 #2): a queue/drain line that
    # proves WHICH accepted instruction it carries (causation/id
    # link) but not WHO receives it must not consume the pending
    # entry. Instead the entry gains this line's own record/item
    # IDs, so a later receiver-proven materialization naming the
    # queue/drain record can still release exactly this entry.
    # The gained IDs also inherit the entry's accepted OWNER
    # (53ca t3 #4): a later materialization naming one beside a
    # different intent is the same contradiction as a mismatched
    # envelope. Returns whether the link landed (53ca t3 #3).
    # Identity is the COMPLETED owner, not the id snapshot an
    # entry was created with (4370 t6 #9): an intermediate
    # causal record that resolved to this entry's owner after
    # the entry was created names it exactly as a direct id
    # hit does, in either arrival order.
    _lowners, _lconf = owners_for(
        [i for i in ids if isinstance(i, str) and i])
    hits = [e for e in unbound if text in e["texts"] and (
        any(i in e["ids"] for i in expand_ids(ids))
        or (not _lconf and len(_lowners) == 1
            and e.get("owner") in _lowners))]
    if len(hits) == 1:
        for i in new_ids:
            if isinstance(i, str) and i:
                hits[0]["ids"].add(i)
                owner = hits[0].get("owner")
                if owner is not None:
                    assign_accepted_owner(i, owner)
        propagate_causation(list(new_ids))
        return True
    # No text hit: the ids may still prove the owner (t4 #4) —
    # record that provenance even though this text itself stays
    # pending under its own delivery identity (caller orphans it).
    inherit_accepted_owner(ids, new_ids)
    return False

def unbound_bind_id(matched_id):
    # Associate the pending accepted entry the materialization NAMES
    # (by intent/delivery/record id) with a now-established receiving
    # run (7e30 t2 #1): consume only that entry. A materialization
    # whose id names no pending entry (already bound, or decoded via
    # a queued/started line) consumes nothing — shared text in other
    # pending entries is never a substitute for identity.
    if isinstance(matched_id, str) and matched_id:
        for i, entry in enumerate(unbound):
            if matched_id in entry["ids"]:
                del unbound[i]
                return

def unbound_matches(prompt, ids=()):
    # (entries, by_id): pending accepted entries a started prompt
    # could belong to (7e30 t2 #1). An entry named by one of the
    # start's ids wins outright (by_id True); otherwise every entry
    # whose block equals the prompt, or (for joined prompts) contains
    # / is contained by it when both sides are long enough to be
    # sure. Several text matches mean the partial start cannot
    # distinguish the intents: the caller keeps ALL of them pending
    # and unions their texts into the segment. A text-only match is
    # no identity: a delayed start for an already-established run
    # must not consume it (7e30 t3 #1).
    by_id = [e for e in unbound
             if any(i in e["ids"] for i in expand_ids(ids))]
    if by_id:
        return by_id, True
    return [e for e in unbound if any(
        t == prompt or (min(len(t), len(prompt)) >= 20
                        and (t in prompt or prompt in t))
        for t in e["texts"])], False

def note_start_ids(rec_id, source_id, prompt, run_id):
    # Associate BOTH IDs a verified prompt-carrying start carries
    # (its session record id and its source_run_record_id) with
    # that one start (7e30 t7 #4): a later confirmation may
    # reference either, and both must resolve alike. Prompt-less
    # records (task starts) establish no start identity at all.
    # A start already identified (e.g. by an earlier
    # confirmation, 7e30 t8 #3) keeps its established canonical
    # key: never mint a second identity for the same start.
    # EVERY supplied alias (payload and event locations alike,
    # 4370 t3 #5) resolves and merges together: placement never
    # decides which alias the gate can see.
    _srcs = _as_id_list(source_id)
    canon = resolve_start_ref(rec_id) or next(
        (r for r in (resolve_start_ref(s) for s in _srcs) if r),
        None) or (
        rec_id if isinstance(rec_id, str) and rec_id else (
            _srcs[0] if _srcs else None))
    if canon is None:
        return None
    for i in [rec_id] + _srcs:
        if isinstance(i, str) and i:
            start_alias.setdefault(i, canon)
    if canon not in start_records:
        start_records[canon] = (
            prompt if isinstance(prompt, str) else None, run_id)
    return canon

def resolve_start_ref(ref):
    # The canonical start_records key an observed start reference
    # (session or source record id) names, or None (7e30 t7 #4).
    if not (isinstance(ref, str) and ref):
        return None
    if ref in start_alias:
        return start_alias[ref]
    if ref in start_records:
        return ref
    return None

def canonical_ids(ref):
    # Every identifier naming the ONE start a reference names
    # (53ca t6 #3): the reference itself, its canonical start key,
    # and every alias merged into that start — including an alias
    # a compatible replay supplied after the start's owner was
    # recorded on another alias. Non-start ids expand to alone.
    ids = set()
    if isinstance(ref, str) and ref:
        ids.add(ref)
        canon = resolve_start_ref(ref)
        if canon:
            ids.add(canon)
            ids.update(a for a, c in start_alias.items() if c == canon)
    return ids

def _del_find(x):
    # Union-find root of a delivery id (4370 t4 #4).
    root = x
    while del_parent.get(root, root) != root:
        root = del_parent[root]
    while del_parent.get(x, x) != x:
        del_parent[x], x = root, del_parent[x]
    return root

def _del_union(a, b):
    # Two ids supplied together on one queue/drain record name
    # the same delivery (4370 t4 #4): record ID and item ID.
    if isinstance(a, str) and a and isinstance(b, str) and b:
        ra, rb = _del_find(a), _del_find(b)
        if ra != rb:
            del_parent[max(ra, rb)] = min(ra, rb)

def _note_start_link(rec_id, srcs, caus_id, run_id):
    # A caus-named start is a receiver claim for its intent
    # (4370 t3 #3/#9) — decided over the JOINED evidence of
    # every compatible sighting of the one canonical start
    # (4370 t4 #3): the replay supplying the run completes a
    # binding whose causation an earlier sighting supplied.
    canon = resolve_start_ref(rec_id) or next(
        (r for r in (resolve_start_ref(s) for s in _as_id_list(srcs))
         if r), None) or (
        rec_id if isinstance(rec_id, str) and rec_id else (
            _as_id_list(srcs)[0] if _as_id_list(srcs) else None))
    if canon is None:
        return
    caus_set = start_link_caus.setdefault(canon, set())
    if isinstance(caus_id, str) and caus_id:
        caus_set.add(caus_id)
    run = run_id or start_records.get(canon, (None, None))[1]
    if not run:
        return
    for c in caus_set:
        if (canon, run, c) not in start_link_emitted:
            start_link_emitted.add((canon, run, c))
            receiver_bindings.append((
                expand_ids([rec_id] + _as_id_list(srcs))
                | canonical_ids(canon) | {c}, run, "start"))

def owners_for(ids):
    # (owners, conflicted): accepted owners over the CANONICAL
    # expansion of the supplied ids, decided before any
    # retirement (53ca t6 #3) — equivalent references to one
    # start can never yield opposite decisions.
    expanded = set()
    for i in ids:
        expanded.update(canonical_ids(i))
    return ({accepted_owner[i] for i in expanded
             if i in accepted_owner},
            any(i in accepted_conflicts for i in expanded))

def persist_start_owner(entry, rec_id, source_id, run_id=None):
    # A start that consumes an accepted entry by an
    # instruction-bearing identity (53ca t6 #3b; a receiver run id
    # alone is never such an identity, 4370 t2 #2) persists that entry's
    # owner on the CANONICAL start and every known alias, so a
    # later confirmation naming any of them beside a different
    # intent reads as the conflict it is.
    owner = entry.get("owner") if isinstance(entry, dict) else None
    if owner is None:
        return
    ids = set()
    for i in [rec_id] + _as_id_list(source_id):
        ids.update(canonical_ids(i))
        if isinstance(i, str) and i:
            ids.add(i)
    if isinstance(run_id, str) and run_id:
        # A start binding is receiver evidence (4370 t3 #3):
        # reconciled with every materialization at the end.
        receiver_bindings.append((ids | {
            i for i in entry.get("ids", ())
            if isinstance(i, str) and i}, run_id, "start"))
    # The start's consumption of the entry is a retirement like
    # any other (53ca t6 #1): claim start ids + entry ids as one
    # instruction, revalidated when the owner window closes.
    provisional_claims.append(ids | {
        i for i in entry.get("ids", ()) if isinstance(i, str) and i})
    for i in ids:
        assign_accepted_owner(i, owner)
    propagate_causation(sorted(ids))

def start_replay(rec_id, prompt, run_id, source_id=None):
    # Classify a start record (7e30 t2 #2, t3 #4): "new" (record it
    # and process), "replay" (same record ID, compatible prompt/run
    # — skip), or "conflict" (same ID, changed prompt or run —
    # contradictory evidence; the caller marks unverifiable and
    # skips). A run_id omitted on either sighting is compatible.
    # BOTH observed start IDs (session and source) resolve against
    # established start history — including aliases an earlier
    # confirmation recorded before the start row arrived (7e30
    # t8 #3); IDs resolving to DIFFERENT starts are a conflict.
    global current_run, current_provisional
    pkey = prompt if isinstance(prompt, str) else None
    # All supplied aliases resolve TOGETHER before replay
    # detection (4370 t3 #5): a known alias counts wherever it
    # was supplied, and aliases naming different starts conflict.
    _srcs = _as_id_list(source_id)
    canons = {r for r in [resolve_start_ref(rec_id)]
              + [resolve_start_ref(s) for s in _srcs] if r}
    if len(canons) > 1:
        return "conflict"
    key = next(iter(canons)) if canons else (
        rec_id if isinstance(rec_id, str) and rec_id else None)
    if pkey is None:
        # A prompt-less record is cached for replay detection
        # only: it is never evidence of a user-turn start, and a
        # confirmation referencing it is unverifiable (t8 #4).
        for i in [key, rec_id] + _srcs:
            if isinstance(i, str) and i:
                non_user_start_recs.add(i)
    if key is None:
        return "new"
    prev = start_records.get(key)
    if prev is None:
        for r, (first, p0) in started_identity.items():
            if key == first or rec_id == first:
                prev = (p0 if isinstance(p0, str) else None, r)
                break
    if prev is None:
        start_records[key] = (pkey, run_id)
        return "new"
    if prev[0] != pkey or (prev[1] and run_id and prev[1] != run_id):
        return "conflict"
    if not prev[1] and run_id:
        # Retain the first concrete run ID learned on a compatible
        # replay (7e30 t4 #4): a later concrete ID that disagrees
        # is then a contradiction instead of comparing only with
        # the initially missing value. Omitted IDs stay compatible.
        start_records[key] = (prev[0], run_id)
    # Bind a concrete run ID learned on a compatible replay to the
    # already-observed start (7e30 t6 #1): its later first
    # confirmation then reads as already-started, not a new turn.
    # The active reply is untouched — the run becomes current only
    # when this record is the latest start and no run owns it yet.
    # Only a VERIFIED user-turn start (a prompt-carrying record)
    # may claim its run this way (7e30 t7 #1): replaying an
    # ordinary prompt-less task record that happens to carry the
    # run ID must not make the real user start look historical.
    bind_run = run_id or prev[1]
    if bind_run and prev[0]:
        started_runs.add(bind_run)
        started_identity.setdefault(bind_run, (key, prev[0]))
        if key not in start_records:
            start_records[key] = (prev[0], bind_run)
        if run_id and key == latest_start_rec \
                and (current_run is None or current_provisional):
            # This replay first establishes ownership of the
            # active start: its retained receiver texts belong
            # to the segment NOW, before any confirmation
            # (7e30 t7 #3).
            current_run = run_id
            current_provisional = False
            apply_run_texts(run_id)
    # Merge compatible NEW aliases before returning (53ca t5 #4):
    # a replay that first supplies the start's other identifier
    # (session or source record id) must SAVE it under the same
    # canonical start, owner unchanged — otherwise a later row
    # carrying only that alias looks like a distinct new start
    # and can reseat its run on fresh drain credit. Prompt-less
    # records (prev prompt None) establish no start identity.
    if prev[0] is not None:
        for i in [rec_id] + _srcs:
            if isinstance(i, str) and i:
                start_alias.setdefault(i, key)
    return "replay"

def recognized_nonuser(source):
    # The only inbox sources the gate can CLASSIFY as non-user
    # (53ca t8 #7, 4370 #7): the observed values, EXACTLY. A
    # prefix ("subagent_result " with a trailing space, any
    # future_source) is unclassified and therefore unverifiable
    # — never silently non-user.
    return source in ("background_task_terminal", "subagent_result",
                      "subagent_input")

def queue_note(source, text, item_id):
    # Remember a decoded queued delivery by item id and by text
    # together (7e30 t2 #3), so a later drain can recover BOTH its
    # source and its instruction from the item that actually queued.
    # The same item queued again under a DIFFERENT source is a
    # contradiction, never an overwrite: the item's source becomes
    # ambiguous (None) and the conflict is remembered (7e30 t3 #3).
    # Differing TEXTS for one item are preserved together: a later
    # observation never overwrites an earlier restriction, and a
    # textless drain applies every preserved text (7e30 t4 #3).
    item = item_id if isinstance(item_id, str) and item_id else None
    body = text if isinstance(text, str) and text else None
    if item:
        prev = queued_items.get(item)
        if prev is None:
            queued_items[item] = (source, [body] if body else [], cur_seq)
        else:
            texts = list(prev[1])
            if body and body not in texts:
                texts.append(body)
            if prev[0] is not None and prev[0] != source:
                queued_conflicts.add(item)
                queued_items[item] = (None, texts, prev[2])
            else:
                queued_items[item] = (prev[0], texts, prev[2])
    if body:
        queued_by_text.setdefault(body, set()).add((source, item, cur_seq))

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
    # BOTH supplied representations are validated and scanned
    # (4370 #6): a valid model_messages never launders a
    # restriction — or a malformed container — in refill_blocks,
    # and vice versa. An absent/empty field contributes nothing;
    # a present non-empty malformed one is indeterminate (53ca
    # t4 #7). Differing texts union, so every decoded text is
    # restriction-checked like any other instruction.
    msgs = payload.get("model_messages")
    if "model_messages" in payload and msgs not in (None, []) \
            and not isinstance(msgs, list):
        return None
    if isinstance(msgs, list):
        for m in msgs:
            content = m.get("content") if isinstance(m, dict) else None
            if not isinstance(content, list) or not content:
                return None
            for block in content:
                if not isinstance(block, dict) or block.get("kind") != "text" \
                        or not isinstance(block.get("text"), str) \
                        or not block["text"]:
                    return None
                if block["text"] not in texts:
                    texts.append(block["text"])
    blocks = payload.get("refill_blocks")
    if "refill_blocks" in payload and blocks not in (None, []) \
            and not isinstance(blocks, list):
        return None
    if isinstance(blocks, list):
        for block in blocks:
            if not isinstance(block, dict) or block.get("kind") != "text" \
                    or not isinstance(block.get("text"), str) \
                    or not block["text"]:
                return None
            if block["text"] not in texts:
                texts.append(block["text"])
    return texts or None
path = session_file()
if path:
    try:
        text, complete = read_log(path)
    except OSError:
        text, complete = "", False
    if not complete:
        verifiable = False
    def no_dup(pairs):
        # Reject duplicate members anywhere in a transcript record
        # (53ca t2 #6), as for Stop input: last-wins decoding would
        # silently discard a restriction in the earlier member.
        obj = {}
        for k, v in pairs:
            if k in obj:
                raise ValueError("duplicate key")
            obj[k] = v
        return obj
    for line in text.splitlines():
        if not line.strip():
            continue
        try:
            d = json.loads(line, object_pairs_hook=no_dup,
                           parse_constant=_no_const)
        except ValueError:
            # A malformed line could hide a prompt: eligibility unknown.
            verifiable = False
            continue
        if not isinstance(d, dict):
            # A non-object record (53ca #7) is a malformed envelope:
            # it could carry a user record the dispatch below would
            # never see, so eligibility is unknown.
            verifiable = False
            continue
        cur_seq += 1
        ptype = d.get("payload_type")
        if "payload_type" in d and not isinstance(ptype, str):
            # A malformed record discriminator (4370 #7) could be
            # an instruction record no dispatch branch would see:
            # indeterminate, never silently benign.
            verifiable = False
            continue
        if "id" in d and d.get("id") is not None \
                and not isinstance(d.get("id"), str) and ptype in (
                    "runtime.session", "turn.input.user",
                    "runtime.user_intent.accepted",
                    "runtime.user_intent.materialized"):
            # A malformed envelope/record id (4370 #7) on a
            # recognized record: filtering it out would let a
            # sibling field establish a different identity.
            verifiable = False
            continue
        # Validate the ORIGINAL payload shape before any default
        # (53ca t2 #6): `or {}` turned falsy payloads ([]/false/
        # null) into an empty object that dispatched as benign.
        payload = d.get("payload")
        if not isinstance(payload, dict):
            # Identify recognized user events by payload_type BEFORE
            # skipping a malformed payload (74cd turn 6): the type
            # names a user delivery whose text/association is
            # undecodable, so eligibility is unknown. Other types
            # name no user instruction and stay ignored.
            if ptype in ("runtime.user_intent.accepted",
                         "runtime.user_intent.materialized",
                         "turn.input.user", "runtime.session"):
                verifiable = False
            continue
        raw_event = payload.get("event")
        if "event" in payload and not isinstance(raw_event, dict):
            # A present but non-object event on a recognized user
            # record — explicit null included (53ca t2 #6), and
            # turn.input.user included (53ca t4 #7) — could hide a
            # started/steer/prompt record: unverifiable, and never
            # a fallback to a benign sibling prompt field. Other
            # payload types carry no event-dispatched instruction.
            if ptype in ("runtime.session", "turn.input.user",
                         "runtime.user_intent.accepted",
                         "runtime.user_intent.materialized"):
                verifiable = False
            event = {}
        else:
            event = raw_event if isinstance(raw_event, dict) else {}
        kind = event.get("kind")
        if ptype == "runtime.session" \
                and kind == "assistant_tool_calls_committed":
            calls = event.get("tool_calls")
            if isinstance(calls, list):
                for call in calls:
                    if isinstance(call, dict):
                        name = call.get("name")
                        if isinstance(name, str) and name.startswith(
                                ("mcp__brains__", "mcp__brains.")):
                            brains_use = True
        rec_id = d.get("id")
        if isinstance(rec_id, str) and rec_id:
            seen_ids.add(rec_id)
        caus_id = d.get("causation_id")  # native logs chain each
        # delivery line to its intent by causation (7e30 t4 #1)
        if isinstance(rec_id, str) and rec_id \
                and "causation_id" in d and caus_id is not None \
                and not isinstance(caus_id, str):
            # Malformed causal parent on ANY carrier (4370
            # t5 #7): present-but-unreadable, so this record can
            # ground nothing — recorded here for the final
            # grounding walk, whatever its payload_type.
            malformed_caus_ids.add(rec_id)
        if isinstance(rec_id, str) and rec_id \
                and isinstance(caus_id, str) and caus_id:
            # EVERY record's explicit causal edge is retained
            # (4370 t4 #6): an intermediate record that can
            # ground a claim (a tool-calls record included)
            # never reads as a leaf while its own parent is
            # missing or cyclic.
            pending_causation.setdefault(caus_id, set()).add(rec_id)
            # Ownership propagates along the edge the moment it
            # is recorded, on EVERY carrier (4370 t6 #9): an
            # intermediate record (a catalog record included)
            # arriving AFTER its acceptance must join the chain
            # exactly as one arriving before it — otherwise
            # delivered state reopens when the intermediate
            # record merely moves.
            propagate_causation([caus_id])
        run_id_present = "run_id" in payload
        run_id = payload.get("run_id") if isinstance(
            payload.get("run_id"), str) and payload.get("run_id") else None
        if "causation_id" in d and caus_id is not None \
                and not isinstance(caus_id, str) and ptype in (
                    "runtime.session", "turn.input.user",
                    "runtime.user_intent.accepted",
                    "runtime.user_intent.materialized"):
            # A PRESENT malformed instruction identifier (53ca
            # t8 #6) is indeterminate and PRESENT in ownership
            # checks: filtering it out would widen eligibility
            # to whatever the remaining fields claim. An absent
            # or null link keeps the supported ownerless cases.
            verifiable = False
            continue
        if ptype == "runtime.session":
            # A prompt-bearing run event without a CLASSIFIABLE
            # kind (53ca t7 #5, t8 #7) is indeterminate: malformed,
            # ABSENT and unrecognized discriminators alike — the
            # prompt it carries must never just fall through
            # dispatch as a non-user record.
            _inner = event.get("payload")
            _prompt_bearing = "prompt" in event \
                or "prompt" in payload or "body" in event \
                or "delivery_snapshot" in event or (
                    isinstance(_inner, dict) and "prompt" in _inner)
            if _prompt_bearing and kind not in (
                    "started", "inbox_item_queued",
                    "inbox_item_drained",
                    "assistant_tool_calls_committed"):
                verifiable = False
                continue
        if run_id_present and run_id is None and (
                ptype == "turn.input.user"
                or (ptype == "runtime.session" and kind == "started")):
            # A present malformed run id on a user start (53ca
            # t7 #5) never normalizes to absence: normalized, it
            # read as a distinct new turn and cleared the exact
            # segment without establishing any run at all.
            verifiable = False
            continue
        if ptype not in ("runtime.session", "turn.input.user",
                         "runtime.user_intent.accepted",
                         "runtime.user_intent.materialized"):
            # An instruction-bearing record on an UNCLASSIFIED
            # carrier (4370 t2 #7) — payload_type missing, or a
            # near-miss spelling like "runtime.session " — is
            # indeterminate: falling through dispatch would hide
            # the instruction it carries as a non-user record.
            _inner2 = event.get("payload")
            if kind in ("started", "inbox_item_queued",
                        "inbox_item_drained") \
                    or "prompt" in payload or "prompt" in event \
                    or "body" in event \
                    or "delivery_snapshot" in event \
                    or (isinstance(_inner2, dict)
                        and "prompt" in _inner2) \
                    or any(k in payload for k in (
                        "intent_id", "model_messages",
                        "refill_blocks", "outcome")):
                verifiable = False
            continue
        if ptype == "turn.input.user" \
                or (ptype == "runtime.session" and kind == "started"):
            # Every SUPPLIED start alias validates (4370 t2 #7): a
            # malformed source_run_record_id never normalizes to
            # absence, which would let the remaining fields appear
            # to prove a distinct new turn.
            if any(k in c and c.get(k) is not None
                   and not isinstance(c.get(k), str)
                   for c in (payload, event)
                   for k in ("source_run_record_id",)):
                verifiable = False
                continue
        if ptype == "runtime.user_intent.accepted":
            if "intent_id" in payload \
                    and payload.get("intent_id") is not None \
                    and not isinstance(payload.get("intent_id"), str):
                # Malformed supplied intent identity (t8 #6).
                verifiable = False
            texts = intent_texts(payload)
            if texts is None:
                verifiable = False  # user delivery we cannot decode
            else:
                register([payload.get("intent_id"), rec_id], texts)
                # Both IDs name THIS accepted record (53ca t2 #5);
                # an id already claimed by another is a conflict.
                _owner = rec_id if isinstance(rec_id, str) and rec_id \
                    else payload.get("intent_id") if isinstance(
                        payload.get("intent_id"), str) \
                    and payload.get("intent_id") \
                    else f"\x00acc:{cur_seq}"
                for _aid in (payload.get("intent_id"), rec_id):
                    if isinstance(_aid, str) and _aid:
                        if _aid in accepted_owner \
                                and accepted_owner[_aid] != _owner:
                            accepted_conflicts.add(_aid)
                        else:
                            accepted_owner.setdefault(_aid, _owner)
                # Reconcile causation links recorded at first
                # sight against this now-arrived record (53ca
                # t5 #3, t6 #2): ownership/conflicts propagate
                # TRANSITIVELY from either of its IDs through
                # every dependent queue/drain id, however long
                # the chain sat pending.
                # The acceptance's OWN explicit causal parent is
                # an edge too (4370 t2 #5): an acceptance naming
                # its materialization as parent closes a cycle
                # the final graph check must see.
                note_causation(
                    caus_id, [payload.get("intent_id"), rec_id])
                propagate_causation(
                    [payload.get("intent_id"), rec_id])
                # Delivered is terminal (4370 #9): a compatible
                # replay of this SAME accepted record (same
                # envelope/intent identity and texts) creates no
                # fresh pending entry and re-adds no instruction,
                # whether its first entry is still pending or
                # already delivered. A conflicting replay (same
                # identity, different intent/texts) is
                # indeterminate.
                _acc_key = rec_id if isinstance(rec_id, str) \
                    and rec_id else (
                        payload.get("intent_id") if isinstance(
                            payload.get("intent_id"), str)
                        and payload.get("intent_id") else None)
                _acc_sig = (payload.get("intent_id")
                            if isinstance(payload.get("intent_id"), str)
                            else None,
                            rec_id if isinstance(rec_id, str) else None,
                            tuple(texts))
                owner_seqs.setdefault(_owner, []).append(cur_seq)
                if _acc_key is not None and _acc_key in accepted_seen:
                    if accepted_seen[_acc_key] != _acc_sig:
                        verifiable = False
                    continue
                if _acc_key is not None:
                    accepted_seen[_acc_key] = _acc_sig
                owner_first_seq.setdefault(_owner, cur_seq)
                # A FIRST acceptance whose delivery was already
                # recorded (4370 t3 #9) is delivered, not pending:
                # reconcile it against every receiver claim its
                # ids already carry (materializations that named
                # this intent/envelope, drains chained to it) and
                # land its full texts on that proven receiver.
                _acc_ids = {i for i in (
                    payload.get("intent_id"), rec_id)
                    if isinstance(i, str) and i}
                # Matching is by completed identity, not raw
                # intersection (4370 t5 #9): a queue/drain/
                # materialization chained to this acceptance
                # through an intermediate record carries this
                # owner after propagation above, so an indirect
                # I -> Q -> delivery chain reconciles exactly
                # like a direct reference, in any arrival order.
                def _acc_match(_ids):
                    return any(
                        _i in _acc_ids
                        or accepted_owner.get(_i) == _owner
                        for _i in expand_ids(sorted(_ids)))
                _owned_ids = {
                    _i for _i, _o in accepted_owner.items()
                    if _o == _owner} | set(_acc_ids)
                # FULL-carriage receivers: materializations and
                # starts, which take the entry's complete text
                # set. Queues are NOT full carriers (4370
                # t5 #1): including their bindings here assigned
                # every accepted block to a queue's receiver
                # even when the queue carried only one block.
                def _empty_start_binding(_bi2):
                    # A drain-backed EMPTY start proves delivery
                    # only of the blocks its backing drain
                    # carried (4370 t6 #1): its start binding is
                    # no full-carriage receiver, in either
                    # acceptance order. The blocks it did prove
                    # arrive through _drain_deliv below.
                    return any(
                        (resolve_start_ref(_i2) is not None
                         and start_records.get(
                             resolve_start_ref(_i2),
                             (None,))[0] == "")
                        for _i2 in _bi2)
                _mat_recv = {
                    _sr for (_si, _srec2, _sk2, _sr, _sd2)
                    in mat_sightings if _acc_match(_si)} | {
                    _br for (_bi, _br, _bk) in receiver_bindings
                    if _bk == "start" and _acc_match(_bi)
                    and not _empty_start_binding(_bi)}
                # A prior DRAIN or QUEUE proves delivery only
                # of the blocks it actually carried (4370
                # t4 #1, t5 #1): reconcile text by text,
                # exactly as the acceptance-first order
                # consumes only delivered texts — blocks no
                # record delivered stay pending.
                _drain_deliv = {}
                for (_xi2, _it2, _st2, _tg, _di2, _ds2) \
                        in drain_sightings:
                    if _tg and _acc_match(_di2):
                        _drain_deliv.setdefault(
                            _tg[0], set()).update(_st2)
                for (_qi2, _qt2, _qr2) in queue_carriage:
                    if _acc_match(_qi2):
                        _drain_deliv.setdefault(
                            _qr2, set()).update(_qt2)
                _prior_recv = _mat_recv | set(_drain_deliv)
                if len(_prior_recv) > 1:
                    verifiable = False
                if len(_prior_recv) == 1:
                    _recv9 = next(iter(_prior_recv))
                    _deliv9 = list(texts) if _recv9 in _mat_recv \
                        else [t for t in texts
                              if t in _drain_deliv.get(_recv9, ())]
                    for t in _deliv9:
                        apply_receiver_text(t, [_recv9])
                    _left9 = [t for t in texts if t not in _deliv9]
                    if _left9:
                        unbound.append({
                            "ids": set(_owned_ids),
                            "texts": list(_left9), "seq": cur_seq,
                            "owner": _owner})
                        for t in _left9:
                            add_instruction(t)
                else:
                    # The pending entry gains every identity
                    # already proven to belong to this owner
                    # (4370 t5 #9): a later delivery naming the
                    # intermediate queue/drain then binds this
                    # entry exactly as in acceptance-first order,
                    # where the queue would have linked it.
                    unbound.append({  # pending, keyed by intent (7e30 t2 #1)
                        "ids": set(_owned_ids),
                        "texts": list(texts), "seq": cur_seq,
                        "owner": _owner})
                    for t in texts:
                        add_instruction(t)
        elif ptype == "runtime.user_intent.materialized":
            outcome = payload.get("outcome")
            okind = outcome.get("kind") if isinstance(outcome, dict) else None
            # Malformed SUPPLIED instruction identifiers (53ca
            # t8 #6) make this record indeterminate before any
            # filtering or expansion: a contradictory string
            # intent replaced by {} must not widen eligibility
            # to the remaining delivery reference alone.
            _mat_bad_id = any(
                k in payload and payload.get(k) is not None
                and not isinstance(payload.get(k), str)
                for k in ("intent_id", "envelope_record_id")) or (
                isinstance(outcome, dict) and any(
                    k in outcome and outcome.get(k) is not None
                    and not isinstance(outcome.get(k), str)
                    for k in ("delivery_record_id",
                              "run_started_session_record_id",
                              "run_started_source_record_id")))
            if okind not in ("top_level_turn_started", "active_run_delivery"):
                verifiable = False  # delivery we cannot associate
            elif _mat_bad_id:
                verifiable = False
            elif "run_id" in outcome and not (
                    isinstance(outcome.get("run_id"), str)
                    and outcome.get("run_id")):
                # A PRESENT but malformed outcome receiver (53ca
                # t5 #6) is not an absent one: the payload-run
                # fallback may name a run this outcome never
                # established as receiver. Preserve every pending
                # entry and establish nothing.
                verifiable = False
            else:
                # The delivery must associate by an available intent /
                # delivery / record ID with an instruction already
                # decoded (74cd turn 5): an unmatched materialized
                # line names user text the gate has never seen.
                # outcome.run_id alone never associates an active
                # delivery — it names the receiving (already known)
                # run, not the delivered instruction.
                # The materialization's own causal parent is part
                # of its ownership evidence (53ca t8 #4): native
                # records chain causation_id to their intent, so a
                # parent naming a DIFFERENT accepted record is the
                # same contradiction as a mismatched intent.
                candidates = [payload.get("intent_id"),
                              payload.get("envelope_record_id"),
                              outcome.get("delivery_record_id"),
                              outcome.get("run_started_session_record_id"),
                              outcome.get("run_started_source_record_id"),
                              caus_id]
                # Receiver-consistency for this materialization is
                # checked BELOW, after canonical owner resolution
                # (4370 #1): literal intent/envelope keys checked
                # here let a renamed reference to the SAME accepted
                # record establish a second receiver.
                # EVERY supplied reference must identify the SAME
                # accepted record (53ca t2 #5, t3 #4): intent and
                # envelope agreeing proves nothing when the
                # delivery record was causation-linked to a
                # DIFFERENT intent — when known owners disagree,
                # or any supplied id is claimed by two accepted
                # records, the delivery is contradictory, so it
                # establishes nothing and consumes neither entry.
                # Canonicalize first (53ca t6 #3): a start
                # reference resolves through every alias of its
                # one start, so the owner recorded on any alias
                # decides for all of them. Flush the durable
                # causation graph first (53ca t7 #2): an alias a
                # replay supplied after dependent records arrived
                # retroactively resolves their provenance.
                propagate_causation(list(pending_causation))
                _owner_check = list(candidates)
                if okind == "top_level_turn_started":
                    # A top-level confirmation is also checked
                    # against the start ALREADY established for
                    # its explicitly named run (53ca t7 #3):
                    # omitting the redundant start reference
                    # inherits no linkage and bypasses nothing —
                    # the run's proven start owner decides with
                    # the supplied references before any entry
                    # is consumed.
                    _orun0 = outcome.get("run_id")
                    if isinstance(_orun0, str) and _orun0:
                        _est = started_identity.get(
                            _orun0, (None,))[0]
                        if _est:
                            _owner_check.append(_est)
                        _owner_check.extend(
                            _k for _k, _v in start_records.items()
                            if _v[1] == _orun0)
                _owners, _cand_conflict = owners_for(_owner_check)
                if len(_owners) > 1 or _cand_conflict:
                    verifiable = False
                    continue
                # Receiver consistency by CANONICAL identity,
                # before either outcome branch changes the reply
                # or retires anything (4370 #1, 53ca t8 #1): the
                # materialization record id and the sole accepted
                # owner it resolves to each keep the receiver of
                # their first sighting. Naming the same accepted
                # record by intent, envelope or causation derives
                # the same owner key, and replaying one record
                # under a second receiver conflicts on both the
                # top-level and active-delivery branches.
                _mrun = outcome.get("run_id")
                _mrun = _mrun if isinstance(_mrun, str) and _mrun \
                    else (run_id if okind == "active_run_delivery"
                          else None)
                if _mrun:
                    _mkeys = []
                    if isinstance(rec_id, str) and rec_id:
                        _mkeys.append("rec:" + rec_id)
                    if len(_owners) == 1:
                        # One accepted owner, ONE receiver across
                        # outcome kinds (4370 t2 #3): the kind is
                        # not part of the identity.
                        _mkeys.append("owner:" + next(iter(_owners)))
                    if okind == "top_level_turn_started":
                        _mkeys.extend(p + k for p, k in (
                            ("env:", payload.get(
                                "envelope_record_id")),
                            ("intent:", payload.get("intent_id")))
                            if isinstance(k, str) and k)
                    if any(mat_runs.get(k) not in (None, _mrun)
                           for k in _mkeys):
                        verifiable = False
                        continue
                    for k in _mkeys:
                        mat_runs.setdefault(k, _mrun)
                    mat_sightings.append((
                        {c for c in candidates + _owner_check
                         if isinstance(c, str) and c},
                        rec_id if isinstance(rec_id, str) else None,
                        okind, _mrun,
                        # Delivery identity (4370 t3 #3): the ids
                        # naming WHAT was delivered, causation
                        # included — an ownerless delivery keeps
                        # one receiver across sightings.
                        {c for c in (
                            payload.get("intent_id"),
                            payload.get("envelope_record_id"),
                            outcome.get("delivery_record_id"),
                            caus_id)
                         if isinstance(c, str) and c}))
                # Resolve ALL supplied references and take the
                # union of their decoded texts (53ca #2): stopping
                # at the first known ID hid additional instructions
                # the same outcome explicitly names (e.g. a benign
                # intent ID in front of an exact drain record).
                matched = None
                matched_ids = []  # every id that associated (t2 #1)
                # Text derives through the SAME canonical start
                # as ownership (53ca t7 #2): a reference naming
                # any alias of one start recovers the texts every
                # alias decoded, never just the literal id's.
                for c in candidates:
                    for _xc in sorted(expand_ids([c])):
                        if _xc in decoded_ids \
                                and _xc not in matched_ids:
                            matched_ids.append(_xc)
                            for t in decoded_ids[_xc]:
                                if matched is None:
                                    matched = []
                                if t not in matched:
                                    matched.append(t)
                if matched is not None and not matched:
                    matched = []
                if matched is not None:
                    # A queue/drain alias identifies the whole
                    # accepted entry (53ca t3 #2): if any pending
                    # entry is named by an associating id, take the
                    # entry's COMPLETE text set before anything
                    # below retires it — the alias line may carry
                    # only the first block.
                    for _e in unbound:
                        if any(m in _e["ids"] for m in matched_ids):
                            for t in _e["texts"]:
                                if t not in matched:
                                    matched.append(t)
                matched_id = matched_ids[0] if matched_ids else None
                if matched is not None:
                    # This record's grounding node (4370 t3 #6):
                    # an anonymous materialization gets a
                    # synthetic node, so its explicit causal
                    # parent undergoes the same complete check
                    # an identified record's does.
                    _mat_node = rec_id if isinstance(
                        rec_id, str) and rec_id \
                        else f"\x00mat:{cur_seq}"
                    # Provisional claim (53ca t6 #1): everything
                    # this materialization is about to retire or
                    # establish rests on its candidates naming ONE
                    # instruction. An owner that arrives only
                    # later can still invalidate that — the claim
                    # is revalidated at transcript end.
                    # The claim includes THIS record's own id
                    # (4370 t2 #5): the final graph check starts
                    # from the record performing the retirement,
                    # so its missing parent or cycle is seen even
                    # when no later record references it.
                    provisional_claims.append(
                        {c for c in candidates + _owner_check
                         + [_mat_node] if isinstance(c, str) and c})
                    if okind == "top_level_turn_started":
                        # Resolve this run's start ownership AGAIN
                        # at transcript end (53ca t8 #3): evidence
                        # about the run's start that arrives after
                        # this confirmation reclassifies it, never
                        # bypasses the run-only check.
                        _ccrun = outcome.get("run_id")
                        if isinstance(_ccrun, str) and _ccrun:
                            confirmation_checks.append((_ccrun, {
                                c for c in candidates + _owner_check
                                if isinstance(c, str) and c}))
                    # Materialization PRESERVES the chain (53ca
                    # t8 #4): its own record ID inherits the owner
                    # it established (and its causal parent's link),
                    # so a later queue/start referencing this
                    # record decides against that same owner
                    # instead of passing through ownerless.
                    note_causation(caus_id, [_mat_node])
                    # Retain this record's dependency on EVERY
                    # delivery identity it resolved (4370 #3):
                    # ownership that becomes known only later for
                    # the queue/drain/intent it references then
                    # propagates through this record ID (and on to
                    # records chained to it) retroactively, instead
                    # of being copied only when already known here.
                    for _dep_src in matched_ids:
                        if isinstance(_dep_src, str) and _dep_src \
                                and _dep_src != rec_id:
                            note_causation(_dep_src, [_mat_node])
                    # Explicit references that did NOT resolve yet
                    # are retained too (4370 t2 #4): when this
                    # record itself names an intent whose
                    # acceptance arrives later, that owner (and
                    # any conflict) propagates through this record
                    # before downstream claims are validated.
                    if isinstance(rec_id, str) and rec_id:
                        for _cand in candidates:
                            if isinstance(_cand, str) and _cand \
                                    and _cand != rec_id:
                                owner_dep_edges.setdefault(
                                    _cand, set()).add(rec_id)
                        propagate_causation(
                            [c for c in candidates
                             if isinstance(c, str) and c])
                    if len(_owners) == 1 \
                            and isinstance(rec_id, str) and rec_id:
                        assign_accepted_owner(
                            rec_id, next(iter(_owners)))
                        propagate_causation([rec_id])
                if matched is None:
                    # Not YET matched is not unmatched (4370
                    # t6 #9): its acceptance may arrive after
                    # the delivery. Decided against the
                    # complete record set at transcript end.
                    unmatched_mats.append(
                        {c for c in candidates
                         if isinstance(c, str) and c})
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
                    if isinstance(orun, str) and orun:
                        # Consume only entries this confirmation's
                        # associating ids name (7e30 t2 #1, 53ca #2).
                        # The named run is a validated receiver, so
                        # an unresolved drain fully assigned here
                        # retires (53ca t2 #1).
                        for _mid in matched_ids:
                            unbound_bind_id(_mid)
                        unresolved_resolve(matched_ids, matched)
                    # A confirmation may reference its start record
                    # directly (7e30 t6 #1): when that record was
                    # already observed — its start omitted the run
                    # ID, so run-indexed history alone cannot
                    # recognize the turn — and a later start has
                    # superseded it, this is delayed evidence for
                    # that earlier turn, never a reopening. When it
                    # references the start that opened the active
                    # reply and no run owns that reply yet, it
                    # establishes this run's ownership of the
                    # CURRENT segment. A referenced start already
                    # bound to a different run is contradictory.
                    # Resolve ALL supplied start references first,
                    # through either observed ID (session or source
                    # record id — 7e30 t7 #4): references identifying
                    # DIFFERENT starts are contradictory evidence
                    # and establish nothing.
                    raw_refs = [c for c in (
                        outcome.get(
                            "run_started_session_record_id"),
                        outcome.get(
                            "run_started_source_record_id"))
                        if isinstance(c, str) and c]
                    # Every supplied start reference is rechecked
                    # against the COMPLETE record-kind set at
                    # transcript end (4370 t6 #4).
                    start_ref_ids.update(raw_refs)
                    resolved = {r for r in (
                        resolve_start_ref(c) for c in raw_refs) if r}
                    ref_conflict = len(resolved) > 1
                    if ref_conflict:
                        verifiable = False
                    ref_rec = next(iter(resolved)) \
                        if len(resolved) == 1 else None
                    if resolved & non_user_start_recs or any(
                            c in non_user_start_recs for c in raw_refs):
                        # The referenced "start" is a known
                        # prompt-less task record (7e30 t8 #4): it
                        # supplied no user instruction, so this
                        # confirmation establishes no user turn and
                        # eligibility is unverifiable.
                        verifiable = False
                        ref_conflict = True
                    if ref_rec:
                        for c in raw_refs:
                            start_alias.setdefault(c, ref_rec)
                        if ref_rec not in start_records:
                            start_records[ref_rec] = (None, None)
                        if len(_owners) == 1:
                            # Persist the confirmed owner on the
                            # canonical start (53ca t6 #3): every
                            # later reference, by any alias, must
                            # decide against the same owner.
                            _o = next(iter(_owners))
                            for c in [ref_rec] + list(raw_refs):
                                assign_accepted_owner(c, _o)
                            propagate_causation(
                                [ref_rec] + list(raw_refs))
                    ref_active = ref_rec is not None \
                        and ref_rec == latest_start_rec
                    # Freshness is proven, never arrival-based
                    # (4370 t4 #2): a confirmation whose
                    # instruction was accepted before the start
                    # that opened the current reply is historical
                    # for that reply — its delivery arriving only
                    # after that start proves nothing newer.
                    _conf_stale = False
                    if len(_owners) == 1 and not ref_active:
                        _oseqs = owner_seqs.get(
                            next(iter(_owners))) or []
                        _conf_stale = bool(_oseqs) and all(
                            _s < latest_start_seq for _s in _oseqs)
                    if not ref_active and latest_start_seq \
                            and ref_rec is None:
                        # Freshness must be proven by record
                        # evidence, never by arrival order
                        # (4370 t5 #2): a ref-less confirmation
                        # for another run, after a verified
                        # start already opened the current
                        # reply, proves nothing about which
                        # reply it opens — acceptance position
                        # (or a duplicate copy's position) is
                        # not ownership evidence. An UNRESOLVED
                        # start reference proves no more (4370
                        # t6 #3): only a reference RESOLVED to
                        # an observed start (the latest, above)
                        # can open a reply here.
                        _conf_stale = True
                    if isinstance(orun, str) and orun and ref_rec:
                        bound_run = start_records[ref_rec][1]
                        if bound_run and bound_run != orun:
                            verifiable = False
                            ref_active = False
                        elif not bound_run:
                            start_records[ref_rec] = (
                                start_records[ref_rec][0], orun)
                    if isinstance(orun, str) and orun \
                            and orun not in confirmed_runs:
                        confirmed_runs.add(orun)
                        if orun == current_run:
                            # A confirmation referencing a start
                            # OTHER than the latest is historical
                            # evidence (7e30 t8 #2): when this run
                            # is current only as a provisional
                            # delivery receiver, promoting its old
                            # start would replace the newer start
                            # whose owner is still unproven. Record
                            # it, but preserve latest_start_rec and
                            # the provisional seating.
                            # Promotion past a provisional seating
                            # requires POSITIVE evidence this run
                            # owns the LATEST start (53ca #4): a
                            # missing or unresolved start reference
                            # proves nothing, exactly like one
                            # naming an older start, so the
                            # provisional seating (and the final
                            # retained-text check it enables) stands.
                            proven_latest = bool(
                                ref_rec and latest_start_rec
                                and ref_rec == latest_start_rec)
                            if proven_latest:
                                current_provisional = False
                            started_runs.add(orun)
                            if ref_rec:
                                started_identity.setdefault(
                                    orun, (ref_rec,
                                           start_records[ref_rec][0]))
                                if proven_latest:
                                    latest_start_rec = ref_rec
                            for t in matched:
                                if t not in seg_prompts:
                                    seg_add(t)
                            # Retained receiver texts belong to this
                            # turn even on the current-run path
                            # (7e30 t6 #2).
                            apply_run_texts(orun)
                        elif ref_active:
                            # The active reply's own start omitted
                            # its run ID (7e30 t6 #1): own the
                            # CURRENT segment, unioning the decoded
                            # blocks and retained receiver texts —
                            # reset nothing. This outranks the
                            # historical branch even when a delayed
                            # delivery has since provisionally
                            # reseated an older receiver as current
                            # (7e30 t7 #2): a delivery receiver is
                            # never a verified owner, and a latest-
                            # start reference already bound to a
                            # different run was excluded above.
                            started_runs.add(orun)
                            started_identity.setdefault(
                                orun, (ref_rec,
                                       start_records[ref_rec][0]))
                            for t in matched:
                                if t not in seg_prompts:
                                    seg_add(t)
                            current_run = orun
                            current_provisional = False
                            apply_run_texts(orun)
                        elif orun in started_runs \
                                or orun in started_identity \
                                or orun in superseded_receivers \
                                or ref_rec is not None \
                                or ref_conflict or _conf_stale:
                            # Already-observed start (7e30 t5 #1,
                            # t6 #1): record only — bind the run to
                            # its referenced start record — never
                            # reset the active segment to this run.
                            started_runs.add(orun)
                            if ref_rec:
                                started_identity.setdefault(
                                    orun, (ref_rec,
                                           start_records[ref_rec][0]))
                        else:
                            # This confirmation itself opens the
                            # reply (4370 t3 #2): prior receivers
                            # are superseded from here on.
                            note_new_top_start(orun)
                            latest_start_seq = cur_seq
                            if seg_prompts != matched:
                                seg_prompts.clear()
                                for t in matched:
                                    seg_add(t)
                            started_runs.add(orun)
                            current_run = orun
                            current_provisional = False
                            latest_start_rec = ref_rec if ref_rec \
                                else f"\x00conf:{cur_seq}"
                            # Both references this confirmation
                            # supplied name the start it just
                            # established (7e30 t7 #4).
                            for c in raw_refs:
                                start_alias.setdefault(
                                    c, latest_start_rec)
                            if latest_start_rec not in start_records:
                                start_records[latest_start_rec] = (
                                    matched[0] if matched else None,
                                    orun)
                            apply_run_texts(orun)
                            pending_drain = False  # distinct turn (7e30 #3)
                    elif isinstance(orun, str) and orun \
                            and not ref_conflict:
                        # A REPEATED confirmation can still ADD
                        # evidence (53ca t4 #3): the ids it newly
                        # supplies may resolve a pending entry the
                        # first confirmation could not identify, and
                        # that entry was retired above. Merge its
                        # texts into their proven run — into the
                        # segment when that run owns the reply (or
                        # proves the latest start over an unseated
                        # reply), retained under it when it has not
                        # started — without resetting the segment or
                        # reopening the turn. A repeat for a started
                        # historical run stays record-only: its
                        # texts are proven historical by the same ids.
                        if orun == current_run:
                            for t in matched:
                                if t not in seg_prompts:
                                    seg_add(t)
                            apply_run_texts(orun)
                        elif ref_active and (current_run is None
                                             or current_provisional):
                            started_runs.add(orun)
                            started_identity.setdefault(
                                orun, (ref_rec,
                                       start_records[ref_rec][0]))
                            for t in matched:
                                if t not in seg_prompts:
                                    seg_add(t)
                            current_run = orun
                            current_provisional = False
                            apply_run_texts(orun)
                        elif orun not in started_runs:
                            for t in matched:
                                if t not in run_texts.get(orun, []):
                                    run_texts.setdefault(
                                        orun, []).append(t)
                    # Record the start IDs this confirmation
                    # supplied even when no start row has been seen
                    # under them yet (53ca #3): on the current/
                    # record-only branches they were previously
                    # dropped, so the run's late start row looked
                    # like a new turn and cleared a later segment.
                    # This runs for REPEATED confirmations too
                    # (53ca t2 #4): the segment effects above stay
                    # first-confirmation-only, but a repeat that
                    # first supplies compatible start aliases
                    # merges them into the confirmed run's history
                    # — preferably its already-established start —
                    # so the late row replay-resolves instead of
                    # reopening. Conflicting references were
                    # rejected above (ref_conflict / bound-run
                    # mismatch) and register nothing.
                    if isinstance(orun, str) and orun and raw_refs \
                            and not ref_conflict and not any(
                                resolve_start_ref(c) for c in raw_refs):
                        _known = started_identity.get(orun, (None,))[0]
                        if _known and _known in start_records:
                            _prompt0 = start_records[_known][0]
                            if _prompt0 and matched \
                                    and matched[0] != _prompt0:
                                # The supplied IDs would bind this
                                # delivery to a start carrying a
                                # different prompt: conflicting.
                                verifiable = False
                            else:
                                for c in raw_refs:
                                    start_alias.setdefault(c, _known)
                        else:
                            _canon = f"\x00conf-alias:{cur_seq}"
                            for c in raw_refs:
                                start_alias.setdefault(c, _canon)
                            start_records.setdefault(_canon, (
                                matched[0] if matched else None, orun))
                            started_identity.setdefault(orun, (
                                _canon, matched[0] if matched else None))
                else:  # active_run_delivery (7e30 #1 + #2)
                    # Apply the matched blocks to the RECEIVING run:
                    # into the segment when that run owns the active
                    # reply, held for its start when it has not
                    # started, and bound-only when it is an older
                    # non-active run — a delayed delivery never
                    # switches the active reply backward.
                    orun = outcome.get("run_id")
                    receiver = orun if isinstance(orun, str) and orun \
                        else run_id
                    if receiver:
                        for _mid in matched_ids:
                            unbound_bind_id(_mid)  # own entries (t2 #1)
                        # Receiver validated: an unresolved drain
                        # whose complete set was just assigned to
                        # it retires (53ca t2 #1). With no receiver
                        # the entry stays pending untouched below.
                        unresolved_resolve(matched_ids, matched)
                        if receiver == current_run or current_run is None:
                            for t in matched:
                                if t not in seg_prompts:
                                    seg_add(t)
                                if receiver not in started_runs \
                                        and t not in run_texts.get(
                                            receiver, []):
                                    # Retained under the receiver
                                    # until its own start (t5 #3).
                                    run_texts.setdefault(
                                        receiver, []).append(t)
                            if current_run is None:
                                current_run = receiver
                                current_provisional = True
                        elif receiver not in started_runs:
                            run_texts.setdefault(receiver, []).extend(matched)
                    # No identifiable receiver: the blocks stay
                    # unbound, so an exact demand remains silent.
        elif ptype == "runtime.session" and kind == "inbox_item_queued":
            _del_union(rec_id, event.get("item_id"))  # one delivery (t4 #4)
            # This record's KIND is identity evidence (4370
            # t6 #4): its ids can never name a start.
            queue_drain_ids.update(
                i for i in (rec_id, event.get("item_id"))
                if isinstance(i, str) and i)
            if ("kind" in payload
                    and payload.get("kind") not in ("run", "task")) or (
                    "disposition" in event
                    and event.get("disposition") != "steer") or (
                    "run_id" in payload
                    and payload.get("run_id") is not None
                    and not (isinstance(payload.get("run_id"), str)
                             and payload.get("run_id"))):
                # Supplied queue discriminators validate
                # against the supported values, and a supplied
                # receiver id is nonempty (4370 t6 #7): an
                # unclassified carrier kind, disposition or
                # receiver never normalizes to absence and
                # retires nothing.
                verifiable = False
            src = event.get("source")
            sname = src.get("source") if isinstance(src, dict) else None
            if "item_id" in event \
                    and event.get("item_id") is not None \
                    and not isinstance(event.get("item_id"), str):
                verifiable = False  # malformed supplied id (t8 #6)
            if not isinstance(sname, str) or not sname:
                verifiable = False  # cannot tell whose delivery this is
            elif sname == "user_steer":
                inner = event.get("payload")
                # Every present instruction field validates
                # INDEPENDENTLY (53ca t7 #6): a benign body never
                # launders a present-but-undecodable prompt (or
                # payload container). An ABSENT prompt keeps the
                # supported body-only case eligible below.
                if ("payload" in event and inner is not None
                        and not isinstance(inner, dict)) or (
                            isinstance(inner, dict)
                            and "prompt" in inner
                            and inner.get("prompt") is not None
                            and not isinstance(
                                inner.get("prompt"), str)) or (
                            "body" in event
                            and event.get("body") is not None
                            and not isinstance(event.get("body"), str)) or (
                            # Prompts supplied in the OTHER
                            # recognized locations validate too
                            # (4370 t3 #8).
                            any(k in c and c.get(k) is not None
                                and not isinstance(c.get(k), str)
                                for c in (event, payload)
                                for k in ("prompt",))):
                    verifiable = False
                qtexts = []
                # EVERY supplied instruction field is a decoded
                # user text (7e30 t8 #5, 4370 t3 #8): the nested
                # prompt and body, plus a prompt carried on the
                # event or the carrier payload — preferring one
                # location must never hide a restriction in
                # another, here or in the item's stored texts.
                for cand in (inner.get("prompt") if isinstance(
                        inner, dict) else None, event.get("body"),
                        event.get("prompt"), payload.get("prompt")):
                    if isinstance(cand, str) and cand \
                            and cand not in qtexts:
                        qtexts.append(cand)
                if qtexts:
                    register([rec_id, event.get("item_id")], qtexts)
                    # The causation link names this queue's accepted
                    # owner even when a text differs (t4 #4), and is
                    # recorded at first sight even when the
                    # referenced accepted record arrives later
                    # (53ca t5 #3).
                    note_causation(
                        caus_id, [rec_id, event.get("item_id")])
                    if run_id:
                        # A queue naming its run is a receiver
                        # binding (4370 t4 #3) — with OR without
                        # a causation id (4370 t5 #4): the queue
                        # record itself proves its receiver, so
                        # no later record may reassign it. Its
                        # carried texts are recorded alongside
                        # (t5 #1): proven carriage, per block.
                        _qids = expand_ids(
                            [rec_id, event.get("item_id")]) | (
                            {caus_id} if isinstance(
                                caus_id, str) and caus_id else set())
                        receiver_bindings.append((
                            set(_qids), run_id, "queue"))
                        queue_carriage.append((
                            set(_qids), tuple(qtexts), run_id))
                    provisional_claims.append(
                        {i for i in (rec_id, event.get("item_id"),
                                     caus_id)
                         if isinstance(i, str) and i})
                    claim_parent_check(
                        [rec_id, event.get("item_id")], caus_id)
                    orphans = []
                    for text in qtexts:
                        queue_note(sname, text, event.get("item_id"))
                        if run_id:
                            # This line itself proves the receiver:
                            # the pending entry may retire into
                            # run_texts below (7e30 t4 #1).
                            unbound_consume_text(
                                text, ids=[rec_id, event.get("item_id"),
                                           caus_id])
                        else:
                            # The causation/ID link proves WHICH
                            # instruction queued, never WHO receives
                            # it (53ca t2 #2): transfer the pending
                            # entry to this queue record/item instead
                            # of retiring it before any run owns it.
                            # A text the link cannot place in any
                            # accepted entry (an extra body text, or
                            # no accepted record at all) stays
                            # pending under this queue's own delivery
                            # identity below (53ca t3 #3) — the next
                            # start clearing the segment must not
                            # lose it before materialization.
                            if not unbound_link(
                                    text, ids=[rec_id,
                                               event.get("item_id"),
                                               caus_id],
                                    new_ids=[rec_id,
                                             event.get("item_id")]):
                                orphans.append(text)
                        add_instruction(text)
                    if orphans:
                        unresolved.append({
                            "ids": {i for i in (rec_id,
                                                event.get("item_id"))
                                    if isinstance(i, str) and i},
                            "texts": orphans})
                    if run_id:
                        for text in qtexts:
                            if text not in run_texts.get(run_id, []):
                                run_texts.setdefault(
                                    run_id, []).append(text)
                        if current_run is None:
                            current_run = run_id
                            current_provisional = True
                        elif run_id == current_run:
                            current_run = run_id
                else:
                    verifiable = False  # user steer with no decodable text
            elif recognized_nonuser(sname):
                # A decoded non-user queue line can later establish
                # the identity of its drain snapshot (7e30 #4):
                # note BOTH fields, as above (7e30 t8 #5).
                inner = event.get("payload")
                ncands = [c for c in dict.fromkeys(
                    c for c in (inner.get("prompt") if isinstance(
                        inner, dict) else None, event.get("body"),
                        # Same supplied locations as user steers
                        # (4370 t3 #8), for drain identity.
                        event.get("prompt"), payload.get("prompt"))
                    if isinstance(c, str) and c)]
                for cand in ncands or [None]:
                    queue_note(sname, cand, event.get("item_id"))
            else:
                # An UNCLASSIFIED source (53ca t8 #7) cannot hide a
                # literal restriction as a supposed non-user line.
                verifiable = False
            # background_task_terminal / subagent_* / goal_* deliveries
            # are not user instructions: never gated on, never counted.
        elif ptype == "runtime.session" and kind == "inbox_item_drained":
            # Consumption of a queued item into its receiving run. A
            # decoded user_steer snapshot IS that run's user
            # instruction (its started line then carries an empty
            # prompt — 74cd turn 5); a decoded non-user snapshot
            # explains the empty start without gating on its text. A
            # drain with no snapshot classifies nothing new (the
            # queued line already did) and is ignored. Any drain
            # first invalidates an earlier pending ID-less drain
            # association: after an intervening drain, which delivery
            # an ID-less empty start belongs to is ambiguous (7e30 #3).
            pending_drain = False
            pending_drain_receiver = None
            _del_union(rec_id, event.get("item_id"))  # one delivery (t4 #4)
            # Record KIND is identity evidence (4370 t6 #4),
            # as on the queue path.
            queue_drain_ids.update(
                i for i in (rec_id, event.get("item_id"))
                if isinstance(i, str) and i)
            snap = event.get("delivery_snapshot")
            snap_present = "delivery_snapshot" in event and snap is not None
            if snap_present and not isinstance(snap, dict):
                # A PRESENT malformed snapshot (4370 t3 #7) is
                # indeterminate in itself: a stored queue item
                # can never establish what a string/array
                # snapshot says, so no recovery path below may
                # replace it with benign stored evidence. Only
                # the absent/null snapshot stays recoverable.
                verifiable = False
            ssrc = snap.get("source") if isinstance(snap, dict) else None
            sname = ssrc.get("source") if isinstance(ssrc, dict) else None
            if "item_id" in event \
                    and event.get("item_id") is not None \
                    and not isinstance(event.get("item_id"), str):
                verifiable = False  # malformed supplied id (t8 #6)
            if "delivery_visible" in event \
                    and not isinstance(
                        event.get("delivery_visible"), bool):
                # A malformed delivery-visibility discriminator
                # (4370 #7): only a boolean false may classify a
                # drain as invisible, and only a boolean validates
                # at all — a string "false" proves nothing.
                verifiable = False
            iid = event.get("item_id")
            iid = iid if isinstance(iid, str) and iid else None
            # The EXPLICIT item id, before any text recovery
            # below may supply one (4370 t3 #4): a drain that
            # only recovered its item is rechecked at the end
            # as ID-less, however clean the recovery looked.
            _explicit_iid = iid
            stored_item = queued_items.get(iid) if iid else None
            snap_decoded = isinstance(sname, str) and bool(sname)
            # The snapshot's OWN decoded source observation for
            # this item (4370 t2 #6), captured before any recovery
            # overwrites sname: reconciled against the queue's
            # source at transcript end, in either arrival order.
            _snap_src0 = sname if snap_present and snap_decoded \
                else None
            if not snap_present and iid and iid in queued_conflicts:
                # No snapshot and a source-conflicted item: the
                # queue and drain evidence together prove nothing.
                verifiable = False
            if not snap_present and stored_item is None \
                    and event.get("delivery_visible") is not False:
                # A delivery with neither a snapshot nor a
                # uniquely identified stored queue item (53ca
                # t4 #5), and no explicit invisibility: the
                # receiver may be named, but neither source nor
                # delivered text is proven, so the drain is
                # unverifiable — an earlier benign start never
                # lends it eligibility. Omitted visibility is
                # unclassified, not invisible (53ca t5 #7): only
                # an explicitly invisible drain (delivery_visible
                # false) classifies nothing new.
                verifiable = False
            if not snap_present and stored_item \
                    and stored_item[0] == "user_steer":
                # No snapshot (absent or explicit null), but the
                # item id uniquely identifies a stored USER item
                # (53ca t3 #5): its source and texts are already
                # proven, so run the normal drain application with
                # an empty snapshot instead of skipping them.
                snap_present = True
                snap = {}
                sname = "user_steer"
                snap_decoded = True
            if snap_present and iid and iid in queued_conflicts:
                # The item was queued under conflicting sources: no
                # drain relying on it can be classified (7e30 t3 #3).
                verifiable = False
            if snap_present and snap_decoded and stored_item \
                    and stored_item[0] and stored_item[0] != sname:
                # The snapshot and the queue disagree about whether
                # this item carries a user instruction: neither
                # establishes safe eligibility (7e30 t3 #3).
                verifiable = False
            if snap_present and not snap_decoded:
                # A PRESENT snapshot whose source cannot be decoded
                # names a delivery the gate cannot classify (7e30
                # #4) — unverifiable UNLESS an independently decoded
                # queued delivery establishes its identity. The item
                # id establishes it directly; the TEXT fallback is
                # rejected when known item ids conflict (the matched
                # text was queued under a different item) and when
                # the same text was queued under conflicting sources
                # — ambiguous recovery stays silent (7e30 t2 #3).
                est = stored_item[0] if stored_item else None
                if not est and isinstance(snap, dict):
                    sinner = snap.get("payload")
                    stext = sinner.get("prompt") if isinstance(
                        sinner, dict) else None
                    # Weigh BOTH snapshot fields before choosing a
                    # source (7e30 t5 #4): a clean match in one field
                    # never outruns the other field implicating a
                    # source-conflicted or simply different item —
                    # incompatible evidence establishes nothing.
                    poisoned = False
                    usable = set()
                    items = set()
                    for cand in dict.fromkeys(
                            c for c in (stext, snap.get("body"))
                            if isinstance(c, str) and c):
                        compat = [(s, qi) for (s, qi, _sq)
                                  in queued_by_text.get(cand, ())
                                  if qi is None or iid is None
                                  or qi == iid]
                        if any(qi in queued_conflicts for (_s, qi)
                               in compat):
                            # Recovery would depend on an item
                            # already queued under conflicting
                            # sources: removing the item ID supplies
                            # no new evidence, so it stays silent
                            # (7e30 t4 #3).
                            poisoned = True
                        usable.update(s for (s, _qi) in compat)
                        items.update(qi for (_s, qi) in compat
                                     if qi is not None)
                    if not poisoned and len(usable) == 1 \
                            and len(items) <= 1:
                        est = next(iter(usable))
                        if len(items) == 1 and stored_item is None:
                            # Carry the uniquely recovered item
                            # through the same stored-text
                            # application as an explicit item ID
                            # (7e30 t6 #3): the two snapshot fields
                            # jointly identify it, and neither field
                            # alone carries all of its instructions.
                            recovered = next(iter(items))
                            rec_item = queued_items.get(recovered)
                            if rec_item is not None \
                                    and rec_item[0] == est:
                                stored_item = rec_item
                                if iid is None:
                                    iid = recovered
                if est:
                    sname = est
                else:
                    verifiable = False
            if snap_present and snap_decoded \
                    and stored_item is None \
                    and isinstance(snap, dict):
                # Item recovery is independent of source decoding
                # (7e30 t7 #5): an ID-less drain whose snapshot
                # source DOES decode (e.g. an explicit user_steer)
                # must still resolve the queued item its prompt
                # and body JOINTLY identify, or the preferred
                # prompt field hides the item's other stored
                # instruction. An implicated item queued under a
                # different source, conflicting sources, or
                # several items is ambiguous and stays silent.
                sinner2 = snap.get("payload")
                stext2 = sinner2.get("prompt") if isinstance(
                    sinner2, dict) else None
                ritems = set()
                rpoisoned = False
                for cand in dict.fromkeys(
                        c for c in (stext2, snap.get("body"))
                        if isinstance(c, str) and c):
                    compat = [(s, qi) for (s, qi, _sq)
                              in queued_by_text.get(cand, ())
                              if qi is not None
                              and (iid is None or qi == iid)]
                    if any(qi in queued_conflicts
                           for (_s, qi) in compat):
                        rpoisoned = True
                    ritems.update(qi for (_s, qi) in compat)
                if rpoisoned or len(ritems) > 1:
                    verifiable = False
                elif len(ritems) == 1:
                    recovered = next(iter(ritems))
                    rec_item = queued_items.get(recovered)
                    if rec_item is not None \
                            and rec_item[0] is not None \
                            and rec_item[0] != sname:
                        verifiable = False
                    elif rec_item is not None \
                            and rec_item[0] == sname:
                        stored_item = rec_item
                        if iid is None:
                            iid = recovered
            if _snap_src0 and iid:
                drain_sources.setdefault(iid, set()).add(_snap_src0)
            # Joint identity check BEFORE any consumption or
            # drain credit (53ca t5 #1): this drain's causation,
            # record and item ids must name at most ONE accepted
            # owner, no supplied id may be claimed by two
            # accepted records, and a causation id beside an
            # item/record with a known owner must resolve to
            # that same owner. A detected conflict — or an
            # unresolvable causation contradicting a known
            # owner — makes the transcript unverifiable and
            # this drain consumes nothing.
            _drain_ids = [caus_id, rec_id, iid]
            propagate_causation(list(pending_causation))
            _downers, _dc0 = owners_for(_drain_ids)
            drain_conflict = len(_downers) > 1 or _dc0 or (
                isinstance(caus_id, str) and caus_id and _downers
                and not (owners_for([caus_id])[0] & _downers))
            _drain_owner = next(iter(_downers)) \
                if len(_downers) == 1 else None
            if sname == "user_steer" and isinstance(snap, dict):
                # Every present snapshot instruction field
                # validates independently (53ca t7 #6): a benign
                # body never launders a malformed prompt. An
                # absent prompt keeps body-only drains eligible.
                _sinner0 = snap.get("payload")
                if ("payload" in snap and _sinner0 is not None
                        and not isinstance(_sinner0, dict)) or (
                            isinstance(_sinner0, dict)
                            and "prompt" in _sinner0
                            and _sinner0.get("prompt") is not None
                            and not isinstance(
                                _sinner0.get("prompt"), str)) or (
                            "body" in snap
                            and snap.get("body") is not None
                            and not isinstance(snap.get("body"), str)) or (
                            # Prompts supplied in the OTHER
                            # recognized drain locations validate
                            # too (4370 t4 #8) — including the
                            # event's NESTED payload prompt
                            # (4370 t5 #6).
                            any(k in c and c.get(k) is not None
                                and not isinstance(c.get(k), str)
                                for c in (snap, event, payload)
                                for k in ("prompt",)) or (
                            "payload" in event
                            and event.get("payload") is not None
                            and not isinstance(
                                event.get("payload"), dict)) or (
                            isinstance(event.get("payload"), dict)
                            and "prompt" in event["payload"]
                            and event["payload"].get("prompt")
                            is not None
                            and not isinstance(
                                event["payload"].get("prompt"), str))):
                    verifiable = False
                    drain_conflict = True
            if snap_present and isinstance(sname, str) and sname \
                    and sname != "user_steer" \
                    and not recognized_nonuser(sname):
                # An UNCLASSIFIED snapshot source (53ca t8 #7) is
                # unverifiable on the drain path too: who issued
                # the restriction it may carry is not established.
                verifiable = False
                drain_conflict = True
            if ("run_id" in payload
                    and payload.get("run_id") is not None
                    and not (isinstance(payload.get("run_id"), str)
                             and payload.get("run_id"))) or (
                    "kind" in payload
                    and payload.get("kind") not in ("run", "task")) or (
                    isinstance(snap, dict)
                    and "disposition" in snap
                    and snap.get("disposition") != "steer") or (
                    "disposition" in event
                    and event.get("disposition") != "steer"):
                # Malformed or UNCLASSIFIED supplied receiver/
                # discriminator fields on the drain itself
                # (4370 t5 #8, t6 #7): an array or unknown
                # run_id/kind/disposition — and an empty
                # supplied receiver id — never normalizes to
                # absence beside a valid explicit target: the
                # record is indeterminate-and-present, so it
                # retires nothing and credits no empty start.
                verifiable = False
                drain_conflict = True
            if drain_conflict:
                verifiable = False
            elif sname == "user_steer":
                # This user drain's consumption below is likewise
                # provisional (53ca t6 #1): a late owner for its
                # causation/item/record ids can invalidate it.
                provisional_claims.append(
                    {i for i in _drain_ids
                     if isinstance(i, str) and i})
            tgt_present = "drain_target_run_stream" in event
            tgt = event.get("drain_target_run_stream")
            # The target KIND validates before its id is used as a
            # run identity (4370 #7): only an explicit run stream
            # names a receiving run — a task (or any other kind)
            # carrying a run-like id backs no empty start.
            tgt_id = tgt.get("id") if isinstance(tgt, dict) \
                and tgt.get("kind") == "run" else None
            tgt_id = tgt_id if isinstance(tgt_id, str) and tgt_id else None
            _tgt_sid = tgt.get("id") if isinstance(tgt, dict) \
                else None
            if tgt_present and (
                    (tgt is not None and not isinstance(tgt, dict))
                    or (isinstance(tgt, dict) and "id" in tgt
                        and _tgt_sid is not None
                        and not (isinstance(_tgt_sid, str)
                                 and _tgt_sid))):
                # A present target whose stream id is malformed
                # (4370 t3 #7) cannot prove its receiver on ANY
                # path, user_steer included: the recording-run
                # fallback would prove a receiver the supplied
                # target never established.
                verifiable = False
                drain_conflict = True
            if tgt_present and not tgt_id \
                    and isinstance(_tgt_sid, str) and _tgt_sid:
                # A supplied target naming a DECODABLE stream
                # identity under a non-run kind (4370 t2 #7) is
                # indeterminate on every path, user-steer
                # included: discarding it and falling back to
                # the recording run would let the remaining
                # fields prove a receiver the supplied target
                # contradicts. An UNDECODABLE id supplies no
                # identity and keeps the scoped fallback rules
                # below (74cd turn 8 #2).
                verifiable = False
                drain_conflict = True
            if tgt_present and tgt is not None and not tgt_id \
                    and sname == "user_steer":
                # A SUPPLIED user-drain target validates kind
                # AND id independently (4370 t4 #9): {"kind":[]}
                # or {"kind":"task"} without an id derives no
                # receiver — the recording-run fallback is only
                # for a genuinely absent target.
                verifiable = False
                drain_conflict = True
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
            if snap_present and recognized_nonuser(sname) \
                    and not _explicit_iid and not drain_conflict:
                # Retain this ID-less non-user drain's source
                # observation (4370 t5 #5): only user drains
                # entered drain_sightings, so a user queue
                # arriving AFTER this drain escaped the final
                # source comparison a queue-first order got.
                _nu_inner = snap.get("payload") if isinstance(
                    snap, dict) else None
                _nu_texts = tuple(dict.fromkeys(
                    _c for _c in (
                        _nu_inner.get("prompt") if isinstance(
                            _nu_inner, dict) else None,
                        snap.get("body") if isinstance(
                            snap, dict) else None,
                        snap.get("prompt") if isinstance(
                            snap, dict) else None,
                        event.get("prompt"), payload.get("prompt"),
                        event["payload"].get("prompt")
                        if isinstance(event.get("payload"), dict)
                        else None)
                    if isinstance(_c, str) and _c))
                if _nu_texts:
                    nonuser_drain_sightings.append((_nu_texts, sname))
            if snap_present and isinstance(sname, str) and sname \
                    and not drain_conflict:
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
                    if sname == "user_steer":
                        drained_user_runs.update(targets)
                    if not no_fallback:
                        pending_drain = True
                        # Retain WHO this drain proved as receiver
                        # (53ca #5), not just that a drain happened.
                        pending_drain_receiver = targets[0] \
                            if targets else None
                    # The receiver is recorded above only: a drain
                    # (notably a split child drain) never moves the
                    # active top-level reply (7e30 #1).
                if sname == "user_steer":
                    inner = snap.get("payload") if isinstance(
                        snap, dict) else None
                    # BOTH snapshot fields are decoded user texts
                    # (7e30 t7 #5): preferring the prompt must
                    # never hide a distinct body instruction.
                    snap_texts = []
                    for cand in (
                            inner.get("prompt") if isinstance(
                                inner, dict) else None,
                            snap.get("body") if isinstance(
                                snap, dict) else None,
                            # Every supplied drain prompt location
                            # is an instruction (4370 t4 #8), as on
                            # the queue path: a benign body never
                            # hides a literal no-tools prompt.
                            snap.get("prompt") if isinstance(
                                snap, dict) else None,
                            event.get("prompt"),
                            payload.get("prompt"),
                            # The event's nested payload prompt
                            # is an instruction location too
                            # (4370 t5 #6): a benign snapshot
                            # body never hides it.
                            event["payload"].get("prompt")
                            if isinstance(event.get("payload"), dict)
                            else None):
                        if isinstance(cand, str) and cand \
                                and cand not in snap_texts:
                            snap_texts.append(cand)
                    snap_text = snap_texts[0] if snap_texts else None
                    stored_texts = list(stored_item[1]) if stored_item \
                        and stored_item[0] == "user_steer" \
                        and stored_item[1] else []
                    # Retirement keys on (queue, instruction
                    # identity) only (4370 #2): receiver run IDs
                    # (payload run / drain target) place delivered
                    # TEXT below, but they never identify the
                    # accepted instruction a drain may retire — a
                    # receiver string colliding with an intent ID
                    # is no ownership link.
                    drain_ids = [rec_id, iid, caus_id]
                    # Causation provenance for this drain's ids,
                    # independent of text matching (t4 #4),
                    # durable at first sight (53ca t5 #3).
                    note_causation(caus_id, [rec_id, iid])
                    for snap_text in snap_texts:
                        register([rec_id, event.get("item_id")], [snap_text])
                        if targets:
                            _cons = unbound_consume_text(
                                snap_text, ids=drain_ids,
                                owner=_drain_owner)
                            if _cons is not None:
                                # Revalidate the consumed identity
                                # against COMPLETE owner evidence
                                # at the end (53ca t8 #2).
                                drain_retirements.append(
                                    (tuple(_drain_ids), _cons))
                        else:
                            # Receiver unproven (53ca t2 #2 rule):
                            # transfer by drain identity, retire
                            # nothing — the unresolved pool below
                            # also holds these texts.
                            unbound_link(snap_text, ids=drain_ids,
                                         new_ids=[rec_id, iid])
                        add_instruction(snap_text)
                        # BOTH decoded texts apply to the RECEIVING
                        # run (7e30 t4 #2): the snapshot text alone
                        # lands only in the current segment, which
                        # an intervening turn clears before an
                        # unstarted receiver's empty start.
                        apply_receiver_text(snap_text, targets)
                    for stored_text in stored_texts:
                        # The item id identifies a decoded user
                        # delivery: apply every preserved STORED
                        # text to the receiving run even when the
                        # snapshot carries no text, claims a
                        # different text for the same item (all are
                        # retained), or merely repeats a stored
                        # text (7e30 t2 #3, t3 #2, t4 #2/#3).
                        # apply_receiver_text dedupes equal values
                        # per destination, so snap == stored
                        # applies once.
                        register([rec_id, iid], [stored_text])
                        if stored_text not in snap_texts:
                            if targets:
                                _cons = unbound_consume_text(
                                    stored_text, ids=drain_ids,
                                    owner=_drain_owner)
                                if _cons is not None:
                                    drain_retirements.append(
                                        (tuple(_drain_ids), _cons))
                            else:
                                unbound_link(stored_text, ids=drain_ids,
                                             new_ids=[rec_id, iid])
                        apply_receiver_text(stored_text, targets)
                    if targets:
                        # A receiver-less queue's pending texts
                        # (53ca t3 #3) retire when this proven
                        # drain assigns the item's complete set.
                        unresolved_resolve(
                            [iid], snap_texts + stored_texts)
                    if not targets and (snap_texts or stored_texts):
                        # No record on this drain proves a receiver
                        # (53ca #1): keep its texts pending by
                        # delivery identity instead of letting the
                        # next start clear them from the segment.
                        unresolved.append({
                            "ids": {i for i in (rec_id,
                                                event.get("item_id"))
                                    if isinstance(i, str) and i},
                            "texts": list(dict.fromkeys(
                                snap_texts + stored_texts))})
                    if not snap_texts and not stored_texts:
                        verifiable = False  # drained steer, no text
                    # Re-resolve this drain against the COMPLETE
                    # queue set at transcript end (4370 t3 #4).
                    drain_sightings.append((
                        _explicit_iid, iid, tuple(snap_texts),
                        tuple(targets),
                        {i for i in (rec_id, iid, caus_id)
                         if isinstance(i, str) and i},
                        _snap_src0))
                    claim_parent_check([rec_id, iid], caus_id)
        elif ptype == "turn.input.user":
            # payload_type dispatches BEFORE any inner event kind
            # (53ca t3 #6): the session-carrier branches above are
            # gated on runtime.session, so this record's user prompt
            # is what counts — and an inner session kind on a
            # recognized user record is a contradictory shape that
            # proves nothing about re-entry safety.
            if kind in ("inbox_item_queued", "inbox_item_drained",
                        "started"):
                verifiable = False
            # An explicit user-input event opens a top-level turn; a
            # prompt that is not decodable text is a user instruction
            # whose restrictions are unknown (74cd turn 5). Replaying
            # the SAME start record (its top-level id was already
            # processed with a compatible prompt/run) opens nothing:
            # it never clears the segment a same-run steer has since
            # joined (7e30 t2 #2). The same ID with a CHANGED prompt
            # or run is contradictory evidence (7e30 t3 #4).
            # The nested event payload prompt is a supplied
            # prompt location too (4370 t5 #6): it joins the
            # disagreement check below, so a literal restriction
            # there can never hide behind a benign outer prompt
            # whatever (unknown or malformed) kind the event
            # claims.
            _ev_inner9 = event.get("payload")
            _pvals = ([payload.get("prompt")] if "prompt" in payload
                      else []) + ([event.get("prompt")]
                                  if "prompt" in event else []) \
                + ([_ev_inner9.get("prompt")]
                   if isinstance(_ev_inner9, dict)
                   and "prompt" in _ev_inner9 else []) \
                + ([payload.get("body")] if "body" in payload
                   else []) + ([event.get("body")]
                                  if "body" in event else []) \
                + ([_ev_inner9.get("body")]
                   if isinstance(_ev_inner9, dict)
                   and "body" in _ev_inner9 else [])
            # event.body is an instruction location too (4370
            # t6 #6): it joins the disagreement check below, so
            # a literal restriction there never hides behind a
            # benign outer prompt — whatever (unknown or
            # malformed) kind the inner event claims.
            _pstrs = {v for v in _pvals if isinstance(v, str) and v}
            # Both supplied fields weigh even when one is EMPTY
            # (4370 t2 #1): an empty string beside a different
            # text is the same disagreement as two texts.
            _pall = {v for v in _pvals if isinstance(v, str)}
            if len(_pstrs) > 1 or len(_pall) > 1 or (_pstrs and any(
                    not isinstance(v, str) and v is not None
                    for v in _pvals)):
                # The start's supported prompt locations disagree
                # (53ca #6): which text the user instructed is
                # unverifiable, so field precedence must not hide
                # a restriction in either location.
                verifiable = False
            prompt = payload.get("prompt")
            if not (isinstance(prompt, str) and prompt):
                prompt = event.get("prompt")
            if not (isinstance(prompt, str) and prompt) \
                    and isinstance(_ev_inner9, dict):
                prompt = _ev_inner9.get("prompt")
            # Every supplied alias counts (4370 t3 #5), in
            # either container; the scalar keeps the first for
            # the identity fallbacks below.
            _srcs = [s for s in dict.fromkeys(
                c.get("source_run_record_id")
                for c in (payload, event))
                if isinstance(s, str) and s]
            src_rec_id = _srcs[0] if _srcs else None
            replay = start_replay(rec_id, prompt, run_id, _srcs)
            if isinstance(prompt, str) and prompt:
                note_start_ids(rec_id, _srcs, prompt, run_id)
                # Persist the accepted owner on BOTH start
                # aliases when the start binds an intent by
                # causation identity (53ca t5 #2).
                note_causation(caus_id, [rec_id] + _srcs)
                _note_start_link(rec_id, _srcs, caus_id, run_id)
            if replay != "new":
                if replay == "conflict":
                    verifiable = False
                continue
            if isinstance(prompt, str) and prompt:
                # Register under the canonical start and ALL
                # supplied aliases (4370 t4 #5), as on the
                # session carrier: a source-only start's text
                # must resolve through its source ID alone.
                register([rec_id] + _srcs, [prompt])
                # Only instruction-bearing references bind a
                # pending acceptance (4370 t2 #2): the receiver
                # run id is where this start lands, never proof
                # of which accepted instruction it delivers.
                entries, matched_by_id = unbound_matches(
                    prompt, ids=[rec_id] + _srcs + [caus_id])
                if run_id and (run_id in started_runs
                               or run_id in confirmed_runs
                               or run_id == current_run):
                    # Delayed start for an already-established run
                    # (7e30 t4 #1): it opens nothing on this path
                    # either, exactly as on the started path. Only
                    # an entry this start NAMES by id binds; a
                    # text-only match may be a different pending
                    # intent sharing the prompt and stays pending.
                    if matched_by_id and len(entries) == 1:
                        unbound.remove(entries[0])
                        persist_start_owner(entries[0], rec_id, _srcs, run_id)  # canonical owner (53ca t6 #3)
                    # Record the first ACTUAL start even when a
                    # prior delivery only provisionally seated this
                    # run as current (7e30 t5 #1): its late first
                    # confirmation must then read as already-started
                    # and never reset a later run's segment.
                    started_runs.add(run_id)
                    started_identity.setdefault(run_id, (rec_id, prompt))
                    if run_id == current_run:
                        current_provisional = False
                        for e in entries:
                            for t in e["texts"]:
                                if t not in seg_prompts:
                                    seg_add(t)
                        add_instruction(prompt)
                        apply_run_texts(run_id)
                    elif not prompts or prompts[-1] != prompt:
                        prompts.append(prompt)
                else:
                    add_instruction(prompt, new_turn=True)
                    # A verified new top-level turn (4370 t3
                    # #2/#6): prior receivers are superseded,
                    # and this clearing start joins the
                    # complete parent grounding.
                    note_new_top_start(run_id)
                    latest_start_seq = cur_seq
                    claim_parent_check([rec_id] + _srcs, caus_id)
                    if len(entries) == 1:
                        texts = list(entries[0]["texts"])
                        # Provisional load only (7e30 t5 #2): a
                        # text-only match is no ownership, so the
                        # pending entry leaves only when an ID on
                        # this start names its intent.
                        if matched_by_id:
                            unbound.remove(entries[0])
                            persist_start_owner(entries[0], rec_id, _srcs, run_id)  # canonical owner (53ca t6 #3)
                        seg_load(texts if prompt in texts
                                 else [prompt] + texts)
                    elif entries:
                        # Ambiguous: keep every matching intent
                        # pending, union their blocks here (t2 #1).
                        for e in entries:
                            for t in e["texts"]:
                                if t not in seg_prompts:
                                    seg_add(t)
                    # This distinct start opened the active reply
                    # (7e30 t6 #1/#2): a later confirmation naming
                    # an earlier start record is delayed evidence,
                    # and a start that omits its run ID leaves the
                    # active run UNKNOWN — never the previous
                    # receiver, whose retained texts a stale
                    # current_run would then skip.
                    latest_start_rec = rec_id if isinstance(
                        rec_id, str) and rec_id else (
                        src_rec_id if isinstance(
                            src_rec_id, str) and src_rec_id
                        else f"\x00start:{cur_seq}")
                    if run_id:
                        started_runs.add(run_id)
                        started_identity.setdefault(run_id, (rec_id, prompt))
                        current_run = run_id
                        current_provisional = False
                        apply_run_texts(run_id)
                    else:
                        current_run = None
                        current_provisional = False
                pending_drain = False  # distinct turn (7e30 #3)
            else:
                verifiable = False
        elif ptype == "runtime.session" and kind == "started":
            if "kind" in payload and payload.get("kind") != "run":
                # The run/task discriminator is checked BEFORE
                # any user turn opens (53ca t5 #5): a task start
                # stays ignored even when it unexpectedly carries
                # a prompt — its text is a task instruction, never
                # a top-level user turn, and must not clear the
                # active reply. Its ids cache as non-user starts
                # exactly as a prompt-less task's do. Only the
                # RECOGNIZED non-user kind may be ignored (53ca
                # t6 #4): a present malformed/unknown discriminator
                # (null, false, {}, an unrecognized string) cannot
                # establish who issued the prompt, so the record
                # is indeterminate — never an unrestricted task.
                if payload.get("kind") != "task":
                    verifiable = False
                    continue
                if start_replay(
                        rec_id, None, run_id,
                        [c.get("source_run_record_id")
                         for c in (payload, event)]) \
                        == "conflict":
                    verifiable = False
                continue
            # Replaying the SAME start record opens nothing on this
            # path either (7e30 t2 #2): its top-level id — the start
            # identity also recorded in started_identity — was
            # already processed, so even with run_id absent it can
            # never clear the segment or switch the active reply.
            # The same ID with a CHANGED prompt or run is
            # contradictory evidence (7e30 t3 #4).
            _ev_inner9 = event.get("payload")
            _pvals = ([event.get("prompt")] if "prompt" in event
                      else []) + ([payload.get("prompt")]
                                  if "prompt" in payload else []) \
                + ([_ev_inner9.get("prompt")]
                   if isinstance(_ev_inner9, dict)
                   and "prompt" in _ev_inner9 else []) \
                + ([event.get("body")] if "body" in event
                   else []) + ([payload.get("body")]
                                  if "body" in payload else []) \
                + ([_ev_inner9.get("body")]
                   if isinstance(_ev_inner9, dict)
                   and "body" in _ev_inner9 else [])
            # event.body joins the same check (4370 t6 #6),
            # as on the turn.input.user carrier.
            _pstrs = {v for v in _pvals if isinstance(v, str) and v}
            # Both supplied fields weigh even when one is EMPTY
            # (4370 t2 #1): selecting the empty event field must
            # never dispatch past a restriction in the other.
            _pall = {v for v in _pvals if isinstance(v, str)}
            if len(_pstrs) > 1 or len(_pall) > 1 or (_pstrs and any(
                    not isinstance(v, str) and v is not None
                    for v in _pvals)):
                # Conflicting prompt locations on one start (53ca
                # #6), as on the turn.input.user path.
                verifiable = False
            prompt = event["prompt"] if "prompt" in event else payload.get(
                "prompt")
            if not (isinstance(prompt, str) and prompt) \
                    and isinstance(_ev_inner9, dict) \
                    and ("prompt" in event or "prompt" in payload
                         or "prompt" in _ev_inner9):
                # Only when some prompt field was supplied at
                # all: the nested location (4370 t5 #6) then
                # decides like the others, and the prompt-less
                # task/run dispatch below is untouched.
                prompt = _ev_inner9.get("prompt")
            # The event-carried alias counts exactly like the
            # payload-carried one (4370 t3 #5): this path used
            # to read only the payload location.
            _srcs = [s for s in dict.fromkeys(
                c.get("source_run_record_id")
                for c in (payload, event))
                if isinstance(s, str) and s]
            src_rec_id = _srcs[0] if _srcs else None
            replay = start_replay(rec_id, prompt, run_id, _srcs)
            if isinstance(prompt, str) and prompt:
                note_start_ids(rec_id, _srcs, prompt, run_id)
                # Persist the accepted owner on BOTH start
                # aliases when the start binds an intent by
                # causation identity (53ca t5 #2): a later
                # confirmation naming either alias beside a
                # different intent then reads as the conflict
                # it is, before it retires any pending entry.
                note_causation(caus_id, [rec_id] + _srcs)
                _note_start_link(rec_id, _srcs, caus_id, run_id)
            if isinstance(prompt, str) and not prompt:
                # A drain-backed EMPTY start keeps its explicit
                # causal parent too (4370 #5): the parent is
                # recorded on both aliases here — before the
                # replay skip below, so compatible replays retain
                # it as well — instead of being dropped inside
                # the nonempty-prompt branch above.
                note_causation(caus_id, [rec_id] + _srcs)
                _note_start_link(rec_id, _srcs, caus_id, run_id)
            if replay != "new":
                if replay == "conflict":
                    verifiable = False
                continue
            if isinstance(prompt, str) and prompt:
                register([rec_id] + _srcs, [prompt])
                # Instruction-bearing references only (4370
                # t2 #2, as on the tiu path): run_id excluded.
                entries, matched_by_id = unbound_matches(
                    prompt, ids=[rec_id] + _srcs + [caus_id])
                if run_id and (run_id in started_runs
                               or run_id == current_run):
                    # Replay/re-log of an already-started run (its
                    # identity is in started_identity): never a new
                    # top-level turn and never a switch of the active
                    # reply (7e30 #1) — a child drain or a delayed
                    # delivery may have intervened without opening a
                    # turn. Its accepted blocks bind to that run; only
                    # the active run's texts touch the segment. Only
                    # an entry this start NAMES by id binds here: a
                    # text-only match may be a DIFFERENT pending
                    # intent sharing the prompt, and this delayed
                    # start — which opens nothing — must never
                    # consume it (t2 #1, t3 #1).
                    if matched_by_id and len(entries) == 1:
                        unbound.remove(entries[0])
                        persist_start_owner(entries[0], rec_id, _srcs, run_id)  # canonical owner (53ca t6 #3)
                    # First ACTUAL start, provisionally-current run
                    # included (7e30 t5 #1, as on the tiu path).
                    started_runs.add(run_id)
                    started_identity.setdefault(run_id, (rec_id, prompt))
                    if run_id == current_run:
                        current_provisional = False
                        for e in entries:
                            for t in e["texts"]:
                                if t not in seg_prompts:
                                    seg_add(t)
                        add_instruction(prompt)
                        apply_run_texts(run_id)
                    elif not prompts or prompts[-1] != prompt:
                        prompts.append(prompt)
                else:
                    # A verified new top-level turn. When the prompt
                    # belongs to exactly one pending accepted intent,
                    # ALL of that intent's blocks form the segment —
                    # a partial start carrying only the first block
                    # must not discard the rest (7e30 #2). When
                    # several pending intents share the text, the
                    # start cannot distinguish them: keep them all
                    # pending and union their blocks here (t2 #1).
                    add_instruction(prompt, new_turn=True)
                    # A verified new top-level turn (4370 t3
                    # #2/#6): prior receivers are superseded,
                    # and this clearing start joins the
                    # complete parent grounding.
                    note_new_top_start(run_id)
                    latest_start_seq = cur_seq
                    claim_parent_check([rec_id] + _srcs, caus_id)
                    if len(entries) == 1:
                        texts = list(entries[0]["texts"])
                        # Provisional load only (7e30 t5 #2): the
                        # pending entry leaves only when an ID on
                        # this start names its intent as owner.
                        if matched_by_id:
                            unbound.remove(entries[0])
                            persist_start_owner(entries[0], rec_id, _srcs, run_id)  # canonical owner (53ca t6 #3)
                        seg_load(texts if prompt in texts
                                 else [prompt] + texts)
                    elif entries:
                        for e in entries:
                            for t in e["texts"]:
                                if t not in seg_prompts:
                                    seg_add(t)
                    # Distinct start, as on the tiu path (7e30
                    # t6 #1/#2): it supersedes earlier start
                    # records, and an omitted run ID leaves the
                    # active run unknown.
                    latest_start_rec = rec_id if isinstance(
                        rec_id, str) and rec_id else (
                        src_rec_id if isinstance(
                            src_rec_id, str) and src_rec_id
                        else f"\x00start:{cur_seq}")
                    if run_id:
                        started_runs.add(run_id)
                        started_identity.setdefault(run_id, (rec_id, prompt))
                        current_run = run_id
                        current_provisional = False
                        apply_run_texts(run_id)
                    else:
                        current_run = None
                        current_provisional = False
                pending_drain = False
            elif "prompt" in event or "prompt" in payload:
                # Empty prompt: decoded only when a decoded drain
                # backs THIS run (74cd turn 5); unmatched empty
                # starts stay conservative. Non-text prompts are
                # undecodable user deliveries. The run-id-less
                # pending-drain fallback requires run_id to be
                # ABSENT: a present-but-invalid run_id names a
                # receiver the gate cannot identify and must not
                # consume an earlier drain's credit (7e30 #3).
                if prompt == "" and ((run_id and run_id in drained_runs)
                                      or (not run_id_present
                                          and pending_drain)):
                    # A drain-backed start that TAKES ownership of
                    # the reply must move the canonical start
                    # identity with it (53ca t3 #1): leaving
                    # latest_start_rec on the previous run's start
                    # let its delayed confirmation reclaim the
                    # reply and read the new owner's deliveries as
                    # historical.
                    _ecanon = resolve_start_ref(rec_id) \
                        or next((r for r in (
                            resolve_start_ref(s) for s in _srcs)
                            if r), None) or (
                        rec_id if isinstance(rec_id, str) and rec_id
                        else (src_rec_id if isinstance(
                            src_rec_id, str) and src_rec_id
                            else f"\x00empty:{cur_seq}"))
                    # Register BOTH aliases of a verified empty
                    # start (53ca t4 #1), as note_start_ids does
                    # for prompt-carrying starts: a later row
                    # reusing either ID replay-resolves to this
                    # one start instead of opening a second turn.
                    for _aid in [rec_id] + _srcs:
                        if isinstance(_aid, str) and _aid:
                            start_alias.setdefault(_aid, _ecanon)
                    note_causation(caus_id, [_ecanon])  # canon (4370 #5)
                    # Persist the PROVEN owner in the canonical
                    # record (53ca t4 #2): start_replay inserted
                    # this start with an unknown run, and a
                    # setdefault would preserve that unknown —
                    # letting a later confirmation bind the start
                    # to a contradicting run. Explicit and
                    # drain-inferred owners get the same check.
                    _erun = run_id or pending_drain_receiver
                    if _erun:
                        _eprev = start_records.get(_ecanon)
                        if _eprev is None:
                            start_records[_ecanon] = (prompt, _erun)
                        elif _eprev[1] and _eprev[1] != _erun:
                            verifiable = False
                        elif not _eprev[1]:
                            start_records[_ecanon] = (
                                _eprev[0], _erun)
                        # The intent-to-receiver binding is
                        # recorded the moment the receiver is
                        # proven — drain-INFERRED included
                        # (4370 t6 #5): it binds identically on
                        # first sight, never only when an
                        # identical replay re-supplies the run.
                        _note_start_link(
                            rec_id, _srcs, caus_id, _erun)
                    if run_id:
                        started_runs.add(run_id)
                        started_identity.setdefault(run_id, (rec_id, prompt))
                        if run_id in drained_user_runs \
                                or current_run is None \
                                or run_id == current_run:
                            # Taking ownership is a verified new
                            # top-level start (4370 t4 #2): prior
                            # receivers are superseded exactly as
                            # on a prompt-carrying start.
                            note_new_top_start(run_id)
                            latest_start_seq = cur_seq
                            # An ownership-taking empty start
                            # joins the final parent grounding
                            # under its canonical identity (4370
                            # t6 #2), exactly as a prompt-carrying
                            # start does: a missing or cyclic
                            # parent claims no reply.
                            claim_parent_check(
                                [_ecanon, rec_id] + _srcs, caus_id)
                            current_run = run_id
                            current_provisional = False
                            latest_start_rec = _ecanon
                            apply_run_texts(run_id)
                    elif pending_drain_receiver:
                        # The pending drain itself proved its
                        # receiver (53ca #5): run the SAME
                        # ownership + start-history transition as
                        # the explicit run_id form above (53ca
                        # t2 #3) — merely popping the receiver's
                        # texts let its own later start clear them
                        # from the segment as a "new" turn.
                        _recv = pending_drain_receiver
                        started_runs.add(_recv)
                        started_identity.setdefault(_recv, (rec_id, prompt))
                        if _recv in drained_user_runs \
                                or current_run is None \
                                or _recv == current_run:
                            note_new_top_start(_recv)  # (4370 t4 #2)
                            latest_start_seq = cur_seq
                            # Inferred-receiver ownership joins
                            # parent grounding too (4370 t6 #2).
                            claim_parent_check(
                                [_ecanon, rec_id] + _srcs, caus_id)
                            current_run = _recv
                            current_provisional = False
                            latest_start_rec = _ecanon
                            apply_run_texts(_recv)
                        else:
                            inspect_run_texts(_recv)
                    else:
                        # Receiver unproven: no single run's texts
                        # can be credited, so every retained text
                        # joins the segment check WITHOUT leaving
                        # its run (53ca #5, t2 #3): an intervening
                        # turn may clear the segment copy, but the
                        # retained original still applies at its
                        # receiver's own start.
                        for _r in list(run_texts):
                            inspect_run_texts(_r)
                    # Drain credit is spent by the ONE empty start
                    # it explains (53ca t4 #1): a distinct late
                    # empty row for the same run, with no new
                    # drain, is backed by nothing and can never
                    # reseat that run over a newer start. A fresh
                    # drain re-credits the run for its own start.
                    if _erun:
                        drained_runs.discard(_erun)
                        drained_user_runs.discard(_erun)
                    pending_drain = False
                    pending_drain_receiver = None
                else:
                    verifiable = False
            elif payload.get("kind") == "run":
                # A runtime.session RUN start with no prompt field
                # anywhere is a run boundary whose instruction is
                # unverifiable (7e30 #4). Ordinary TASK starts
                # legitimately omit the prompt and stay ignored.
                verifiable = False

# Second phase (53ca t6 #1): the owner window has closed, so
# revalidate every provisional retirement claim against the
# complete ownership evidence. A claim whose ids now name two
# accepted owners — or an id two records claimed — was never a
# valid retirement, whatever order the records arrived in.
# Claims sharing a delivery identity reconcile TOGETHER (53ca
# t7 #1): two materializations each consistent alone can claim
# one ownerless queue for incompatible intents. And a claim
# resting on an explicit causation link whose target never
# resolved to any record stays pending at this boundary —
# reaching the end of the log is not ownership evidence.
propagate_causation(list(pending_causation) + list(owner_dep_edges))
# Record KIND is part of identity (4370 t6 #4): a start
# reference resolving to a known queue or drain record never
# established a start, whichever record arrived first.
if start_ref_ids & queue_drain_ids:
    verifiable = False
# A materialization no record EVER matched is an unmatched
# user delivery (4370 t6 #9) — decided now, against the
# complete decoded set, not at its first sighting.
for _um in unmatched_mats:
    if not any(decoded_ids.get(_i) for _i in expand_ids(sorted(_um))):
        verifiable = False
        break
# Reconcile drain snapshot sources against queue sources by item
# (4370 t2 #6): the in-stream comparison only saw whichever record
# arrived first, so a later queue contradicting an earlier drain
# (or two drains disagreeing) is decided here, order-free.
for _iid, _dsrcs in drain_sources.items():
    _q = queued_items.get(_iid)
    if len(_dsrcs) > 1 or _iid in queued_conflicts or (
            _q is not None and _q[0] is not None
            and _q[0] not in _dsrcs):
        verifiable = False
        break
# Recheck ID-less NON-user drains against the complete queue
# set (4370 t5 #5), symmetric with the user-drain pass below:
# a queue of a different source carrying the same text is a
# disputed attribution in either arrival order.
for _nu_ts, _nu_src in nonuser_drain_sightings:
    _nu_srcs2 = set()
    _nu_items = set()
    _nu_poison = False
    for _cand in _nu_ts:
        for (_s2, _qi2, _sq2) in queued_by_text.get(_cand, ()):
            _nu_srcs2.add(_s2)
            if _qi2 is not None:
                # Distinct candidate ITEMS count, not only
                # sources (4370 t6 #8), as in the user-drain
                # pass below: agreement on the source does
                # not identify which item drained.
                _nu_items.add(_qi2)
                if _qi2 in queued_conflicts:
                    _nu_poison = True
    if _nu_poison or len(_nu_items) > 1 \
            or (_nu_srcs2 and _nu_src not in _nu_srcs2) \
            or len(_nu_srcs2) > 1:
        verifiable = False
        break
# Re-resolve every user drain against the COMPLETE queue set
# (4370 t3 #4): stored texts of a queue that arrived only after
# its drain still belong to the drain's receiver, and an
# ID-less drain's text recovery is rechecked against late
# queues — a conflicting source poisons it whenever it arrived.
for _dxit, _dit, _dsnap_ts, _dtgts, _dids, _dsrc0 in drain_sightings:
    _dstored = []
    if _dxit:
        _dq = queued_items.get(_dit)
        if _dq is not None and _dq[0] == "user_steer":
            _dstored = list(_dq[1])
        elif _dq is not None and _dq[0] is not None:
            verifiable = False
            break
    else:
        _ditems = set()
        _dsrcs2 = set()
        _dpoison = False
        for _cand in _dsnap_ts:
            for (_s2, _qi2, _sq2) in queued_by_text.get(_cand, ()):
                _dsrcs2.add(_s2)
                if _qi2 is not None:
                    _ditems.add(_qi2)
                    if _qi2 in queued_conflicts:
                        _dpoison = True
        if _dpoison or len(_ditems) > 1 or len(_dsrcs2) > 1 or (
                # Even ONE recovered queue source is compared
                # directly with the drain's explicit snapshot
                # source (4370 t4 #7): a single conflicting
                # candidate is still a disputed attribution.
                _dsrc0 and _dsrcs2 and _dsrc0 not in _dsrcs2):
            verifiable = False
            break
        if len(_ditems) == 1:
            _dq = queued_items.get(next(iter(_ditems)))
            if _dq is not None and _dq[0] == "user_steer":
                _dstored = list(_dq[1])
    for _t in _dstored:
        if _t in _dsnap_ts:
            continue
        if _dtgts:
            apply_receiver_text(_t, list(_dtgts))
        else:
            unresolved.append({"ids": set(_dids), "texts": [_t]})
# Re-resolve every materialization's TEXTS against the
# completed alias map (4370 t5 #3): a start alias established
# only by a later compatible replay retroactively identifies
# the texts a delivery through that alias carried to its
# receiver — aliases normalize before derivation, so both
# arrival orders land the same texts on the same run.
for (_msids, _msrec, _mskind, _msrun, _msdel) in mat_sightings:
    _mtexts = []
    for _mid9 in sorted(expand_ids(sorted(_msids))):
        for _t in decoded_ids.get(_mid9, ()):
            if _t not in _mtexts:
                _mtexts.append(_t)
    for _e9 in unbound:
        if _e9["ids"] & expand_ids(sorted(_msids)):
            for _t in _e9["texts"]:
                if _t not in _mtexts:
                    _mtexts.append(_t)
    for _t in _mtexts:
        # Land the text WITHOUT seating a new current run at
        # transcript end: apply_receiver_text would seat the
        # receiver provisionally when current is unknown,
        # hiding its retained exact texts from the final
        # ownership check (7e30 t6 #2).
        if _t not in prompts:
            prompts.append(_t)
        if _msrun == current_run:
            if _t not in seg_prompts:
                seg_add(_t)
        elif _msrun not in started_runs \
                and _t not in run_texts.get(_msrun, []):
            run_texts.setdefault(_msrun, []).append(_t)
# Reconcile pending accepted entries against the COMPLETED
# causal graph (4370 t6 #9): an entry created before an
# intermediate record resolved its owner carries an id
# snapshot no later delivery can hit in-stream. Delivered
# state is a function of the record SET, so retirement is
# decided here by final owner identity and proven carried
# text — full-carriage receivers (materializations and
# prompt-carrying starts) exactly as in the late-acceptance
# reconciliation, queues/drains per carried block.
for _e9 in list(unbound):
    _o9 = _e9.get("owner")
    if _o9 is None:
        continue
    def _ematch(_ids9, _e9=_e9, _o9=_o9):
        return any(
            _i9 in _e9["ids"] or accepted_owner.get(_i9) == _o9
            for _i9 in expand_ids(sorted(_ids9)))
    _full9 = {_r9 for (_si9, _sr9, _sk9, _r9, _sd9)
              in mat_sightings if _ematch(_si9)} | {
        _r9 for (_bi9, _r9, _bk9) in receiver_bindings
        if _bk9 == "start" and _ematch(_bi9) and not any(
            resolve_start_ref(_i9) is not None
            and start_records.get(
                resolve_start_ref(_i9), (None,))[0] == ""
            for _i9 in _bi9)}
    _carr9 = {}
    for (_xi9, _it9, _st9, _tg9, _di9, _ds9) in drain_sightings:
        if _tg9 and _ematch(_di9):
            _carr9.setdefault(_tg9[0], set()).update(_st9)
    for (_qi9, _qt9, _qr9) in queue_carriage:
        if _ematch(_qi9):
            _carr9.setdefault(_qr9, set()).update(_qt9)
    _allr9 = _full9 | set(_carr9)
    if len(_allr9) != 1:
        continue
    _r9 = next(iter(_allr9))
    _del9 = list(_e9["texts"]) if _r9 in _full9 else [
        _t9 for _t9 in _e9["texts"] if _t9 in _carr9.get(_r9, ())]
    for _t9 in _del9:
        _e9["texts"].remove(_t9)
    if not _e9["texts"]:
        unbound.remove(_e9)
# Receiver-less queue/drain texts retire by the same completed
# identity (4370 t6 #9): a delivery that arrived BEFORE the
# queue it assigns could not resolve the orphan in-stream.
for _u9 in list(unresolved):
    _uids9 = expand_ids(sorted(_u9["ids"]))
    _uown9 = {accepted_owner[_i9] for _i9 in _uids9
              if _i9 in accepted_owner}
    def _umatch(_ids9, _uids9=_uids9, _uown9=_uown9):
        _x9 = expand_ids(sorted(_ids9))
        return bool(_x9 & _uids9) or (
            len(_uown9) == 1 and any(
                accepted_owner.get(_i9) in _uown9 for _i9 in _x9))
    for (_si9, _sr9, _sk9, _r9, _sd9) in mat_sightings:
        if _umatch(_si9):
            _at9 = {_t9 for _i9 in expand_ids(sorted(_si9))
                    for _t9 in decoded_ids.get(_i9, ())}
            if all(_t9 in _at9 for _t9 in _u9["texts"]):
                unresolved.remove(_u9)
                break
    else:
        for (_xi9, _it9, _st9, _tg9, _di9, _ds9) \
                in drain_sightings:
            if _tg9 and _umatch(_di9):
                _at9 = set(_st9) | {
                    _t9 for _i9 in expand_ids(sorted(_di9))
                    for _t9 in decoded_ids.get(_i9, ())}
                if all(_t9 in _at9 for _t9 in _u9["texts"]):
                    unresolved.remove(_u9)
                    break
# Revalidate materialization receivers against COMPLETE owner
# evidence (4370 #1/#3): two sightings that named the same
# accepted record differently (or replayed one record) keep one
# receiver, even when the unifying owner arrived after both.
# Start bindings and ownerless delivery identities reconcile in
# the same pass (4370 t3 #3): one instruction, one receiver,
# whichever record type established the binding.
_all_bindings = [(_sids, _srec, _srun, _sdel, _skind)
                 for (_sids, _srec, _skind, _srun, _sdel)
                 in mat_sightings]
_all_bindings += [(_bids, None, _brun, set(_bids), _bkind)
                  for (_bids, _brun, _bkind) in receiver_bindings]
# Proven DRAIN receivers reconcile in the same pass (4370
# t4 #3): a drain the gate trusted to deliver an instruction
# to A contradicts a confirmation assigning it to C. Queue
# and drain receivers are DELIVERY bindings (4370 t5 #4),
# not turn starts: they reconcile against ACTIVE deliveries
# as well as top-level confirmations — labeling them "start"
# exempted exactly the reassignments they must catch.
_all_bindings += [(_dids9, None, _dtg9[0], set(_dids9), "drain")
                  for (_dx9, _di9, _dts9, _dtg9, _dids9, _dsr9)
                  in drain_sightings if _dtg9]
def _del_key(_d):
    # Receiver keys derive from the canonical delivery
    # identity (4370 t4 #4): equivalent references — a start's
    # session/source aliases, a queue's record/item ids —
    # resolve to one key, never the raw reference spelling.
    _reps = {_del_find(_i) for _i in expand_ids([_d])}
    _canon9 = resolve_start_ref(_d)
    if _canon9:
        _reps.add(_canon9)
    return "del:" + min(_reps)
def _binding_keys(_sids, _srec, _sdel):
    _so, _sc = owners_for(sorted(_sids))
    if _sc or len(_so) > 1:
        return None
    _keys = ["rec:" + _srec] if _srec else []
    if len(_so) == 1:
        # Across outcome kinds (4370 t2 #3), as at first sight.
        _keys.append("owner:" + next(iter(_so)))
    return _keys + [_del_key(_d) for _d in sorted(_sdel)]
# Materializations reconcile among themselves across kinds.
# Queue and drain receivers are DELIVERY bindings (4370
# t5 #4): each reconciles against every materialization —
# but never against EACH OTHER, because a queue's named run
# is the run it queued on, while its drain target is the
# (possibly new) run the drain delivers into. START bindings
# are turn ownership, so they reconcile only against
# top-level confirmations (and each other, drains included
# as before) — an active delivery of a start-bound intent to
# another run is a delivery, not a second turn claiming that
# instruction (53ca t7 #2b).
for _sel in (lambda k: k in (
                 "active_run_delivery", "top_level_turn_started",
                 "queue"),
             lambda k: k in (
                 "active_run_delivery", "top_level_turn_started",
                 "drain"),
             lambda k: k in ("start", "top_level_turn_started",
                             "drain")):
    _final_mat_runs = {}
    for _sids, _srec, _srun, _sdel, _skind in _all_bindings:
        if not _sel(_skind):
            continue
        _skeys = _binding_keys(_sids, _srec, _sdel)
        if _skeys is None or any(
                _final_mat_runs.get(k) not in (None, _srun)
                for k in _skeys):
            verifiable = False
            break
        for k in _skeys:
            _final_mat_runs.setdefault(k, _srun)
    if not verifiable:
        break
# Revalidate drain consumptions by the IDENTITY actually consumed
# (53ca t8 #2): owner evidence arriving after the drain can prove
# the drain carried a different instruction than the entry it
# retired (matched only through a receiver ID collision).
for _core, _cons in drain_retirements:
    _ro, _rc = owners_for(
        [i for i in _core if isinstance(i, str) and i])
    # A drain retirement needs a PROVEN owner (4370 #2): an
    # empty owner set proves nothing about which accepted
    # instruction the drain delivered, so it never validates a
    # consumption — receiver identity alone cannot fill it in.
    if _rc or not _ro or _cons.get("owner") not in _ro:
        verifiable = False
        break
# Resolve every top-level confirmation's run against ALL start
# evidence for that run (53ca t8 #3): a start re-logged or first
# caus-linked only after the confirmation still decides it.
for _crun, _cids in confirmation_checks:
    _all = set(_cids)
    _cest = started_identity.get(_crun, (None,))[0]
    if _cest:
        _all.add(_cest)
    _all.update(_k for _k, _v in start_records.items()
                if _v[1] == _crun)
    _co2, _cc2 = owners_for(sorted(_all))
    if len(_co2) > 1 or _cc2:
        verifiable = False
        break
_merged = []
for _claim in provisional_claims:
    _cur = expand_ids(sorted(_claim))
    _rest = []
    for _m in _merged:
        if _m & _cur:
            _cur |= _m
        else:
            _rest.append(_m)
    _rest.append(_cur)
    _merged = _rest
_rev_caus = {}
for _ca, _deps in pending_causation.items():
    for _dep in _deps:
        _rev_caus.setdefault(_dep, set()).add(_ca)
# Forward delivery references are grounding parents too (4370
# t3 #1): a materialization that named a queue as its delivery
# depends on that queue, so a cycle closing through the queue's
# own causal parent is walked whichever record arrived first.
_rev_owner = {}
for _src, _deps in owner_dep_edges.items():
    for _dep in _deps:
        _rev_owner.setdefault(_dep, set()).add(_src)
_known_ids = seen_ids | set(decoded_ids) | set(start_records) \
    | set(start_alias) | set(queued_items)
for _claim in _merged:
    _co, _cc = owners_for(sorted(_claim))
    if len(_co) > 1 or _cc:
        verifiable = False
        break
    # A link is GROUNDED only by reaching a verified owner or a
    # real record with no further link (53ca t8 #5): causation
    # must be ACYCLIC — a cycle revisits known IDs forever and
    # supplies no owner, so it stays indeterminate, never proof.
    _memo = {}
    def _grounded(_node, _stack):
        # The COMPLETE canonical parent graph is walked,
        # independently of owner propagation (4370 #4): an owned
        # node (or an owned parent) never short-circuits the
        # walk, because an owner label can propagate around a
        # cycle. A cycle anywhere upstream, or a parent no
        # record ever supplied, is indeterminate.
        if _node in _memo:
            return _memo[_node]
        _xnode = expand_ids([_node])
        if _xnode & malformed_caus_ids:
            # Indeterminate-and-present causal parent (4370
            # t5 #7): the record supplied a parent no walk
            # can read, so it is never a grounded leaf.
            _memo[_node] = False
            return False
        if _xnode & _stack:
            return False  # cycle: no grounding at the end of it
        _causes = set()
        for _xd in _xnode:
            _causes.update(_rev_caus.get(_xd, ()))
            # Owner-dependency parents join the walk only when
            # some record actually supplied them (4370 t3 #1):
            # a dummy delivery id no record carries is not a
            # parent, but a resolved queue closing a cycle is.
            _causes.update(
                _p for _p in _rev_owner.get(_xd, ())
                if expand_ids([_p]) & _known_ids)
        if not _causes:
            _memo[_node] = True
            return True
        _stack.update(_xnode)
        _ok = True
        for _ca in _causes:
            _xca = expand_ids([_ca])
            if not (_xca & _known_ids):
                _ok = False
                break
            if not _grounded(_ca, _stack):
                _ok = False
                break
        _stack.difference_update(_xnode)
        _memo[_node] = _ok
        return _ok
    if not all(_grounded(_dep, set()) for _dep in _claim):
        verifiable = False
        break

# Reply-safety is never guessed: without verifiable user instructions
# the sweep cannot prove re-entry would not override the user.
if not verifiable or not prompts:
    print("unverifiable" if not verifiable else "no-prompt")
    sys.exit(0)
if any(STICKY.search(p) for p in prompts):
    print("restricted")
    sys.exit(0)
# An accepted exact demand whose receiving turn was never established
# could still belong to the current reply: stay silent (7e30 #2).
if any(EXACT.search(t) for entry in unbound for t in entry["texts"]):
    print("restricted")
    sys.exit(0)
# A receiver-less drain's exact demand was never assigned to a run
# by any record (53ca #1): it could belong to the current reply.
if any(EXACT.search(t) for entry in unresolved for t in entry["texts"]):
    print("restricted")
    sys.exit(0)
# Ownership must be PROVEN (7e30 t8 #1): while the active reply's
# run is unidentified, or seated only provisionally as a delivery
# receiver, an exact demand retained under any OTHER run could
# still own this reply — the start that omitted its run ID may
# be that receiver's. Stay silent until a replay or confirmation
# proves which run owns the start.
if current_run is None or current_provisional:
    if any(EXACT.search(t) for r, ts in run_texts.items()
           if r != current_run for t in ts):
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
