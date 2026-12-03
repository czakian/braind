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
#      executionNum === number 0, fullyIdle === boolean true, and
#      error === "" on the decoded JSON (shell capture strips
#      trailing newlines; extracted strings are carried losslessly,
#      so a newline-only error or a newline-suffixed transcriptPath
#      is never read as its stripped twin). Every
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
#      Consumed-field TYPES are strict in the same raw pass (an
#      object-valued error or numeric cwd silently coerced to empty
#      once authorized a continue) and nonstandard constants
#      (NaN/Infinity) are rejected as non-JSON.
#   2. Restriction gate — lastUserInput must be present and must not
#      forbid tools/writes (contracted "Don't write...", "Do not make
#      any tool calls", "Do not use any more tools", bare "Respond
#      without tools." included), ask
#      read-only, or demand an exact/structured/single-word reply
#      (muse RESTRICTED set, plus the item-22 K2 "Reply with
#      only..." and plain/qualified "Return (valid) JSON." forms,
#      format labels ("Output format: JSON."), result-as-format
#      ("Return the result as JSON." — media types included,
#      structured suffixes like application/problem+json too, in
#      any phrasing register), any explicit media type assigned
#      to the response or the output format in either word order
#      ("The response must be application/json.", "Use
#      application/json as the output format."), with or without
#      "in" ("The response must be in application/json."), and make-phrased
#      write prohibitions ("Do not make any writes."), and their
#      plain-register twins ("Do not run any tools.", "Reply as
#      text/plain.", "The response must be JSON." — 7778 F6) —
#      matched
#      on the VISIBLE inline text (hidden element content
#      omitted: it is not rendered and can never split a visible
#      restriction; visibility reads complete attribute names
#      with character references decoded first ("display:
#      n&#111;ne" hides like "display: none" — 7778 F7),
#      so data-* neither hides nor masks the hiding style)
#      AND the original typography-normalized
#      text, so emphasis or a code span around the same wording
#      restricts identically while visible-text derivation (only
#      real tag tokens vanish, never literal comparisons) can
#      never erase a restriction the original already carried).
#      lastUserInput ALONE
#      never governs: a hook userMessage injection replaces it while
#      the transcript keeps the original request (item-22 hooks-A),
#      and a resumed/benign follow-up reports only the latest turn.
#      So the gate corroborates against the transcript's USER_EXPLICIT
#      turns (parsed structurally, USER_REQUEST unwrapped): ANY
#      explicit restricted turn is sticky, a partially classified
#      user record (source/type missing or contradictory, or an
#      envelope on an unclassified record) is indeterminate and
#      can never erase that stickiness (7778 t5 F4), and the LAST explicit turn
#      must equal lastUserInput EXACTLY after unwrapping (indentation
#      is evidence: a stripped comparison let an indented code
#      example corroborate a plain declaration — 7778 F2) —
#      otherwise the governing contract cannot be established and
#      the hook allows. Flag-driven
#      structured runs (output/input-format json|stream-json,
#      json-schema — agy 1.5.18 accepts single- AND double-dash,
#      separate and equals forms; the flag NAME is split at the
#      first "=" so a multiline schema value in one argv element
#      still registers) carry no payload signal, so the gate
#      inspects the real agy ancestor's argv via /proc: structured
#      flags, or no agy ancestor (indeterminate), are allows. There is
#      deliberately NO env argv seam: an inherited BRAIND_AGY_CMDLINE
#      once let text-mode text authorize a structured run. An errored
#      session is an allow too.
#   3. Scope + destination gate — continue only for braind work with a
#      CONFIRMED write destination (the shell cannot ask the daemon
#      for the session write target, and the model must never discover
#      or choose one — shipped-hook positives once wrote into
#      unrelated brains that way). Scope: cwd/workspacePath under a
#      .braind/brain.toml (≤9 ancestors), or an actual brains
#      call_mcp_tool in a MODEL/PLANNER_RESPONSE tool_calls array
#      (mentions, other servers, non-model call-shaped records, and
#      malformed lines never count). The marker is scope/conflict
#      ONLY (its value parsed exactly as the daemon does — TOML,
#      top-level brain= over legacy name= with plan--x→plan/x,
#      BrainName grammar; a marker whose value cannot be established
#      at all — no tomllib, unreadable file — is unknown, not
#      nameless, and distinct markers that cannot be compared allow)
#      and never itself a destination: the named-
#      marker I4 session had no confirmed target. Destination: an
#      ACKNOWLEDGED, still-applicable attach write binding (the
#      MODEL/GENERIC result record carries the daemon's
#      attachment_json as the result body's ONE top-level JSON
#      value — only the observed Agy metadata lines ("Created
#      At:"/"Completed At:" + ISO timestamp, complete lines) may
#      precede it and only whitespace may follow, parsed whole in
#      any member order; other prose before the body, nested or
#      trailing data, a duplicate top-level member, or a write no
#      returned attachment covers (exact, or a prefix covering
#      itself/nested names — the daemon's covers()) never confirms;
#      an agent-registering attach
#      adds an agent member; a failed or
#      unacked request, a one-off learn brain:, an unparsable ack,
#      a later detach/supersede, or a confirmed delete of the
#      bound brain makes it unprovable; parallel READ batches
#      move nothing), attributed to the CURRENT MCP transport —
#      a resumed conversation/new bridge keeps the transcript but
#      starts with no write target and leaves no transport marker,
#      so binding state resets at each explicit user turn and
#      only a governing-turn ack counts; supersession is
#      monotonic in step_index with COMPLETE coverage — indices
#      must run 0,1,2,... without a gap, so a moved or replayed
#      older ack pair, or an omitted detach pair, can never
#      revive its destination (7778 F1, t2 F1); completeness at
#      the END is sequence evidence in the hook's claims ledger
#      (7778 t5 F1, t6 F1/F5): before any verdict, every Stop
#      atomically claims (conversation, SHA-256 of the transcript
#      bytes it read once) in stop-claims.jsonl under an exclusive
#      lock — receipt or not, a transcript is consumed at most
#      once, so already-claimed coverage has not advanced to this
#      Stop and concurrent Stops serialize to one winner —
#      duplicate-prompt absence in the supplied records detects
#      no omitted tail. A
#      governing-turn request/receipt contradiction (an attach
#      receipt disagreeing with its explicit request, a detach
#      receipt still listing a spec the request removed — the
#      daemon removes it before replying — or naming any write
#      target the daemon's retain-or-clear rule could not produce
#      from the turn's established state: detach never ASSIGNS a
#      target, 7778 t6 F3) is indeterminate to
#      the final decision, never an absent candidate a
#      declaration can win by default (7778 t5 F2/F3) — or a narrow explicit
#      user authorization (a documented "Write target: <brain>"
#      declaration as its own line/sentence in the GOVERNING
#      USER_EXPLICIT turn — one complete unquoted declaration:
#      quote/code context is preserved before sentence splitting
#      (fences and inline code close only on a delimiter of the
#      opening character and length — tilde fences, longer fences
#      around shorter examples, multi-backtick spans; a fence
#      indented four or more columns is indented code, not a
#      fence; structural whitespace is space/tab only (a U+00A0
#      tail or blank-looking line ends nothing); established
#      top-level raw HTML blocks are quoted
#      material (<pre> to its closing tag, a comment to "-->",
#      a block element to ITS closing tag across blank lines —
#      depth on real tag tokens only, never tag names inside
#      comments, attribute values, or raw text, and an inline
#      element opened in prose carries its scope across lines —
#      a scopeless block-tag block to a blank line), while raw
#      HTML in any
#      other context (an inline-tag line, a tag inside a list or
#      quote container, a mid-line comment/raw-text opener) and
#      indented code measured in visual columns (space+tab = 4)
#      are quoted-or-indeterminate — never a plain declaration; a
#      fence whose enclosing container ends without a closer in
#      it makes the parse INDETERMINATE — distinct from no
#      declaration — and the whole turn allows, because a
#      conflicting declaration cannot be ruled out against an
#      acked attach either; and a quoted paragraph lazily absorbs
#      bare continuation lines — a standalone "[x]" box (paragraph
#      text, never a marker outside a real list item) or a
#      setext-looking line never ends it, only a blank line,
#      heading, thematic break, or real list item does)
#      and exactly one BrainName-valid token may follow, with only
#      terminal "." or "!" afterward; quoted multi-sentence
#      examples, suffix-bearing tokens,
#      questions, negations, and earlier-turn declarations never
#      authorize; a recognized declaration with an UNRESOLVED
#      value ("beta or gamma") is indeterminate, not absent — it
#      supersedes any earlier declaration and any attach
#      fallback (7778 F5) — and a tag inside the keyword span
#      ("Write<wbr>target:") is indeterminate the same way,
#      because tag removal never synthesizes the separating
#      whitespace (7778 F4). Quotation boundaries survive stripping:
#      character-reference quotes decode through the standard
#      entity table before splitting, a quote opened inside
#      dropped element content still governs later sentences, an
#      apostrophe there keeps its classifying source neighbours
#      read through emphasis markers (an emphasis-split
#      contraction or an italicized possessive "*users*’" never
#      changes a candidate's kind — 7778 F3), and a coordinated possessive in either
#      form ("writers’ and editors’", "writers’ and
#      publisher’s") readable as a closing quote makes a
#      destination the readings disagree on indeterminate;
#      hidden-element scope is container-aware and structural
#      (indented code in a blockquote or a list item is literal,
#      markup after a same-line comment close still opens its
#      element, unfinished comment state persists)). Conflicts
#      (several
#      markers, attach vs authorization, several authorized names)
#      allow; a marker never vetoes a confirmed destination (the S3
#      proof authorized plan/braind-hooks from a braind-marked ws).
#      No confirmed destination, a rendered S1+S2
#      reason at/over the 300-token budget for that destination, or
#      a transcript that is unreadable, not strict UTF-8 complete
#      duplicate-member-free JSONL (tool arguments included,
#      native and serialized through one validation path — an MCP
#      call that is unparseable, not an object, or names brains
#      without ToolName / no server at all is ambiguous, not a
#      recognized unrelated call, and no earlier binding
#      survives it), or over the 4 MiB bound, allows.
#   4. Bounded IO + counter first — input, every jq/date, the gate check
#      and the $BRAIND_HOME/hooks/counters.jsonl append each run under
#      `timeout`; the counter append (recording the gate-carried
#      digest of the swept coverage, gate 3 — verified unchanged
#      and appended as one locked atomic unit, 7778 t6 F2/F5) must
#      succeed BEFORE continuing.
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
def bad_const(x):
    raise ValueError(x)
try:
    text = raw.decode("utf-8").strip()
    class Pairs(list): pass
    doc, end = json.JSONDecoder(
        object_pairs_hook=Pairs, parse_constant=bad_const).raw_decode(text)
except (UnicodeDecodeError, ValueError, RecursionError):
    sys.exit(1)
if end != len(text) or not isinstance(doc, Pairs):
    sys.exit(1)
CONSUMED = {"hookEventName", "continuationActive", "executionNum",
            "fullyIdle", "cwd", "lastUserInput", "transcriptPath",
            "conversationId", "error", "workspacePaths"}
STRF = {"hookEventName", "cwd", "lastUserInput", "transcriptPath",
        "conversationId", "error"}
BOOLF = {"continuationActive", "fullyIdle"}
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
    # Consumed types are strict BEFORE any extraction may coerce a
    # malformed value (object error, numeric cwd, [123] paths) to empty.
    if k in STRF and type(v) is not str:
        sys.exit(1)
    if k in BOOLF and type(v) is not bool:
        sys.exit(1)
    if k == "executionNum" and type(v) not in (int, float):
        sys.exit(1)
    if k == "workspacePaths" and (
            type(v) is not list
            or any(type(x) is not str for x in v)):
        sys.exit(1)
# Presence, before extraction: a missing consumed field must never be
# coerced to empty downstream (missing error once read as error-free,
# missing conversationId as an unattributable counter line).
if seen != CONSUMED:
    sys.exit(1)
sys.stdout.buffer.write(raw)
' 2>/dev/null) || allow
[[ -n "$input" ]] || allow

# Field extraction, lossless: shell capture of `jq -r` output
# strips trailing newlines, so a newline-only error once read as
# error-free downstream (and a newline-suffixed transcriptPath as
# the unsuffixed file). jq -j (no terminator of its own) plus a
# one-char sentinel that command substitution cannot strip,
# removed exactly once. The raw validator above already proved
# every consumed field present and strictly typed, so extraction
# is safe BEFORE the guard verdict below — which the consumption
# claim needs, because it must precede even a guard-turned allow.
jstr(){ # field — decoded string in $JSTR, trailing newlines preserved
  # (the result travels in a variable, never through another command
  # substitution, which would strip the very newlines kept here)
  local v
  v=$(printf '%s' "$input" | timeout 3 jq -j --arg f "$1" \
    '.[$f] // empty | if type=="string" then . else empty end' \
    2>/dev/null && printf 'x') || return 1
  JSTR="${v%x}"
}
jstr cwd || allow; cwd="$JSTR"
jstr lastUserInput || allow; lui="$JSTR"
jstr transcriptPath || allow; tp="$JSTR"
jstr conversationId || allow; conv="$JSTR"
jstr error || allow; err="$JSTR"
# workspacePaths stay a JSON array end-to-end (raw validator proved
# list-of-strings): a newline inside a path is never a separator.
wsp=$(printf '%s' "$input" | timeout 3 jq -c '.workspacePaths // []' 2>/dev/null) || allow

# Consumption claim, shell half (7778 t6 F1): a transcript is
# consumed at most once across ALL Stop invocations, including
# ones the strict guard below turns away on values alone (a
# continuation refire, a not-yet-idle stop, an errored session) —
# those write no receipt either, and gate-only claiming left
# their endpoints eligible for a later Stop. The established
# (conversation, transcript) pair is claimed HERE under an
# exclusive lock (check + append + fsync as one unit); the fresh
# per-invocation token it returns is handed to the gate, which
# recognizes THIS invocation's claim as its own and claims
# afresh only the exact bytes it parsed if the file moved in
# between. The token is generated here, never inherited: the
# gate invocation sets it explicitly, overwriting any inherited
# value. Any claim failure (unreadable transcript, unwritable
# home, prior claim) is the exact allow.
claim_token=$(timeout 3 python3 -c '
import hashlib, json, os, secrets, sys
try:
    import fcntl
except ImportError:
    sys.exit(1)
conv, tp = sys.argv[1:3]
home = os.environ.get("BRAIND_HOME") \
    or os.path.join(os.path.expanduser("~"), ".braind")
hooks_dir = os.path.join(home, "hooks")
path = os.path.join(hooks_dir, "stop-claims.jsonl")
try:
    if not tp or not os.path.isfile(tp):
        sys.exit(1)
    if os.path.getsize(tp) == 0 \
            or os.path.getsize(tp) > 4 * 1024 * 1024:
        sys.exit(1)
    with open(tp, "rb") as f:
        raw = f.read(4 * 1024 * 1024 + 1)
    if not raw or len(raw) > 4 * 1024 * 1024:
        sys.exit(1)
    dig = hashlib.sha256(raw).hexdigest()
    os.makedirs(hooks_dir, exist_ok=True)
    if os.path.exists(path) and not os.path.isfile(path):
        sys.exit(1)
    token = secrets.token_hex(16)
    with open(path, "a+", encoding="utf-8") as f:
        fcntl.flock(f, fcntl.LOCK_EX)
        f.seek(0)
        for line in f:
            try:
                e = json.loads(line)
            except ValueError:
                continue
            if isinstance(e, dict) and e.get("event") == "StopClaim" \
                    and e.get("conversation_id") == conv \
                    and e.get("transcript_sha256") == dig:
                sys.exit(1)
        f.write(json.dumps({
            "event": "StopClaim", "conversation_id": conv,
            "transcript_path": tp, "transcript_sha256": dig,
            "token": token}) + "\n")
        f.flush()
        os.fsync(f.fileno())
    print(token)
except (OSError, UnicodeDecodeError):
    sys.exit(1)
' "$conv" "$tp" 2>/dev/null) || allow
[[ "$claim_token" =~ ^[0-9a-f]{32}$ ]] || allow

# 1. Strict guard: exactly one value, an object, a Stop, first idle
# stop, and — checked on the DECODED JSON — an empty error.
ok=$(printf '%s' "$input" | timeout 3 jq -se '
  length == 1
  and (.[0] | type == "object")
  and (.[0].hookEventName == "Stop")
  and (.[0].continuationActive | type == "boolean" and . == false)
  and (.[0].executionNum | type == "number" and . == 0)
  and (.[0].fullyIdle | type == "boolean" and . == true)
  and (.[0].error == "")
' 2>/dev/null) || allow
[[ "$ok" == "true" ]] || allow

# 2+3. Restriction and scope gates (bounded; any failure or uncertainty
# is an allow).
command -v python3 >/dev/null 2>&1 || allow
verdict=$(BRAIND_STOP_CLAIM_TOKEN="$claim_token" WSP_JSON="$wsp" timeout 4 python3 - "$cwd" "$lui" "$tp" "$err" "$conv" 2>/dev/null <<'PY'
import hashlib, json, os, re, sys

cwd, lui, tp, err = sys.argv[1:5]
conv = sys.argv[5] if len(sys.argv) > 5 else ""
try:
    wsp = json.loads(os.environ.get("WSP_JSON", "[]"))
except ValueError:
    print("bad-workspace-paths")
    sys.exit(0)
if not isinstance(wsp, list) or any(not isinstance(p, str) for p in wsp):
    print("bad-workspace-paths")
    sys.exit(0)
roots = [cwd] + [p for p in wsp if p]

# Consumption claim, gate half (7778 t6 F1/F5): a transcript is
# consumed at most once across ALL Stop invocations — receipt or
# not. The t5 sequence evidence lived only in counter (continue)
# receipts, so a first Stop that allowed without one (structured
# mode) left its completed transcript indistinguishable from a
# fresh one at a later Stop, and two concurrent Stops could both
# pass the separate duplicate check before either appended. The
# shell already claimed the bytes IT read, before the guard
# verdict; here the transcript bytes are read ONCE for parsing
# and claimed under the same rule — check, append, fsync as one
# atomic unit under an exclusive file lock, before any gate
# verdict. This invocation's own shell-half claim carries the
# per-invocation token the shell generated and is honored as
# ours; any other invocation's claim on these bytes, and every
# concurrent loser, is uncorroborated. If the file moved between
# the shell read and this one, the bytes parsed here are claimed
# afresh — both snapshots stay consumed. No durable claim means
# no eligibility, so any claim IO failure is the no-op. Claims
# live apart from counters.jsonl, whose StopSweep lines stay
# continue-only receipts. All parsing below works on these same
# bytes, so the digest an eligible verdict carries is the digest
# of the bytes that passed the gate (7778 t6 F2).
_claim_token = os.environ.get("BRAIND_STOP_CLAIM_TOKEN", "")
def _read_raw(path):
    if not path or not os.path.isfile(path):
        return None
    try:
        if os.path.getsize(path) == 0 \
                or os.path.getsize(path) > 4 * 1024 * 1024:
            return None
        with open(path, "rb") as f:
            raw = f.read(4 * 1024 * 1024 + 1)
    except OSError:
        return None
    # The RETURNED byte count governs, not the pre-open size: a
    # file grown past the bound in between must not decode as a
    # complete prefix with its tail omitted.
    if not raw or len(raw) > 4 * 1024 * 1024:
        return None
    return raw


_home = os.environ.get("BRAIND_HOME") \
    or os.path.join(os.path.expanduser("~"), ".braind")


def _claim_transcript(digest):
    try:
        import fcntl
    except ImportError:
        return False
    hooks_dir = os.path.join(_home, "hooks")
    path = os.path.join(hooks_dir, "stop-claims.jsonl")
    try:
        os.makedirs(hooks_dir, exist_ok=True)
        if os.path.exists(path) and not os.path.isfile(path):
            return False  # never open a FIFO/device as the ledger
        with open(path, "a+", encoding="utf-8") as f:
            fcntl.flock(f, fcntl.LOCK_EX)
            f.seek(0)
            for line in f:
                try:
                    e = json.loads(line)
                except ValueError:
                    continue
                if isinstance(e, dict) \
                        and e.get("event") == "StopClaim" \
                        and e.get("conversation_id") == conv \
                        and e.get("transcript_sha256") == digest:
                    # Ours only when the shell half of THIS
                    # invocation made it (matching fresh token);
                    # any earlier invocation's claim — tokenless
                    # or another token — is a prior consumption.
                    return bool(_claim_token) \
                        and e.get("token") == _claim_token
            f.write(json.dumps({
                "event": "StopClaim", "conversation_id": conv,
                "transcript_path": tp,
                "transcript_sha256": digest,
                "token": _claim_token}) + "\n")
            f.flush()
            os.fsync(f.fileno())
            return True
    except (OSError, UnicodeDecodeError):
        return False


transcript_raw = _read_raw(tp)
if transcript_raw is None:
    print("uncorroborated")
    sys.exit(0)
transcript_digest = hashlib.sha256(transcript_raw).hexdigest()
if not _claim_transcript(transcript_digest):
    print("uncorroborated")
    sys.exit(0)

if err:
    print("errored")
    sys.exit(0)
if not lui:
    print("no-prompt")
    sys.exit(0)

RESTRICTED = re.compile(
    r"(do not|don'?t|never|must not|shall not|should not|may not"
    r"|cannot|can'?t) (call|use|invoke|make|run|execute)"
    # A determiner/quantifier between verb and object changes
    # nothing (7778 t4 F6): "Do not use a single tool." prohibits
    # every tool call exactly like "Do not use tools."
    r" (a single |any single |any |more |further |additional "
    r"|other |single |one |a |an |anymore )*"
    r"(tools?|tool calls?)\b"
    # Passive register of the same prohibition (7778 t2 F7):
    # "Tools must not be used.", "Tool calls must not be made."
    r"|tools? (must not|shall not|should not|may not|must never"
    r"|are not to|is not to) be (used|called|invoked|run|executed)\b"
    r"|tool calls? (must not|shall not|should not|may not|must never"
    r"|are not to|is not to) be (made|used|called|invoked|run"
    r"|executed)\b"
    r"|no (more |further |additional )?tool(s| calls)?\b"
    r"|without (calling|using|making|running|executing)"
    r" (a single |any single |any |more |further |single |one "
    r"|a |an )?(tools?|tool calls?)\b"
    # Bare register of the same prohibition (7778 t5 F5):
    # "Respond without tools." needs no verb to forbid tools.
    r"|without (a single |any single |any |more |further |single "
    r"|one |a |an )?(tools?|tool calls?)\b"
    r"|tool calls? (are )?(forbidden|prohibited|not allowed|disabled)"
    r"|tools? (are )?(forbidden|prohibited|not allowed|disabled)"
    r"|tool (use|usage) (is )?(forbidden|prohibited|not allowed"
    r"|disabled)"
    # The ACTIVITY as subject of the same prohibition (7778 t3
    # F8): "Using tools is forbidden." decides exactly like
    # "Tool use is forbidden." — the gerund/noun phrase naming
    # the activity, not the tool, carries the subject.
    r"|(using|calling|invoking|running|executing|making)"
    r" (any )?(tools?|tool calls?) (is )?"
    r"(forbidden|prohibited|not allowed|disabled)"
    r"|(use|usage) of (tools?|tool calls?) (is )?"
    r"(forbidden|prohibited|not allowed|disabled)"
    r"|no writes\b|read[- ]only"
    r"|(do not|don'?t|never) (write|learn|record|save|store|modify)\b"
    r"|no memory\b"
    r"|(reply|respond|answer|output|return|provide|give)( with| in)?"
    r" (just |only )?(one word|a single word|a word)\b"
    r"|\b(one|single)[- ]word (answer|reply|response|output)\b"
    r"|\bin one word\b|\bone word only\b"
    r"|(reply|respond|answer|output|return|provide|give|print)( with)? exactly\b"
    r"|exactly:|just (reply|respond|answer|output|return)\b"
    r"|(reply|respond|answer|output|return) just\b"
    r"|(reply|respond|answer|output|return)( with)? only\b"
    r"|only (reply|respond|answer|output)\b"
    # TOML is a named format everywhere the gate names one
    # (7778 t4 F6): "Reply in TOML." assigns exactly like its
    # JSON twin — it was already a recognized generic value
    # after a format label, and the named lists must not lag.
    r"|(reply|respond|answer|output|return|provide|give|print)( with)?"
    r" (only )?(a |an |the )?"
    r"(valid |well[- ]formed |parseable |strict |pure |raw |proper )?"
    r"(json|xml|yaml|toml|csv|structured)\b"
    r"|(reply|respond|answer|output|return|provide|give|print)"
    r" (in|as) (a |an |the )?"
    r"(valid |well[- ]formed |parseable |strict |pure |raw |proper )?"
    r"(json|xml|yaml|toml|csv|structured)\b"
    r"|(reply|respond|answer|output|return|provide|give|print)"
    r" (the |a |an )?(result|answer|response|output) (as|in)"
    r" (a |an |the )?"
    r"(valid |well[- ]formed |parseable |strict |pure |raw |proper )?"
    r"(json|xml|yaml|toml|csv|structured)\b"
    r"|\b(output|response|result|answer|reply)? ?format ?[:=] ?"
    r"(a |an |the )?"
    r"(valid |well[- ]formed |parseable |strict |pure |raw |proper )?"
    r"(json|xml|yaml|toml|csv|structured)\b"
    r"|\b(output|response|result|answer|reply)? ?format ?[:=] ?"
    r"(a |an |the )?[a-z][a-z0-9.+-]*/[a-z0-9.+-]+\b"
    # An explicit format LABEL takes the generic format-value
    # rule (7778 t3 F8): "Output format: TOML." assigns exactly
    # like "Use TOML as the output format." — the label is the
    # assignment structure, so the value is read generically,
    # never against a format-name list the user can step past.
    r"|\b(output|response|result|answer|reply)? ?format ?[:=] ?"
    r"(a |an |the )?"
    r"(valid |well[- ]formed |parseable |strict |pure |raw |proper )?"
    r"[a-z][a-z0-9.+-]*\b"
    # Any media type after a reply verb is a format assignment,
    # not only structured suffixes: "Reply as text/plain."
    # restricts exactly like "Reply as text/csv." (7778 F6).
    r"|(reply|respond|answer|output|return|provide|give|print)"
    r"( with| in| as)? (only )?(a |an |the )?"
    r"[a-z][a-z0-9.+-]*/[a-z0-9.+-]+\b"
    r"|(reply|respond|answer|output|return|provide|give|print)"
    r" (the |a |an )?(result|answer|response|output) (as|in)"
    r" (a |an |the )?[a-z][a-z0-9.+-]*/[a-z0-9.+-]+\b"
    # Any explicit media type ASSIGNED to the response or the
    # output format, in either word order (4484 t8 F4): "The
    # response must be application/json.", "Use application/json
    # as the output format." A media type merely MENTIONED ("the
    # application/json document") assigns nothing and stays open.
    # Assigned with "in" too (7778 t5 F5): "The response must
    # be in application/json." is the bare twin's other register.
    r"|\b(response|output|result|answer|reply) "
    r"(must be|should be|shall be|needs to be|has to be|is|be) "
    r"(in )?(only )?(a |an |the )?[a-z][a-z0-9.+-]*/[a-z0-9.+-]+\b"
    # The same assignment with a NAMED format: "The response
    # must be JSON." plain-register twin of the media-type form
    # above (7778 F6).
    r"|\b(response|output|result|answer|reply) "
    r"(must be|should be|shall be|needs to be|has to be|is|be) "
    r"(only )?(a |an |the )?"
    r"(valid |well[- ]formed |parseable |strict |pure |raw |proper )?"
    r"(json|xml|yaml|toml|csv|structured)\b"
    r"|\b(use|using|set|setting|choose|select) "
    r"(only )?(a |an |the )?[a-z][a-z0-9.+-]*/[a-z0-9.+-]+ "
    r"(as )?(the |a |an )?(output |response |result )?"
    r"(format|media type|content type)\b"
    # The same assignment naming a format instead of spelling a
    # media type (7778 t2 F7): "Use JSON as the output format."
    # restricts exactly like "Use application/json as ...". The
    # assigned token is read generically — the assignment
    # structure, not a format-name list, is what restricts.
    r"|\b(use|using|set|setting|choose|select) "
    r"(only )?(a |an |the )?"
    r"(valid |well[- ]formed |parseable |strict |pure |raw |proper )?"
    r"[a-z][a-z0-9.+-]* (as )?(the |a |an )?"
    r"(output |response |result )?(format|media type|content type)\b"
    # Assigned with "in" and a named format: "The output must be
    # in JSON format." — the in-register twin of "must be JSON".
    r"|\b(response|output|result|answer|reply) "
    r"(must be|should be|shall be|needs to be|has to be|is|be) "
    r"in (a |an |the )?"
    r"(valid |well[- ]formed |parseable |strict |pure |raw |proper )?"
    r"(json|xml|yaml|toml|csv|structured)\b"
    r"|\b(media|content)[- ]type ?[:=] ?"
    r"(a |an |the )?[a-z][a-z0-9.+-]*/[a-z0-9.+-]+\b"
    r"|\bin (a |an |the )?[a-z][a-z0-9.+-]*/[a-z0-9.+-]+ format\b"
    # Generic-value twin (7778 t3 F8): "in TOML format" assigns
    # exactly like "in application/toml format" — the word
    # "format" is the assignment structure.
    r"|\bin (a |an |the )?"
    r"(valid |well[- ]formed |parseable |strict |pure |raw |proper )?"
    r"[a-z][a-z0-9.+-]* format\b"
    r"|\b(output |response |result )?format "
    r"(must be|should be|shall be|needs to be|has to be|is|to) "
    r"(in )?(only )?(a |an |the )?[a-z][a-z0-9.+-]*/[a-z0-9.+-]+\b"
    # Named-format twin: "Set the output format to JSON.", "The
    # output format must be YAML." (7778 t2 F7). The value is
    # generic (7778 t3 F8): "The output format must be TOML."
    # assigns exactly like its YAML twin — "format" is the
    # assignment's subject, so no format-name list decides.
    r"|\b(output |response |result )?format "
    r"(must be|should be|shall be|needs to be|has to be|is|to) "
    r"(only )?(a |an |the )?"
    r"(valid |well[- ]formed |parseable |strict |pure |raw |proper )?"
    r"[a-z][a-z0-9.+-]*\b"
    r"|\b(output |response |result )?format to "
    r"(only )?(a |an |the )?[a-z][a-z0-9.+-]*\b"
    r"|\b(media|content)[- ]type "
    r"(must be|should be|shall be|needs to be|has to be|is|to) "
    r"(in )?(only )?(a |an |the )?[a-z][a-z0-9.+-]*/[a-z0-9.+-]+\b"
    r"|(do not|don'?t|never) (make|perform)"
    r" (any |more |further |additional |other )*"
    r"(writes?|changes?|modifications?)\b"
    r"|json only\b|only json\b|nothing else\b|no additional text\b"
    r"|structured output|submit_result|machine[- ]readable"
    r"|byte[- ]identical|byte for byte", re.IGNORECASE)


_TAG_TOKEN = re.compile(
    r"</?([A-Za-z][A-Za-z0-9-]*)((?:[^>\"']|\"[^\"]*\"|'[^']*')*)/?>")


_ATTR_TOKEN = re.compile(
    r"([A-Za-z_:][-A-Za-z0-9_:.]*)"
    r"(?:\s*=\s*(\"[^\"]*\"|'[^']*'|[^\s\"'=<>`]+))?")


def _hidden_tag(name, attrs):
    """True iff an element is not rendered: a script/style/template
    element, a `hidden` attribute, or an inline style hiding it.
    Attributes are read by COMPLETE name and value: a `data-style`
    (or any data-*) attribute is inert and can neither hide the
    element itself nor shadow the real `style` that does — a
    substring search for "style=" once matched `data-style` first
    and overlooked the hiding style after it (4484 t8 F5)."""
    if name in ("script", "style", "template"):
        return True
    parsed = {}
    for m in _ATTR_TOKEN.finditer(attrs):
        value = m.group(2) or ""
        if len(value) >= 2 and value[0] in "\"'" \
                and value[-1] == value[0]:
            value = value[1:-1]
        # Character references in an attribute value decode
        # BEFORE hiding analysis (7778 F7): "display: n&#111;ne"
        # is the parsed style "display: none" (HTMLParser decodes
        # it the same way), and classifying the raw spelling once
        # left the hidden word in place to split a visible
        # prohibition. Attribute names decode the same way.
        import html as _html_refs
        parsed.setdefault(
            _html_refs.unescape(m.group(1)).lower(),
            _html_refs.unescape(value))
    if "hidden" in parsed:
        return True
    return bool(re.search(
        r"display\s*:\s*none|visibility\s*:\s*hidden",
        parsed.get("style", ""), re.IGNORECASE))


# Raw-text and escapable-raw-text elements (the HTML tokenizer's
# RAWTEXT/RCDATA states): their content is one opaque text unit
# in which only the element's own closing tag is markup.
_RAW_TEXT_TAGS = ("script", "style", "textarea", "title", "xmp",
                  "iframe", "noembed", "noframes")


def omit_hidden_content(text):
    """Text with the CONTENT of non-rendered elements removed (the
    tags stay for the caller's tag stripping): "Do <span
    hidden>draft</span>not use tools." renders as "Do not use
    tools.", and leaving "draft" in place once masked exactly
    that visible prohibition (4484 t7 F5). Nested opens of the
    hidden element's own tag nest; other tags inside it are
    content and drop with it. Comments are OPAQUE (7778 t2 F6): a
    tag token inside "<!-- ... -->" is comment text, never a tag
    event — counting a commented "</span>" once ended the hidden
    scope early and put the invisible word back between "Do" and
    "not", masking the visible prohibition; a commented opening
    tag likewise opens nothing. Raw-text content is opaque the
    same way (7778 t3 F7): a "</span>" spelled inside a textarea
    is the textarea's TEXT, never the hidden span's closing tag —
    counting it once returned the invisible word and masked a
    sticky prohibition. Inside a raw-text element only its own
    closing tag is a tag event, wherever the element sits. The
    scan is a state machine, not a token alternation, so nesting
    precedence holds by construction (7778 t4 F4, reconciled to
    the ledger-cited revision): a comment opener inside a
    textarea is textarea text (its apparent body cannot swallow
    the textarea's real close), and a textarea opener inside a
    comment is comment text. A token alternation matched the
    "<!--" inside a hidden textarea as a comment first and
    consumed the textarea's closing tag as comment body."""
    out, i, n, skipping, raw = [], 0, len(text), [], None
    lowered = text.lower()

    def emit(s):
        if s and not skipping:
            out.append(s)

    while i < n:
        if raw is not None:
            needle = "</" + raw
            pos = i
            while True:
                pos = lowered.find(needle, pos)
                if pos < 0 or pos + len(needle) >= n \
                        or lowered[pos + len(needle)] in " \t/>":
                    break
                pos += 1
            if pos < 0:
                emit(text[i:])
                break
            emit(text[i:pos])
            i, raw = pos, None  # fall through: the close is a tag
        if text.startswith("<!--", i):
            j = text.find("-->", i + 4)
            end = n if j < 0 else j + 3
            emit(text[i:end])
            i = end
            continue
        m = _TAG_TOKEN.match(text, i)
        if not m:
            j = text.find("<", i + 1)
            j = n if j < 0 else j
            emit(text[i:j])
            i = j
            continue
        name = m.group(1).lower()
        closing = m.group(0).startswith("</")
        if skipping:
            if name == skipping[0]:
                if closing:
                    skipping.pop()
                    if not skipping:
                        out.append(m.group(0))
                elif not m.group(0).endswith("/>"):
                    skipping.append(name)
        elif not closing and _hidden_tag(name, m.group(2)) \
                and name not in ("area", "base", "br", "col", "embed",
                                 "hr", "img", "input", "link", "meta",
                                 "param", "source", "track", "wbr") \
                and not m.group(0).endswith("/>"):
            skipping = [name]
            out.append(m.group(0))
        else:
            out.append(m.group(0))
        if not closing and name in _RAW_TEXT_TAGS \
                and not m.group(0).endswith("/>"):
            raw = name
        i = m.end()
    return "".join(out)


def _link_labels(text):
    """Inline links/images replaced by their visible label, with
    the destination consumed STRUCTURALLY (7778 t6 F4): balanced
    parentheses (escaped ones literal), angle-bracket
    destinations, and an optional quoted or parenthesized title.
    The old regex \\([^)]*\\) stopped at the first INNER close,
    leaving the outer ")" standing in the visible wording —
    "Do [not](docs/(v1)) use tools." lost its prohibition while
    its plain-destination twin kept it. A bracketed span whose
    destination cannot be parsed whole is not rewritten: its
    source characters stay, so this derivation never synthesizes
    a boundary inside wording the other forms still carry."""
    out = []
    i, n = 0, len(text)
    while i < n:
        if text[i] == "!" and i + 1 < n and text[i + 1] == "[":
            label_start = i + 2
        elif text[i] == "[":
            label_start = i + 1
        else:
            out.append(text[i])
            i += 1
            continue
        depth, j = 1, label_start
        while j < n and depth:
            if text[j] == "\\":
                j += 2
                continue
            if text[j] == "[":
                depth += 1
            elif text[j] == "]":
                depth -= 1
                if depth == 0:
                    break
            j += 1
        end = None
        if depth == 0 and j + 1 < n and text[j + 1] == "(":
            k = j + 2
            while k < n and text[k] in " \t\r\n":
                k += 1
            ok = True
            if k < n and text[k] == "<":
                k += 1
                while k < n and text[k] != ">":
                    k += 2 if text[k] == "\\" else 1
                if k < n:
                    k += 1
                else:
                    ok = False
            else:
                depth = 0
                while k < n:
                    c = text[k]
                    if c == "\\":
                        k += 2
                        continue
                    if c == "(":
                        depth += 1
                    elif c == ")":
                        if depth == 0:
                            break
                        depth -= 1
                    elif c in " \t\r\n" and depth == 0:
                        break
                    k += 1
                if depth:
                    ok = False
            if ok:
                save = k
                while k < n and text[k] in " \t\r\n":
                    k += 1
                if k < n and text[k] in "\"'":
                    quote = text[k]
                    k += 1
                    while k < n and text[k] != quote:
                        k += 2 if text[k] == "\\" else 1
                    if k < n:
                        k += 1
                    else:
                        ok = False
                elif k < n and text[k] == "(" and k > save:
                    k += 1
                    while k < n and text[k] != ")":
                        k += 2 if text[k] == "\\" else 1
                    if k < n:
                        k += 1
                    else:
                        ok = False
                else:
                    k = save
                while k < n and text[k] in " \t\r\n":
                    k += 1
                if ok and k < n and text[k] == ")":
                    end = k + 1
        if end is None:
            out.append(text[i])
            i += 1
        else:
            out.append(text[label_start:j])
            i = end
    return "".join(out)


def restriction_text(text, visible=False, spaced=False,
                     omit_hidden=False):
    """Typography- and wrapping-insensitive copy for RESTRICTED
    matching ONLY. A curly apostrophe (Don’t), a line break or a
    non-breaking space where a plain space was, preserves the
    user's prohibition but once broke the literal-space patterns
    above. Apostrophe variants fold to ', dash variants to -, and
    every whitespace run (newlines and Unicode spaces included)
    collapses to one space; zero-width characters vanish. The
    matcher also sees the VISIBLE inline text: emphasis, code-span
    and link markup and inline HTML tags vanish first, because
    formatting a prohibition ("Do **not** make any writes.",
    "Output format: `JSON`.") once disabled the gate while the
    visible wording was identical (4484 t3 F3). Underscores
    between word characters are text, not emphasis, and stay
    ("submit_result"). Restrictions are STICKY: is_restricted
    checks the original typography-normalized text AS WELL AS the
    visible form, so visible-text derivation can only add a match,
    never erase one the original already had — removing every
    "<...>" span once deleted a plain prohibition standing
    between two literal comparisons ("x < 5. Do not use tools.
    y > 3."; 4484 t4 F1). The visible form's tag removal is
    markup-aware for the same reason: only a real tag token (a
    letter-led name, a comment, a declaration — quoted attribute
    values respected) vanishes, never a comparison operator. The
    ORIGINAL text still governs transcript corroboration and
    declaration parsing — normalizing those would let a rewritten
    prompt corroborate a turn it never matched."""
    if visible:
        if omit_hidden:
            # Hidden element content is not rendered, so it can
            # never split the visible wording of a restriction
            # (4484 t7 F5): drop it before any other derivation.
            text = omit_hidden_content(text)
        # Visible text is the RENDERED wording: a reference link
        # renders as its label alone ("Output format: [JSON][spec]."
        # is "Output format: JSON.") and a <br> renders as a line
        # break, i.e. a word boundary ("Do not<br>use tools." is
        # "Do not use tools.", not "notuse"). Deriving neither once
        # let both restrictions vanish (4484 t5 F4). Reference-link
        # labels are kept before the inline-link rule can see them;
        # break/closing-block tags become a space (collapsed below)
        # while other inline tags still vanish, so a word split by
        # formatting ("sub<b>mit</b>_result") stays one word.
        text = re.sub(r"!?\[([^\]]*)\]\[[^\]]*\]", r"\1", text)
        text = _link_labels(text)
        # A shortcut reference ("[JSON]" with a "[JSON]:" definition
        # elsewhere in the turn) renders as its label too; without
        # a definition the brackets are literal text and stay.
        defs = {re.sub(r"\s+", " ", d).strip().lower()
                for d in re.findall(
                    r"(?m)^[ \t]{0,3}\[([^\]]+)\][ \t]*:", text)}
        text = re.sub(
            r"!?\[([^\]]+)\](?![\[(])",
            lambda m: m.group(1) if re.sub(
                r"\s+", " ", m.group(1)).strip().lower() in defs
            else m.group(0), text)
        text = re.sub(
            r"<br(?:\s(?:[^>\"']|\"[^\"]*\"|'[^']*')*)?/?>"
            r"|</(?:p|div|li|tr|h[1-6]|blockquote|pre)\s*>",
            " ", text, flags=re.IGNORECASE)
        # The spaced variant turns EVERY tag/comment into a word
        # boundary instead of nothing: is_restricted checks both,
        # so a prohibition split by markup survives whether the
        # rendering joins its words or separates them — markup
        # processing never deletes the only copy of a restriction.
        gap = " " if spaced else ""
        text = re.sub(r"<!--.*?-->", gap, text, flags=re.S)
        text = re.sub(
            r"</?[A-Za-z][A-Za-z0-9-]*"
            r"(?:\s(?:[^>\"']|\"[^\"]*\"|'[^']*')*)?/?>"
            r"|<[!?](?:[^>\"']|\"[^\"]*\"|'[^']*')*>", gap, text)
        # Character references render to the characters the
        # typography folding below already handles in literal
        # form ("&nbsp;" is the non-breaking space, "&rsquo;"
        # the curly apostrophe): decoding them only after real
        # markup is stripped keeps "&lt;" text, never a tag
        # (4484 t6 F4).
        import html as _html_refs
        text = _html_refs.unescape(text)
        text = text.translate({ord(c): None for c in "*`~"})
        text = re.sub(r"(?<![A-Za-z0-9])_+|_+(?![A-Za-z0-9])", "", text)
    text = text.translate({
        ord(c): "'" for c in "‘’ʼ′´"})
    text = text.translate({
        ord(c): "-" for c in "‐‑‒–—―"})
    text = text.translate({ord(c): None
                             for c in "\u200b\u200c\u200d\ufeff\u00ad"})
    return re.sub(r"\s+", " ", text)


def is_restricted(text):
    return any(RESTRICTED.search(form) is not None for form in (
        restriction_text(text),
        restriction_text(text, visible=True),
        restriction_text(text, visible=True, spaced=True),
        restriction_text(text, visible=True, omit_hidden=True),
        restriction_text(text, visible=True, spaced=True,
                         omit_hidden=True)))


if is_restricted(lui):
    print("restricted")
    sys.exit(0)


def agy_argv():
    """Real agy ancestor argv from /proc, or None when indeterminate.

    No env seam: inherited text must never stand in for the real argv.
    """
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
    # agy 1.5.18 flag parsing accepts -flag and --flag, separate and
    # equals values. Any non-text format value suppresses the sweep.
    # The flag NAME is split at the first "=" and matched alone: a
    # value may be a multiline pretty-printed schema in ONE argv
    # element, which a whole-token regex ("." stops at newlines)
    # once failed to match in the equals form.
    for i, tok in enumerate(argv):
        name_part, eq, val = tok.partition("=")
        m = re.fullmatch(r"-{1,2}([a-z][a-z0-9-]*)", name_part)
        if not m:
            continue
        name = m.group(1)
        val = val if eq else None
        if name == "json-schema":
            return True
        if name in ("output-format", "input-format"):
            if val is None and i + 1 < len(argv):
                val = argv[i + 1]
            if val != "text":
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


# BrainName grammar, mirrored from crates/brain-core/src/name.rs:
# 1-8 segments, each [a-z0-9][a-z0-9_-]* of at most 64 chars.
# fullmatch, never match-with-$: `$` also matches just before a
# trailing newline, so "alpha/beta\n" once validated whole and shell
# capture then silently trimmed it into the real name alpha/beta.
SEG = re.compile(r"[a-z0-9][a-z0-9_-]*")


def valid_brain(n):
    if not isinstance(n, str) or not n:
        return False
    segs = n.split("/")
    return (len(segs) <= 8
            and all(len(s) <= 64 and SEG.fullmatch(s) for s in segs))


def toml_name(path):
    """(known, name): marker value parsed as the daemon parses it
    (attach.rs discover_cwd_brain): real TOML, top-level brain=
    preferred, else legacy name= through the migration mapping
    plan--x -> plan/x. Scope/conflict ONLY — never a destination.
    known is False when the value cannot be established at all (no
    tomllib, an unreadable/oversized/unparseable file) — NOT the
    same as a successfully parsed marker that carries no valid name
    (known, None): two markers that cannot be compared might
    disagree, and reading both as nameless once hid exactly the
    multi-root conflict this check exists to catch."""
    try:
        import tomllib
    except ImportError:
        return False, None
    try:
        if os.path.getsize(path) > 65536:
            return False, None
        with open(path, "rb") as f:
            data = tomllib.load(f)
    except (OSError, ValueError):
        return False, None

    def field(k):
        v = data.get(k)
        return v if isinstance(v, str) else None

    name = field("brain")
    if name is None:
        legacy = field("name")
        if legacy is not None:
            name = ("plan/" + legacy[len("plan--"):]
                    if legacy.startswith("plan--") else legacy)
    return True, (name if valid_brain(name) else None)


brain_cwd = False
toml_targets = set()
toml_bad = False
toml_markers = set()  # distinct marker FILES (roots often repeat one)
toml_unknown = False
for root in roots:
    for a in ancestors(root):
        p = os.path.join(a, ".braind", "brain.toml")
        if os.path.isfile(p):
            brain_cwd = True
            # Identity, not path spelling: cwd and cwd/. reach the
            # SAME file (same device+inode) and need no comparison
            # when parsing is unavailable. An unstattable path keeps
            # its spelling as identity, so it still counts distinct.
            try:
                st = os.stat(p)
                identity = (st.st_dev, st.st_ino)
            except OSError:
                identity = ("path", p)
            if identity not in toml_markers:
                toml_markers.add(identity)
                known, n = toml_name(p)
                if not known:
                    toml_unknown = True
                elif n:
                    toml_targets.add(n)
                else:
                    toml_bad = True
            break  # nearest marker per root governs that root
if (len(toml_targets) > 1 or (toml_bad and toml_targets)
        or (toml_unknown and len(toml_markers) > 1)):
    print("ambiguous-target")
    sys.exit(0)


def bad_const(x):
    raise ValueError(x)


def _no_dup(pairs):
    # A duplicate member at ANY level is ambiguity, not last-wins
    # data: a USER_EXPLICIT source overwritten by a second source
    # member once made an earlier restricted turn disappear from
    # the sticky check (4484 F5). The Stop payload validator does
    # not cover transcript records, so every transcript parse —
    # records and the serialized tool-argument strings inside
    # them — goes through this hook.
    d = {}
    for k, v in pairs:
        if k in d:
            raise ValueError("duplicate member")
        d[k] = v
    return d


def loads_strict(s):
    return json.loads(s, object_pairs_hook=_no_dup,
                      parse_constant=bad_const)


# Transcript: strict UTF-8, complete JSONL objects, whole file within
# the 4 MiB bound — anything else cannot corroborate and allows.
# The bytes parsed are the ONES claimed at gate top (7778 t6 F2):
# this never re-reads the path, so transcript_digest stays bound
# to exactly the bytes that pass or fail every check below.
def parse_transcript(raw):
    try:
        text = raw.decode("utf-8")
    except UnicodeDecodeError:
        return None
    records = []
    for line in text.splitlines():
        if not line.strip():
            return None
        try:
            d = loads_strict(line)
        except ValueError:
            return None
        if not isinstance(d, dict):
            return None
        records.append(d)
    if not records:
        return None
    return records


records = parse_transcript(transcript_raw)
if records is None:
    print("uncorroborated")
    sys.exit(0)
# Record identity (7778 F1): supersession is monotonic in
# step_index. Physical line order alone once let a moved or
# replayed OLDER ack pair (original indices preserved) pair last
# and revive its superseded destination. Every record must carry
# an integer step_index (the observed Agy shape) and the sequence
# must strictly increase; a repeated, backwards, missing, or
# non-integer index makes call/result pairing unprovable.
# Coverage must also be COMPLETE (7778 t2 F1): monotonicity alone
# accepted 0,1,2,5 — an omitted detach pair (3,4) revived the
# destination it had cleared. A gap is positive evidence that
# steps which could move the binding (or state a restriction)
# are missing, so any unexplained jump makes the whole binding
# history indeterminate and the transcript cannot corroborate.
# The observed transcript runs from step 0, so a first index
# above 0 is the same gap at the head: earlier turns are missing.
_steps = [d.get("step_index") for d in records]
if any(type(s) is not int for s in _steps) or _steps[0] != 0 \
        or any(b != a + 1 for a, b in zip(_steps, _steps[1:])):
    print("uncorroborated")
    sys.exit(0)
# Coverage must also REACH this Stop (7778 t3 F1): contiguity
# detects a missing middle but a contiguous PREFIX still passed
# — the first three records of an attach–detach history end at
# the attach acknowledgment, and the omitted tail is exactly
# what cleared the binding. A prefix proves nothing about
# detachment: completeness is established only when the
# transcript's LAST record is the governing turn's completed
# no-tool model response (a MODEL/PLANNER_RESPONSE with the
# observed DONE status and no tool calls — the turn-terminal
# step after which nothing in that turn can move a binding;
# a later user turn would change lastUserInput and fails
# corroboration below). A transcript ending at user input, a
# planner tool call, or a tool receipt has not been shown to
# reach the Stop being handled and is indeterminate.
_last = records[-1]
if _last.get("source") != "MODEL" \
        or _last.get("type") != "PLANNER_RESPONSE" \
        or _last.get("status") != "DONE" \
        or _last.get("tool_calls") not in (None, []):
    print("uncorroborated")
    sys.exit(0)
# Coverage must be tied to THIS Stop by sequence evidence, not by
# duplicate absence (7778 t5 F1): a byte-identical valid first-turn
# transcript and a STALE copy of it presented for a later Stop are
# indistinguishable from the transcript alone — the omitted turn
# (a repeated prompt, an intervening session-wide restriction)
# appears in neither. The claim at gate top (7778 t6 F1) is that
# sequence evidence for every Stop, receipt or not; this counter
# check additionally honors continue receipts written before the
# claims ledger existed. A Stop whose coverage was already swept
# for this conversation has not advanced past that earlier Stop,
# so the transcript cannot be shown to reach the current one and
# is indeterminate.
# A non-regular counters file (FIFO) is not read here — opening
# it could block; the counter append below decides that case.
_home = os.environ.get("BRAIND_HOME") \
    or os.path.join(os.path.expanduser("~"), ".braind")
_counters = os.path.join(_home, "hooks", "counters.jsonl")
if os.path.isfile(_counters):
    try:
        with open(_counters, encoding="utf-8") as _f:
            for _line in _f:
                try:
                    _e = json.loads(_line)
                except ValueError:
                    continue
                if isinstance(_e, dict) \
                        and _e.get("event") == "StopSweep" \
                        and _e.get("transcript_sha256") \
                        == transcript_digest \
                        and (not conv
                             or _e.get("conversation_id") == conv):
                    print("uncorroborated")
                    sys.exit(0)
    except (OSError, UnicodeDecodeError):
        print("uncorroborated")
        sys.exit(0)
# Partially classified user records are indeterminate BEFORE any
# explicit turn is selected (7778 t5 F4): a record carrying user
# input whose source or type is missing (or contradictory) still
# bears user evidence, and skipping it once erased a session-wide
# restriction its complete twin enforced — a malformed transcript
# must never be MORE permissive than its complete counterpart.
# Classified non-explicit injections (SYSTEM_SDK user input) keep
# their established handling; a USER_REQUEST envelope opening a
# record that is not classified user input at all is user evidence
# with no provenance and takes the same no-op.
for d in records:
    _t, _s = d.get("type"), d.get("source")
    if _s == "USER_EXPLICIT" and _t != "USER_INPUT":
        print("uncorroborated")
        sys.exit(0)
    if _t == "USER_INPUT" and _s not in ("USER_EXPLICIT",
                                         "SYSTEM_SDK"):
        print("uncorroborated")
        sys.exit(0)
    if _t != "USER_INPUT" and isinstance(d.get("content"), str) \
            and re.match(r"\s*<USER_REQUEST>", d["content"]):
        print("uncorroborated")
        sys.exit(0)


def user_request(content):
    """The prompt inside the ONE outer USER_REQUEST envelope, or
    None. The envelope is PARSED, never string-truncated (7778 t2
    F5): a closing delimiter counts as the envelope's close only
    when everything after it is a permitted suffix — whitespace
    and at most one ADDITIONAL_METADATA block holding no
    USER_REQUEST delimiter of its own. Non-greedy search once
    stopped at a LITERAL "</USER_REQUEST>" the user was merely
    discussing and discarded the rest of that turn, including a
    session-wide restriction after it. Exactly one candidate
    close may validate: none, or more than one, leaves the
    user-content boundary uncertain and the transcript cannot
    corroborate."""
    if not isinstance(content, str):
        return None
    m_open = re.match(r"\s*<USER_REQUEST>", content)
    if not m_open:
        return None
    body_start = m_open.end()
    # The metadata block is ONE opaque unit (7778 t3 F6): its
    # content may hold no metadata delimiter of its own. The
    # USER_REQUEST-only tempering once let the first block's
    # content run through its real close, a session restriction
    # standing in plain text, and a second block's open, all
    # the way to the LAST closer — repeated blocks swallowed
    # whatever stood between them. With both delimiters
    # tempered out, one block consumes only to its own close
    # and anything but whitespace after it refuses.
    suffix_re = re.compile(
        r"\s*(?:<ADDITIONAL_METADATA>"
        r"((?:(?!</?(?:USER_REQUEST|ADDITIONAL_METADATA)>).)*)"
        r"</ADDITIONAL_METADATA>\s*)?\Z",
        re.S)
    found = []
    for m_close in re.finditer(r"</USER_REQUEST>", content):
        if m_close.start() < body_start:
            continue
        if suffix_re.match(content, m_close.end()):
            found.append((body_start, m_close.start()))
    if len(found) != 1:
        return None
    start, end = found[0]
    body = content[start:end]
    if body.startswith("\n"):
        body = body[1:]
    if body.endswith("\n"):
        body = body[:-1]
    return body


explicit = []
for d in records:
    if d.get("type") == "USER_INPUT" and d.get("source") == "USER_EXPLICIT":
        # An authority-bearing user record must carry the
        # observed accepted status (7778 t3 F2): a governing
        # record with a missing status or status=ERROR once
        # authorized a destination on its own. A malformed or
        # errored explicit turn proves neither authorization
        # nor the absence of a restriction — indeterminate.
        if d.get("status") != "DONE":
            print("uncorroborated")
            sys.exit(0)
        req = user_request(d.get("content"))
        if req is None:
            print("uncorroborated")
            sys.exit(0)
        explicit.append(req)
if not explicit:
    print("uncorroborated")
    sys.exit(0)
if any(is_restricted(t) for t in explicit):
    print("restricted-transcript")
    sys.exit(0)
# Corroboration is EXACT once user_request has removed the
# USER_REQUEST envelope (7778 F2): indentation is evidence — it
# distinguishes an indented code example from a plain
# declaration — and a stripped comparison once let the indented
# example in lastUserInput corroborate the plain declaration
# parsed from the transcript, which the user never made in the
# payload. No stripping on either side.
if explicit[-1] != lui:
    print("uncorroborated")
    sys.exit(0)
# Prompt TEXT cannot distinguish two occurrences of the same
# turn (7778 t4 F1): when the governing text also heads an
# earlier explicit turn, matching lastUserInput to an
# occurrence proves nothing about WHICH occurrence this Stop
# serves — a completed planner response only proves a turn
# ended, and Agy supplies no per-turn identifier the payload
# could be pinned to. On that authorization path the gate
# takes the no-op: a repeated governing text is
# uncorroborated however fresh its last turn's ack looks.
if lui in explicit[:-1]:
    print("uncorroborated")
    sys.exit(0)


AMBIGUOUS_CALL = object()


def call_args(call):
    # None means a RECOGNIZED unrelated call (another tool, or a
    # call_mcp_tool whose arguments — native or serialized, both
    # validated through this ONE path — are an object naming
    # another server). A call_mcp_tool whose arguments cannot be
    # parsed strictly (duplicate members included), are not an
    # object in EITHER representation (a native [] was once
    # "unrelated" while its serialized twin was ambiguous), name
    # brains with no ToolName, or name no server at all is a
    # different thing: its effect — a detach? — cannot be
    # established, so it returns AMBIGUOUS_CALL and the transcript
    # allows outright. Folding it into None once skipped its
    # result and left an earlier acked binding in force across it
    # (4484 t2 F4, t3 F4). The call ENTRY itself is validated the
    # same way (7778 t3 F2): only a well-formed entry naming a
    # different tool is a recognized unrelated call — an entry
    # that is not an object, or whose name is missing, empty, or
    # not a string, is a malformed tool operation whose effect
    # (a detach?) cannot be established. Removing only the call
    # name from a detach once reclassified it as unrelated and
    # preserved the binding its receipt had cleared.
    if not isinstance(call, dict) \
            or not (isinstance(call.get("name"), str)
                    and call.get("name")):
        return AMBIGUOUS_CALL
    if call.get("name") != "call_mcp_tool":
        return None
    args = call.get("args")
    if isinstance(args, str):
        try:
            args = loads_strict(args)
        except ValueError:
            return AMBIGUOUS_CALL
    if not isinstance(args, dict):
        return AMBIGUOUS_CALL
    server = args.get("ServerName")
    if isinstance(server, str) and server and server != "brains":
        return None  # another server cannot move a brains binding
    if server != "brains" or not (isinstance(args.get("ToolName"), str)
                                   and args.get("ToolName")):
        return AMBIGUOUS_CALL
    return args


META_LINE = re.compile(
    r"^(?:Created|Completed) At: "
    r"\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2}:\d{2}"
    r"(?:\.\d+)?(?:Z|[+-]\d{2}:?\d{2})?$")


def result_object(content):
    """The ONE top-level JSON object of a result body, or None. Agy
    prefixes the daemon body with metadata lines (observed:
    "Created At:"/"Completed At:" lines with an ISO timestamp, then
    the body). ONLY those observed lines may precede the body: any
    other prose before the first "{" is not metadata, so an ack-shaped
    object embedded in prose never confirms (item-29 F2 residual —
    the split once trusted everything before the first "{"). The
    prefix must be complete lines: same-line text before the "{",
    or any non-metadata line, refuses. No prefix at all is fine (no
    text is trusted). From the body start exactly one complete JSON
    value must decode with only whitespace afterward — the end
    offset governs, so ack-shaped fields nested under a wrapper
    ({"details": {...}}), trailing non-JSON text, or a second JSON
    value never establish a binding or a clearing. Member order on
    that one object stays free (an agent-registering attach
    serializes "agent" alongside attached/write). A DUPLICATE
    top-level member refuses outright: the daemon never emits one,
    and last-wins decoding once turned {"write":null,"write":"x"}
    into a binding its first member contradicted."""
    if not isinstance(content, str):
        return None
    start = content.find("{")
    if start < 0:
        return None
    prefix = content[:start]
    if prefix.strip():
        nl = prefix.rfind("\n")
        if prefix[nl + 1:].strip():
            return None  # same-line prose before the body, not metadata
        for line in prefix[:nl + 1].splitlines():
            if line.strip() and not META_LINE.match(line.rstrip("\r")):
                return None
    class Pairs(list):
        pass

    def to_plain(v):
        if isinstance(v, Pairs):
            ks = [k for k, _ in v]
            if len(set(ks)) != len(ks):
                raise ValueError("duplicate member")
            return {k: to_plain(x) for k, x in v}
        if type(v) is list:
            return [to_plain(x) for x in v]
        return v

    try:
        obj, end = json.JSONDecoder(
            object_pairs_hook=Pairs,
            parse_constant=bad_const).raw_decode(content, start)
    except ValueError:
        return None
    if not isinstance(obj, Pairs) or content[end:].strip():
        return None
    keys = [k for k, _ in obj]
    if len(set(keys)) != len(keys):
        return None  # duplicate top-level member: internally contradictory
    try:
        return to_plain(obj)
    except ValueError:
        return None  # duplicate member at a nested level (4484 F5)


def spec_covers(spec, name):
    """Daemon covers() for one returned attachment spec (state.rs /
    name.rs): an exact spec covers itself; a trailing-slash prefix
    covers itself and everything nested under it. A malformed spec
    covers nothing and is reported by the caller as unprovable."""
    if not isinstance(spec, str) or not isinstance(name, str):
        return False
    if spec.endswith("/"):
        p = spec[:-1]
        return valid_brain(p) and (name == p or name.startswith(p + "/"))
    return valid_brain(spec) and spec == name


def valid_spec(s):
    """One attachment specification as the daemon returns it: an
    exact BrainName or a trailing-slash prefix over one."""
    return isinstance(s, str) and valid_brain(
        s[:-1] if s.endswith("/") else s)


def ack_write(content):
    """(found, write, attached) from a MODEL/GENERIC result record:
    the daemon's attach/detach reply is attachment_json
    {"attached":[...], "write":...} (plus "agent" on
    agent-registering attaches) as the result body's single
    top-level JSON object, any member order. The daemon refuses a
    write target its final scope does not cover (attach.rs), so an
    ack whose non-null write is covered by NO returned attachment
    — or whose attached list carries a malformed spec — is
    internally contradictory and confirms nothing."""
    obj = result_object(content)
    if obj is None or "write" not in obj:
        return False, None, []
    attached = obj.get("attached")
    if not isinstance(attached, list) or any(
            not valid_spec(s) for s in attached):
        return False, None, []
    write = obj["write"]
    if write is not None and not any(
            spec_covers(s, write) for s in attached):
        return False, None, []
    return True, write, attached


def ack_deleted(content):
    """The brain name a delete result confirms ({"deleted": name} as
    the body's single top-level object), or None."""
    obj = result_object(content)
    if obj is not None and isinstance(obj.get("deleted"), str):
        return obj["deleted"]
    return None


def tool_arguments(args):
    a = args.get("Arguments")
    if isinstance(a, str):
        try:
            a = loads_strict(a)
        except ValueError:
            return None
    return a if isinstance(a, dict) else None


# Only an observed MODEL/PLANNER_RESPONSE envelope counts as tool use;
# a call-shaped array on any other record never scopes or targets in.
# The write binding follows ACKNOWLEDGED attach/detach results only
# (MODEL/GENERIC after the call, in order): a request alone, a failed
# request, or a one-off learn brain: never sets it, and anything that
# makes acknowledgment or current applicability unprovable (a
# mutator in a multi-call batch, an unparsable/other-status ack, an
# unacked mutator) voids it until a later unambiguously paired
# attach/detach ack — which reports the daemon's full attachment
# state — re-establishes it. Parallel READ batches move nothing and
# create no uncertainty. A confirmed delete of the bound brain
# clears it (the daemon drops that session's write target).
#
# FRESHNESS: an ack proves a binding only for the MCP transport that
# served it, and a new braind-connect bridge starts with no write
# target (crates/braind/tests/bridge.rs). A resumed conversation
# keeps the whole transcript but its records carry no transport
# boundary marker (item-22 N1: the resumed turn is just the next
# USER_EXPLICIT record), so an ack from an earlier turn can never be
# attributed to the transport serving THIS Stop. Binding state
# therefore resets at every explicit user turn: only an ack in the
# governing turn — the same invocation chain as this Stop — counts.
MUTATORS = ("attach", "detach", "delete")
brains_use = False
binding = None
binding_known = True
# Attachment specs actually ESTABLISHED in the governing turn by a
# validated ack, or None while unproven (7778 t6 F3): a detach is
# validated against exactly this preceding state, never against
# its own receipt alone.
attached_state = None
pending = []  # (args, pairing_ambiguous) in call order


def state_changing_receipt(d):
    """True iff a DONE result body is a daemon attach/detach or
    delete acknowledgment — a receipt that, standing unpaired,
    reports a binding move no examined call explains."""
    if d.get("status") != "DONE":
        return False
    found, _, _ = ack_write(d.get("content"))
    return found or ack_deleted(d.get("content")) is not None


for d in records:
    # Call-bearing records are classified BEFORE any source/type
    # dispatch (7778 t4 F2): only the observed MODEL /
    # PLANNER_RESPONSE envelope can carry calls. Dispatching on
    # source first once skipped a detach record whose source (or
    # type) had been removed, then ignored its orphaned clearing
    # receipt, preserving exactly the destination it cleared.
    if d.get("tool_calls") not in (None, []) \
            and not (d.get("source") == "MODEL"
                     and d.get("type") == "PLANNER_RESPONSE"):
        print("uncorroborated")
        sys.exit(0)
    if (d.get("type") == "USER_INPUT"
            and d.get("source") == "USER_EXPLICIT"):
        binding = None
        binding_known = True
        attached_state = None
        pending = []
        continue
    if d.get("source") != "MODEL":
        continue
    if d.get("type") == "PLANNER_RESPONSE":
        calls = d.get("tool_calls")
        if calls is None:
            continue
        # A planner record carrying calls is authority-bearing
        # too (7778 t3 F2): without the observed DONE status
        # neither its pairing nor its effect is established, so
        # no binding is provable across it.
        if d.get("status") != "DONE":
            print("uncorroborated")
            sys.exit(0)
        if not isinstance(calls, list):
            print("uncorroborated")
            sys.exit(0)
        parsed = [call_args(c) for c in calls]
        if any(p is AMBIGUOUS_CALL for p in parsed):
            # Serialized-ambiguous MCP call: no earlier binding is
            # provable across an effect that cannot be established.
            print("uncorroborated")
            sys.exit(0)
        if any(p is not None for p in parsed):
            brains_use = True
        ambiguous = len(calls) != 1 and any(
            p is not None and p.get("ToolName") in MUTATORS
            for p in parsed)
        if ambiguous:
            binding_known = False  # mutator result pairing unprovable
            attached_state = None
        pending.extend((p, ambiguous) for p in parsed)
    elif d.get("type") == "GENERIC":
        if not pending:
            # An unexplained state-changing receipt invalidates
            # an earlier binding (7778 t4 F2): it reports a move
            # no examined call requested, so nothing before it
            # is provably still in force.
            if state_changing_receipt(d):
                binding_known = False
                attached_state = None
            continue
        args, ambiguous = pending.pop(0)
        if args is None:
            # A recognized unrelated call (another tool/server)
            # explains its own receipt, whatever its shape: only
            # a BRAINS non-mutator pairing or no pairing at all
            # leaves a state-changing receipt unexplained.
            continue
        tool = args.get("ToolName")
        if tool not in MUTATORS:
            if state_changing_receipt(d):
                binding_known = False
                attached_state = None
            continue  # e.g. a one-off learn never moves the binding
        if ambiguous:
            continue  # already voided; this result cannot re-establish
        status = d.get("status")
        if status == "ERROR":
            continue  # refused: daemon left session state untouched
        if status != "DONE":
            binding_known = False
            attached_state = None
            continue
        if tool == "delete":
            targs = tool_arguments(args)
            name = targs.get("brain") if targs else None
            if (not valid_brain(name) or targs.get("confirm") != name
                    or ack_deleted(d.get("content")) != name):
                binding_known = False
            elif binding == name:
                binding = None  # daemon clears a deleted write target
            # A delete's effect on the attachment SPEC set is not
            # modeled here, so no later detach can be validated
            # against a pre-delete state.
            attached_state = None
            continue
        found, write, attached = ack_write(d.get("content"))
        if not found or not (write is None or valid_brain(write)):
            binding_known = False
            attached_state = None
        else:
            # Request and receipt must describe the SAME
            # operation (7778 t4 F3): the daemon sets an
            # explicitly requested write target or refuses the
            # attach, then returns the committed state — so a
            # successful receipt naming a different brain than
            # the explicit request, malformed Arguments, or a
            # malformed requested write confirms nothing.
            # Trusting the receipt alone once swept into beta
            # on an attach that asked for alpha. The detach
            # twin (7778 t5 F3): the daemon removes exactly the
            # requested specs BEFORE building its receipt
            # (attach.rs detach), so a DONE receipt still
            # listing a removed spec cannot describe the
            # requested operation — the receipt echo never
            # retains what the request removed.
            targs = tool_arguments(args)
            req_specs = targs.get("brains") if targs else None
            specs_ok = isinstance(req_specs, list) and all(
                valid_spec(s) for s in req_specs)
            if targs is None:
                binding_known = False
                attached_state = None
            elif tool == "attach" and (
                    ("write" in targs and (
                        not (targs["write"] is None
                             or valid_brain(targs["write"]))
                        or targs["write"] != write))
                    or ("brains" in targs and (
                        not specs_ok
                        or any(s not in attached
                               for s in req_specs)))):
                binding_known = False
                attached_state = None
            elif tool == "detach":
                # A detach can only SHRINK (7778 t6 F3): the
                # daemon's retain-or-clear rule (attach.rs
                # detach) removes exactly the requested specs,
                # then keeps the PRIOR write target iff the
                # remainder still covers it, else clears it — it
                # can never select a different one. Validate the
                # receipt against the state this governing turn
                # has actually established: no established prior
                # state, attachments other than exactly
                # (prior − requested), or a write the rule would
                # not produce (above all a NEW write target) is
                # an unprovable transition and indeterminate.
                # This subsumes the t5 F3 retained-spec check:
                # a removed spec still listed is not (prior −
                # requested).
                if not specs_ok or attached_state is None \
                        or not binding_known:
                    binding_known = False
                    attached_state = None
                else:
                    expected = [s for s in attached_state
                                if s not in req_specs]
                    expected_write = binding if (
                        binding is not None and any(
                            spec_covers(s, binding)
                            for s in expected)) else None
                    if attached != expected \
                            or write != expected_write:
                        binding_known = False
                        attached_state = None
                    else:
                        binding = write
                        binding_known = True
                        attached_state = list(attached)
            else:
                binding = write
                binding_known = True  # full-state ack re-establishes
                attached_state = list(attached)
if any(p is not None and p.get("ToolName") in MUTATORS
       for p, _ in pending):
    binding_known = False  # unacked mutator: applicability unproven
attach_target = binding if binding_known else None

# Narrow explicit user authorization: ONLY a documented,
# unambiguous declaration in the GOVERNING (last explicit) turn —
# the same turn corroboration pinned to lastUserInput. A
# declaration is one complete UNQUOTED line/sentence segment that
# STARTS with "Write target:" / "Destination brain:" /
# "Target brain:" (or the "=" spelling) — quote/code context is
# tracked before any sentence splitting, so a declaration inside a
# multi-sentence quote never surfaces as a bare segment — and
# carries exactly one destination token with only terminal "." or
# "!" afterward (team.alpha is one invalid token, never its valid
# prefix team; team@staging and "alpha or beta" carry more than
# the one token), validated whole against the BrainName grammar.
# Questions, mid-prose mentions, negation-prefixed text, and
# stopwords (not/no/none/unset...) never authorize. An authorization in an
# earlier turn has expired by this Stop: it is not the governing
# turn's declaration.
AUTHRE = re.compile(
    r"(?:write target|destination brain|target brain)[ \t]*[:=][ \t]*(.*)$",
    re.IGNORECASE)
AUTH_TOKEN = re.compile(r"^[A-Za-z0-9][A-Za-z0-9_./-]*$")
AUTH_VOID = re.compile(
    r"\b(not|no|never|none|unset|without|was|were|previous|earlier"
    r"|prior|formerly|expired|expir\w*|applied|no longer)\b"
    r"|last (turn|request)\b|that (turn|request) only\b",
    re.IGNORECASE)
AUTH_STOPWORDS = {"not", "no", "none", "never", "unset", "null"}


def split_unquoted(text, coord_possessive=False):
    """Split into (segment, quoted) at line/semicolon/sentence
    boundaries, preserving quote and inline-code context ACROSS the
    split: a boundary inside an open quote or backtick span is not a
    boundary, and every segment that touched a quote/code span is
    flagged quoted. Splitting first and checking quotes per fragment
    lost exactly this context — the middle of a quoted multi-sentence
    example ("Step one. Write target: alpha. Step two.") arrived as a
    clean-looking declaration. An apostrophe between two letters is
    neither a quote opener nor a closer; an unterminated quote
    quotes the rest."""
    # Low-opening quotations pair upward (7778 t4 F5): German
    # „..." closes with “, ‚...' with ‘. Leaving „ unclassified
    # once let the sentence splitter expose a declaration
    # inside a recognizable quotation as the sole destination.
    close = {'"': '"', "“": "”", "‘": "’", "'": "'",
             "«": "»", "»": "«", "‹": "›", "›": "‹",
             "„": "“", "‚": "‘"}
    segs, cur = [], []
    want, code, quoted = None, 0, False  # code: opening backtick-run length
    i, n = 0, len(text)
    while i < n:
        ch = text[i]
        if code:
            # Inline code closes only on a backtick run of EXACTLY the
            # opening length: a single backtick inside a double-
            # backtick span is content, and toggling on it once left
            # the rest of the span looking bare.
            quoted = True
            if ch == "`":
                j = i
                while j < n and text[j] == "`":
                    j += 1
                cur.append(text[i:j])
                if j - i == code:
                    code = 0
                i = j
            else:
                cur.append(ch)
                i += 1
            continue
        if want is not None:
            cur.append(ch)
            quoted = True
            if ch == want:
                # A word-internal apostrophe closes nothing — the
                # same rule that keeps it from opening a span
                # below. Without it the contraction in "‘It’s a
                # template. Write target: x.’" ended the quote
                # before the example declaration (4484 t4 F4). A
                # word-ATTACHED apostrophe followed by whitespace is
                # just as ambiguous: a plural possessive ("the
                # users’ guide") has exactly that shape, and reading
                # it as the closer once exposed the declaration
                # after it (4484 t5 F3). Boundaries resolve
                # LOCALLY: a non-s-final candidate is not a
                # possessive form and closes here — letting any
                # LATER apostrophe anywhere keep it open combined
                # two independent quotations ('old' / 'new',
                # 'Draft' / 'Preview. ...'), hiding a genuine
                # declaration after them and exposing one inside
                # the second (4484 t6 F2). Only the genuinely
                # possessive shape stays open: s-final before a
                # following noun word (lowercase and not a
                # function word — "values' and" closes — or a
                # capitalized word while a later candidate can
                # still close the span). A closer after sentence
                # punctuation ("...quotation.’") is unambiguous
                # and always closes.
                apostrophe = False
                # Emphasis is transparent to this classification
                # (7778 F3): in "*users*’" the character before the
                # apostrophe is "*", and reading only it once ended
                # the quotation at a mere possessive when one word
                # was italicized. The visible word boundary is read
                # through adjacent emphasis markers on either side.
                _pi = i - 1
                while _pi >= 0 and text[_pi] in "*_~":
                    _pi -= 1
                _prev = text[_pi] if _pi >= 0 else ""
                _ni = i + 1
                while _ni < n and text[_ni] in "*_~":
                    _ni += 1
                _next = text[_ni] if _ni < n else ""
                if want in ("'", "’") and _prev.isalnum():
                    if _next.isalnum():
                        apostrophe = True
                    elif _prev in "sS" and text[i + 1:].lstrip(
                            " \t\r\n\x02").startswith("\x01"):
                        # The classifying following word itself
                        # sits in removed element content ("users’
                        # <em>guide</em>"): the boundary cannot be
                        # established from the kept text, so it
                        # resolves to the possessive reading and
                        # the quotation stays shut (7778 t2 F3).
                        apostrophe = True
                    elif _prev in "sS":
                        # \x01 (removed element content) is
                        # transparent to this lookahead: the word
                        # that classifies the candidate may sit on
                        # either side of the mark (4484 t8 F1).
                        # Emphasis wrapping that FOLLOWING word is
                        # transparent the same way (7778 t2 F3):
                        # "users’ *guide*" classifies by "guide",
                        # not by the "*" the lookahead once read as
                        # a non-letter and took for a closing quote.
                        # A Markdown LINK around that word is
                        # transparent the same way (7778 t3 F4):
                        # "writers’ [guide](guide)" displays the
                        # noun "guide", and reading only the "["
                        # once took the possessive for the closing
                        # quote and exposed the quoted declaration
                        # after it. Classify by the visible link
                        # LABEL: skip the bracket (and an image
                        # "!["), and end the word at the label's
                        # closing "]".
                        nxt = text[i + 1:].lstrip(
                            " \t\r\n\x01\x02*_~`[")
                        if text[i + 1:].lstrip(
                                " \t\r\n\x01\x02*_~`").startswith("!["):
                            nxt = text[i + 1:].lstrip(
                                " \t\r\n\x01\x02*_~`")[2:].lstrip(
                                    "*_~`")
                        word = nxt.split(None, 1)[0] if nxt else ""
                        word = word.split("]", 1)[0].split("(", 1)[0]
                        word = word.strip(
                            ".,;:!?()[]\x01\x02*_~`").lower()
                        function = word in {
                            "and", "or", "but", "then", "than",
                            "is", "are", "was", "were", "be", "to",
                            "of", "in", "on", "at", "for", "with",
                            "as", "by", "from", "that", "this", "it"}
                        if (nxt[:1].islower() and not function) \
                                or (nxt[:1].isupper()
                                    and want in text[i + 1:]):
                            apostrophe = True
                        elif coord_possessive and word in (
                                "and", "or", "nor"):
                            # Alternative reading (4484 t7 F1): a
                            # coordinated possessive — "the writers’
                            # and editors’ notes" — keeps this
                            # candidate a possessive when the term
                            # after the conjunction is itself a
                            # possessive, in EITHER form: the s-final
                            # plural ("editors’") or the singular
                            # "'s" ("publisher’s", 4484 t8 F2 — the
                            # plural-only search once required a
                            # second plural and exposed the quoted
                            # destination). authorized_targets runs
                            # both readings and treats a destination
                            # they disagree on as indeterminate: an
                            # unresolved possessive boundary never
                            # supplies a sole destination.
                            window = re.split(
                                r"[.!?\n]", nxt, maxsplit=1)[0]
                            esc = re.escape(want)
                            if re.search(
                                    r"[A-Za-z]+[sS]" + esc
                                    + r"(?=[\s,;:\x01\x02])"
                                    + r"|[A-Za-z]+" + esc
                                    + r"[sS](?=[\s,;:\x01\x02])", window):
                                apostrophe = True
                if not apostrophe:
                    want = None
            i += 1
            continue
        if ch == "`":
            j = i
            while j < n and text[j] == "`":
                j += 1
            code, quoted = j - i, True
            cur.append(text[i:j])
            i = j
            continue
        elif ch in close:
            _pi = i - 1
            while _pi >= 0 and text[_pi] in "*_~":
                _pi -= 1
            if ch == "'" and _pi >= 0 and text[_pi].isalnum():
                # Word-attached: a contraction or possessive
                # ("users' guide"), never an opening quote —
                # opening a span here once quoted every line
                # after a bare possessive (4484 t6 F2).
                quoted = True  # apostrophe: no span, still not bare
            else:
                want, quoted = close[ch], True
            cur.append(ch)
        elif ch in "”’»›":
            quoted = True  # stray closer of a quote opened earlier
            cur.append(ch)
        elif ch in "\n;":
            segs.append(("".join(cur), quoted))
            cur, quoted = [], False
        elif ch in ".!?":
            # A sentence boundary must be supported by the
            # VISIBLE text (7778 t2 F2): tag sentinels and other
            # zero-width marks render as nothing, so the boundary
            # is read from the first visible character past them.
            # Treating the sentinel itself as whitespace once
            # ended "Write target: team.<wbr>alpha." at the first
            # period and authorized the valid prefix "team" of a
            # token the user never wrote.
            _j = i + 1
            # Only ZERO-WIDTH marks are skipped (7778 t3 F3): a
            # tag gap (\x02) renders as nothing, but removed
            # element content (\x01) is VISIBLE text the parser
            # discarded — "team.<em>alpha</em>" displays
            # "team.alpha", one invalid token. Skipping \x01 once
            # let the lookahead reach the space after the element
            # and end the segment at the period, authorizing the
            # valid prefix "team". Landing on \x01 is landing on
            # discarded visible content: no boundary, and the
            # \x01 stays in the segment for the removed-content
            # check in targets_from_kept to resolve.
            while _j < n and text[_j] in (
                    "\x02\u200b\u200c\u200d\ufeff\u00ad"):
                _j += 1
            if _j == n or text[_j] in " \t\n":
                cur.append(ch)
                segs.append(("".join(cur), quoted))
                cur, quoted = [], False
            else:
                cur.append(ch)
        else:
            cur.append(ch)
        i += 1
    if cur or quoted or want is not None or code:
        segs.append(("".join(cur), quoted or want is not None or code))
    return segs


LIST_MARKER = re.compile(r"(?:[-*+]|\d{1,9}[.)])(?:[ \t]+|$)")
LIST_MARKER_CORE = re.compile(r"(?:[-*+]|\d{1,9}[.)])")
TASK_BOX = re.compile(r"\[[ xX]\](?:[ \t]+|$)")


def container_rest(line):
    """(rest, base, frames) after Markdown container prefixes:
    blockquote '>' markers and list bullets / ordered markers,
    each allowed up to three leading spaces, composed. A task box
    is consumed ONLY as part of the list item whose bullet directly
    precedes it: a standalone "[x]" (e.g. as a blockquote's whole
    content) is paragraph TEXT in CommonMark, and eating it as a
    marker once left the quoted paragraph looking closed so its
    lazy continuation read as a bare declaration (4484 F2).
    base is the column the container content starts at; frames is
    the container stack in order as (kind, content column) pairs —
    ('>', col) per quote level, ('list', col) per list level — the
    identity a fence opened on this line carries for its whole
    region. A fence opened as a list item's first content
    ('- ~~~text') once read as plain prose because the delimiter
    was not at the column-0 line start, and its indented content
    leaked out as bare text."""
    i, n, frames = 0, len(line), []
    while True:
        j, spaces = i, 0
        while j < n and line[j] == " " and spaces < 3:
            j += 1
            spaces += 1
        if j < n and line[j] == ">":
            j += 1
            if j < n and line[j] == " ":
                j += 1
            i = j
            frames.append((">", j))
            continue
        m = LIST_MARKER.match(line, j)
        if m:
            i = m.end()
            # List-item indentation is structural (CommonMark
            # §5.2): more than four spaces after the marker do not
            # widen the content column — exactly one space does,
            # and the rest is content indentation, i.e. an
            # indented code block inside the item ("-     </div>"
            # is coded literal text). Consuming every space once
            # measured that code at column 0 of the item and let
            # it end a hidden element early (4484 t8 F3).
            core = LIST_MARKER_CORE.match(line, j)
            pad = line[core.end():m.end()]
            if len(pad) > 4 and pad.strip(" ") == "" \
                    and m.end() < n:
                i = core.end() + 1
            else:
                tb = TASK_BOX.match(line, i)
                if tb:
                    i = tb.end()  # the box belongs to THIS item
            frames.append(("list", i))
            continue
        break
    return line[i:], i, frames


def fence_run(line):
    """(char, length, rest, column, base, frames) of a fence
    delimiter at the (container-stripped) line start — a run of
    >=3 backticks or tildes — or None. column is the delimiter's
    column (a tab counts four); base is its container-content
    column; frames is the container stack it opens in. Only for
    OPENING a fence: inside one, closes_fence decides, because
    stripping whatever containers a line carries would let a
    marker first appearing inside the fence close it early."""
    rest, base, frames = container_rest(line)
    k, column = 0, base
    while k < len(rest) and rest[k] in " \t":
        column += 4 if rest[k] == "\t" else 1
        k += 1
    if column - base > 3:
        # Four or more columns past the container content is
        # indented CODE, not a fence (CommonMark allows at most
        # three): accepting it as an opener once let the REAL
        # opener on the next line close the imaginary fence and
        # exposed the fenced example as bare prose (4484 F2).
        return None
    s = rest[k:]
    if not s or s[0] not in "`~":
        return None
    j = 0
    while j < len(s) and s[j] == s[0]:
        j += 1
    return (s[0], j, s[j:], column, base, frames) if j >= 3 else None


def consume_frames(line, frames):
    """Index just past the opening container frames, in order, or
    None when the line cannot be inside that container at all: a
    '>' frame must repeat its marker, a list frame is plain
    indentation up to its content column. This is the ONE test of
    container membership — closing a fence and detecting that its
    container has ended are the same question asked of the same
    frames, never of whatever prefixes a later line carries."""
    i, n = 0, len(line)
    for kind, col in frames:
        if kind == ">":
            j, spaces = i, 0
            while j < n and line[j] == " " and spaces < 3:
                j += 1
                spaces += 1
            if j >= n or line[j] != ">":
                return None
            j += 1
            if j < n and line[j] == " ":
                j += 1
            i = j
        elif col > i:
            if line[i:col].strip(" "):
                return None
            i = col
    return i


def closes_fence(line, fence):
    """True iff line is the closing delimiter of fence
    (char, opening length, opening frames), in the SAME container
    the fence opened in — the fenced region is otherwise opaque.
    The line is consumed through the opening frames only (see
    consume_frames); after those frames the delimiter itself must
    follow within three columns, same character, run at least as
    long, nothing but whitespace after. A list/blockquote marker
    that was not an opening frame is literal content ('- ~~~'
    inside a top-level fence closed it early when the line was
    container-stripped afresh), and a delimiter indented past
    three columns is content too. A line that cannot be
    established as the closer leaves the fence open; an
    unterminated fence quotes the rest of the turn."""
    char, length, frames = fence
    i = consume_frames(line, frames)
    if i is None:
        return False
    n = len(line)
    column = 0
    while i < n and line[i] in " \t":
        column += 4 if line[i] == "\t" else 1
        i += 1
    if column > 3 or i >= n or line[i] != char:
        return False
    j = i
    while j < n and line[j] == char:
        j += 1
    # Only space/tab may trail a closing delimiter: a U+00A0 tail
    # is literal content in CommonMark, and Python's bare strip()
    # once accepted it as a closer, exposing the fenced example
    # on the next line (4484 t3 F2). "\r" is CRLF line residue.
    return j - i >= length and not line[j:].strip(" \t\r")


HEADING_RE = re.compile(r" {0,3}#{1,6}(?:[ \t]|$)")
THEMATIC_RE = re.compile(r" {0,3}([-*_])(?:[ \t]*\1){2,}[ \t]*$")
LIST_START_RE = re.compile(
    r" {0,3}(?:[-*+]|\d{1,9}[.)])(?:[ \t]+\S|[ \t]*$)")


def para_interrupt(line):
    """True iff a bare line UNAMBIGUOUSLY starts a new block instead
    of lazily continuing the preceding (possibly quoted) paragraph:
    an ATX heading, a thematic break, or a real list item. That is
    the whole list. A standalone checklist box ("[x] ..." with no
    bullet) is not a list in CommonMark, and a setext-looking line
    ("===", "--") is paragraph continuation text — a thematic
    "---" is caught above — so neither interrupts: classifying
    either as an interrupt once ended blockquote tracking while the
    lines that followed were still inside the quoted paragraph,
    and its declaration selected a write destination. Fences and
    quotes are recognized by their own paths before this is
    consulted; anything else ambiguous resolves to continuation
    (quoted), never to a bare declaration."""
    return bool(HEADING_RE.match(line) or THEMATIC_RE.match(line)
                or LIST_START_RE.match(line))


def md_blank(line):
    """Markdown blank line: spaces and tabs only ("\r" is CRLF
    residue). A line holding only U+00A0 is paragraph TEXT in
    CommonMark; Python's bare strip() once read it as blank and
    ended a blockquote — and an HTML block — one line early,
    exposing the quoted declaration after it (4484 t3 F2).
    Structural whitespace in this parser is space/tab throughout:
    a marker joined by anything else is not structural."""
    return not line.strip(" \t\r")


def leaves_para_open(rest):
    """True iff quoted content may leave a paragraph open that the
    bare lines after it lazily continue. Only an ATX heading and a
    thematic break unambiguously leave none open; every other
    non-blank content — plain text, a list item's text, a
    setext-looking line read as paragraph text ("> ===" opens a
    paragraph the next bare line continues) — is treated as
    leaving one open, so ambiguity resolves to quoted."""
    return not md_blank(rest) and not (
        HEADING_RE.match(rest) or THEMATIC_RE.match(rest))


# CommonMark HTML-block condition-6 tag names: a top-level line
# opened by one of these (or its closing tag) is an established raw
# block; an element it opens keeps its scope to its own closing
# tag (see HTML_VOID_TAGS), a scopeless block runs to the next
# blank line. A line opened by any OTHER
# tag (<kbd>, <span>, ...) is inline HTML in paragraph content —
# treating it as a block once discarded the genuine declaration
# after it and erased its conflict with an acked attach (4484 t2
# F1). Raw HTML the parser does not establish at top level —
# inline-tag lines, raw tags inside containers, mid-line comment
# or raw-text openers — is indeterminate (None), never empty-set:
# destination binding requires an unambiguous plain declaration.
HTML_BLOCK_TAGS = {
    "address", "article", "aside", "base", "basefont", "blockquote",
    "body", "caption", "center", "col", "colgroup", "dd", "details",
    "dialog", "dir", "div", "dl", "dt", "fieldset", "figcaption",
    "figure", "footer", "form", "frame", "frameset", "h1", "h2",
    "h3", "h4", "h5", "h6", "head", "header", "hr", "html", "iframe",
    "legend", "li", "link", "main", "menu", "menuitem", "nav",
    "noframes", "ol", "p", "param", "search", "section", "summary",
    "table", "tbody", "td", "tfoot", "th", "thead", "title", "tr",
    "track", "ul"}
HTML_TAG_OPEN = re.compile(
    r" {0,3}</?([A-Za-z][A-Za-z0-9-]*)(?:[ \t/>]|$)")
HTML_RAW_OPEN = re.compile(
    r"<(pre|script|style|textarea)(?:[ \t>]|$)", re.IGNORECASE)
# Void elements among the block tags open no scope: their block
# still ends at the next blank line. Every other block element
# keeps its scope until its OWN closing tag — a blank line ends
# only the Markdown raw block, and ending the element's scope
# there once exposed a declaration still inside a hidden <div>
# or an HTML <blockquote> in the rendering (4484 t3 F1).
HTML_VOID_TAGS = {
    "base", "basefont", "col", "frame", "hr", "link", "param",
    "track"}


# Elements whose content HTML reads as raw/RCDATA text: only the
# element's own end tag is markup inside them.
HTML_RAW_TEXT_TAGS = {"script", "style", "textarea", "title"}
# Every void element opens no scope, block or inline (the block
# subset above, plus the remaining HTML void elements).
HTML_ALL_VOID_TAGS = HTML_VOID_TAGS | {
    "area", "br", "embed", "img", "input", "meta", "source", "wbr"}


def html_scan_state():
    """Tokenizer state carried across the lines of one element
    scope: an open comment, an unfinished tag (with a quoted
    attribute value in progress), or raw-text content each survive
    a line boundary exactly as the scope itself does."""
    return {"comment": False, "tag": None, "quote": None, "raw": None}


def html_tag_events(line, state):
    """(name, closing) for each REAL tag token completed on this
    line. Only actual start/end tokens count: tag-shaped text
    inside an HTML comment, a quoted attribute value, or raw-text
    element content is data, never markup — counting it (a regex
    over the raw line) once let a comment mentioning "</div>" end
    a hidden element early and a comment mentioning "<div>" hold
    it open past its real closing tag, each time changing the
    selected destination (4484 t4 F2). A "<" not followed by a
    letter-led tag name terminated by whitespace, "/", ">" or
    end-of-line is literal text (a comparison, an autolink), never
    a token. An unfinished tag/comment/raw span continues in
    state, so a token split across lines still counts once."""
    events, i, n = [], 0, len(line)
    lowered = None
    while i < n:
        if state["comment"]:
            j = line.find("-->", i)
            if j < 0:
                break
            state["comment"], i = False, j + 3
            continue
        if state["raw"] is not None:
            needle = "</" + state["raw"]
            if lowered is None:
                lowered = line.lower()
            pos = i
            while True:
                pos = lowered.find(needle, pos)
                if pos < 0 or pos + len(needle) >= n \
                        or lowered[pos + len(needle)] in " \t/>":
                    break
                pos += 1
            if pos < 0:
                break
            state["raw"], i = None, pos
            continue
        if state["tag"] is not None:
            ch = line[i]
            if state["quote"] is not None:
                if ch == state["quote"]:
                    state["quote"] = None
            elif ch in "\"'":
                state["quote"] = ch
            elif ch == ">":
                tag, state["tag"] = state["tag"], None
                if tag["name"]:
                    events.append((tag["name"], tag["closing"]))
                    if not tag["closing"] \
                            and tag["name"] in HTML_RAW_TEXT_TAGS:
                        state["raw"] = tag["name"]
            i += 1
            continue
        if line.startswith("<!--", i):
            state["comment"], i = True, i + 4
            continue
        if line[i] == "<":
            j, closing = i + 1, False
            if j < n and line[j] == "/":
                closing, j = True, j + 1
                while j < n and line[j] in " \t":
                    j += 1
            if j < n and line[j].isalpha():
                k = j
                while k < n and (line[k].isalnum() or line[k] == "-"):
                    k += 1
                if k < n and line[k] not in " \t/>":
                    i += 1  # "<https:..>", "<b)" — literal, not a tag
                    continue
                state["tag"] = {"name": line[j:k].lower(),
                                 "closing": closing}
                i = k
                continue
            if not closing and j < n and line[j] in "!?":
                state["tag"] = {"name": None, "closing": False}
                i = j + 1
                continue
        i += 1
    return events


def html_delta(line, tag, state):
    """Net depth change for <tag> on this line under html_tag_events
    tokenization (same-tag opens nest, the balancing close ends
    the scope; comments, attribute values and raw text move
    nothing — 4484 t4 F2)."""
    return sum(1 if not closing else -1
               for name, closing in html_tag_events(line, state)
               if name == tag)


def strip_code_spans(line, span):
    """The line with backtick code-span content blanked, for inline
    HTML scanning ONLY: a "<div>" inside a code span is literal
    text in the rendering and opens no element. span is a one-key
    dict carrying an unmatched opening run's length across lines
    (a span closes only on a run of exactly its length, as in
    split_unquoted); "\\`" and "\\<" escapes are literal too."""
    out, i, n = [], 0, len(line)
    while i < n:
        if span["run"]:
            if line[i] == "`":
                j = i
                while j < n and line[j] == "`":
                    j += 1
                if j - i == span["run"]:
                    span["run"] = 0
                i = j
            else:
                i += 1
            continue
        if line[i] == "\\" and i + 1 < n and line[i + 1] in "`<":
            out.append("  ")
            i += 2
            continue
        if line[i] == "`":
            j = i
            while j < n and line[j] == "`":
                j += 1
            span["run"], i = j - i, j
            out.append(" ")
            continue
        out.append(line[i])
        i += 1
    return "".join(out)


def indent_columns(line):
    """Visual column after the leading whitespace run: a tab
    advances to the next multiple of four, so a space followed by
    a tab is four columns (an indented code block) even though it
    is neither four literal spaces nor a leading tab (4484 t2 F2)."""
    col = 0
    for ch in line:
        if ch == " ":
            col += 1
        elif ch == "\t":
            col += 4 - col % 4
        else:
            break
    return col


def inline_apply(events, stack):
    """Fold tag events into the open-inline-element stack; True iff
    a closing tag matched nothing on it (a stray close — the
    element extent this line belongs to was never established).
    A close pops through its matching open, tolerating the
    mis-nesting renderers recover from; void opens never push."""
    stray = False
    for name, closing in events:
        if closing:
            if name in stack:
                while stack:
                    if stack.pop() == name:
                        break
            else:
                stray = True
        elif name not in HTML_ALL_VOID_TAGS:
            stack.append(name)
    return stray


REMOVED_CONTENT = "\x01"  # marks dropped element content in
# kept outside text (4484 t6 F1): a candidate sentence carrying
# it was assembled around removed words and can never authorize
TAG_GAP = "\x02"  # marks where a tag token stood in kept outside
# text (7778 F4): a tag is not whitespace — "<wbr>" contributes no
# space to the rendering — so it leaves this mark, never a plain
# space. targets_from_kept may read it as a separator only after
# proving the declaration keyword's own whitespace is intact in
# the source: a mark inside that span is indeterminate.

# Quotation characters and the character references that render
# as them (4484 t7 F2): "&ldquo;" IS the opening quote in the
# rendering, and a quote character inside dropped element content
# still opens a quotation over the lines after the element.
# Stripping must never make either disappear before destination
# parsing — quote boundaries are preserved/decoded, everything
# else about the removed or referenced text is untouched.
QUOTE_CHARS = "'\"‘’“”«»‹›„‚"
# Character references are decoded through the STANDARD entity
# table (html.unescape), never an enumerated name list: the list
# once missed &OpenCurlyDoubleQuote;/&CloseCurlyDoubleQuote;,
# which render as exactly the tested curly quotes, and the
# quotation they formed supplied a destination (4484 t8 F2).
# Only a reference decoding to a single quotation character is
# a quote reference; every other reference stays untouched.
QUOTE_ENTITY = re.compile(
    r"&(?:[A-Za-z][A-Za-z0-9]+|#[0-9]+|#[xX][0-9A-Fa-f]+);")


def quote_entity_char(ref):
    import html as _html_refs
    decoded = _html_refs.unescape(ref)
    return decoded if len(decoded) == 1 and decoded in QUOTE_CHARS \
        else None


def decode_quote_entities(text):
    return QUOTE_ENTITY.sub(
        lambda m: quote_entity_char(m.group(0)) or m.group(0), text)


def dropped_quote_skeleton(line, start, end, ch):
    """A quotation character preserved from dropped element
    content, with the SOURCE neighbours that classify it: an
    apostrophe is a contraction, a possessive, or a quote
    boundary only together with the letters around it, and
    keeping the apostrophe while discarding those letters once
    reversed both directions of the destination decision — an
    emphasized "don't" opened a quotation over a genuine
    declaration when bare and closed a real quotation around an
    example when quoted (4484 t8 F1). Apostrophe/emphasis
    interplay must never change a candidate's kind, so the
    preserved mark carries a word tail (a filler letter plus the
    actual preceding letter, preserving s-finality) when the
    source letter precedes it, the actual following letter when
    one follows, and — for an s-final possessive candidate — the
    following word inside the same dropped run, which is what
    split_unquoted weighs. start/end bracket the mark in the
    source (one character, or a character reference)."""
    if ch not in ("'", "’"):
        return ch
    # Neighbours are read THROUGH an adjacent inline tag: in
    # "<em>don</em>'t" and "don<em>'t</em>" the letters that make
    # the mark a contraction sit on the tag's far side, and the
    # rendering joins them exactly as if no tag stood there.
    before = line[:start]
    while before.endswith(">"):
        lt = before.rfind("<")
        if lt < 0 or not re.fullmatch(
                r"</?[A-Za-z][^>]*>", before[lt:]):
            break
        before = before[:lt]
    # Emphasis markers are not the word boundary either (7778 F3):
    # "*users*’" classifies by its s-final letter, not the "*".
    before = before.rstrip("*_~")
    prev = before[-1] if before else ""
    after = end
    m_tag = re.match(r"</?[A-Za-z][^>]*>", line[after:])
    if m_tag:
        after += m_tag.end()
    nxt = line[after] if after < len(line) else ""
    out = "a" + prev if prev.isalnum() else ""
    out += ch
    if nxt.isalnum():
        out += nxt
    elif prev in "sS":
        j = after
        while j < len(line) and line[j] in " \t":
            j += 1
        k = j
        while k < len(line) and line[k].isalnum():
            k += 1
        if k > j:
            out += " " + line[j:k]
    return out


def inline_outside_text(line, state, stack, span):
    """(outside, stray, saw_markup): the prose of this line that is
    OUTSIDE every inline HTML element, tokenizing tags exactly as
    html_tag_events does (comments, quoted attribute values and
    raw-text content hold no tags; backtick code spans hold
    literal text) and folding them into stack as it goes. Markup
    processing must be information-preserving for everything
    outside the element: discarding a markup-bearing line whole
    once erased the competing declaration after a closed <kbd>
    (letting an acked attach stand over it) and the quotation
    mark opened before the element (exposing the quoted
    declaration on the next line) — 4484 t5 F1. Only element
    CONTENT is example material and drops; tags themselves leave
    one TAG_GAP mark, so words the markup separated stay
    separated without synthesizing source whitespace (7778 F4).
    Dropped content leaves REMOVED_CONTENT instead: joining the
    fragments around it once turned a negated candidate
    ("<strong>not</strong>" between the label and the name) and
    an unresolved "<em>or team-notes</em>" choice into a plain
    authorization the rendered text never made (4484 t6 F1)."""
    out, i, n = [], 0, len(line)

    def note_drop():
        if not out or out[-1] != REMOVED_CONTENT:
            out.append(REMOVED_CONTENT)
    stray = False
    lowered = None
    saw = bool(stack) or state["tag"] is not None \
        or state["comment"] or state["raw"] is not None
    while i < n:
        if state["comment"]:
            j = line.find("-->", i)
            if j < 0:
                note_drop()
                break
            note_drop()
            state["comment"], i = False, j + 3
            continue
        if state["raw"] is not None:
            needle = "</" + state["raw"]
            if lowered is None:
                lowered = line.lower()
            pos = i
            while True:
                pos = lowered.find(needle, pos)
                if pos < 0 or pos + len(needle) >= n \
                        or lowered[pos + len(needle)] in " \t/>":
                    break
                pos += 1
            if pos < 0:
                note_drop()
                break
            if pos > i:
                note_drop()
            state["raw"], i = None, pos
            continue
        if state["tag"] is not None:
            ch = line[i]
            if state["quote"] is not None:
                if ch == state["quote"]:
                    state["quote"] = None
            elif ch in "\"'":
                state["quote"] = ch
            elif ch == ">":
                tag, state["tag"] = state["tag"], None
                if tag["name"]:
                    if inline_apply(
                            [(tag["name"], tag["closing"])], stack):
                        stray = True
                    if not tag["closing"] \
                            and tag["name"] in HTML_RAW_TEXT_TAGS:
                        state["raw"] = tag["name"]
                out.append(TAG_GAP)
            i += 1
            continue
        if span["run"]:
            if line[i] == "`":
                j = i
                while j < n and line[j] == "`":
                    j += 1
                if not stack:
                    out.append(line[i:j])
                else:
                    note_drop()
                if j - i == span["run"]:
                    span["run"] = 0
                i = j
            else:
                if not stack:
                    out.append(line[i])
                else:
                    note_drop()
                i += 1
            continue
        if line[i] == "\\" and i + 1 < n and line[i + 1] in "`<":
            if not stack:
                out.append(line[i:i + 2])
            else:
                note_drop()
            i += 2
            continue
        if line[i] == "`":
            j = i
            while j < n and line[j] == "`":
                j += 1
            span["run"] = j - i
            if not stack:
                out.append(line[i:j])
            else:
                note_drop()
            i = j
            continue
        if line.startswith("<!--", i):
            state["comment"], i, saw = True, i + 4, True
            continue
        if line[i] == "<":
            j, closing = i + 1, False
            if j < n and line[j] == "/":
                closing, j = True, j + 1
                while j < n and line[j] in " \t":
                    j += 1
            if j < n and line[j].isalpha():
                k = j
                while k < n and (line[k].isalnum() or line[k] == "-"):
                    k += 1
                if k < n and line[k] not in " \t/>":
                    if not stack:
                        out.append(line[i])
                    else:
                        note_drop()
                    i += 1  # "<https:..>", "<b)" — literal
                    continue
                state["tag"] = {"name": line[j:k].lower(),
                                 "closing": closing}
                i, saw = k, True
                continue
            if not closing and j < n and line[j] in "!?":
                state["tag"] = {"name": None, "closing": False}
                i, saw = j + 1, True
                continue
        if not stack:
            # An apostrophe immediately after a tag ("<em>don</em>'t")
            # still belongs to the word the tag split: its
            # classifying letters were dropped with the element, so
            # it too is kept as a source-classified skeleton.
            if line[i] in ("'", "’") and i > 0 and line[i - 1] == ">":
                out.append(dropped_quote_skeleton(
                    line, i, i + 1, line[i]))
            else:
                out.append(line[i])
        else:
            # A quotation boundary inside dropped content is not
            # content: it scopes the lines after the element, so
            # it survives the drop (as its decoded character when
            # written as a reference) — 4484 t7 F2. It survives
            # WITH its classifying source neighbours: an
            # apostrophe stripped of its letters could open or
            # close a quotation the source never made (4484 t8 F1,
            # see dropped_quote_skeleton).
            m_ent = QUOTE_ENTITY.match(line, i) \
                if line[i] == "&" else None
            ent_ch = quote_entity_char(m_ent.group(0)) \
                if m_ent else None
            if ent_ch:
                note_drop()
                out.append(dropped_quote_skeleton(
                    line, i, m_ent.end(), ent_ch))
                i = m_ent.end()
                continue
            note_drop()
            if line[i] in QUOTE_CHARS:
                out.append(dropped_quote_skeleton(
                    line, i, i + 1, line[i]))
        i += 1
    if stack or state["tag"] is not None or state["comment"] \
            or state["raw"] is not None:
        # The line ends inside an element (or unfinished
        # markup): its trailing sentence continues into removed
        # content on later lines, so it intersects the removal
        # even when no content dropped on THIS line yet.
        note_drop()
    return "".join(out), stray, saw


def authorized_targets(text):
    # Fenced/indented code and blockquoted material are quoted. A
    # fence is opaque in the container it opened in: it closes only
    # via closes_fence — the SAME character, a run at least as long
    # as the opener, nothing but whitespace after it, at most three
    # columns past its container content, reached through the
    # OPENING frames alone. Toggling on any triple-backtick prefix
    # once let a tilde fence through entirely and closed a
    # four-backtick fence at the example inside it; an lstripped
    # check once treated a four-space-indented ~~~ inside a fence
    # as its closer; and re-stripping containers line by line once
    # let a list/blockquote marker first appearing INSIDE a fence
    # ("- ~~~") close it early. A fence also ENDS with its
    # container: a line inside it that consume_frames cannot place
    # in the opening frames (a blank or unmarked line inside a
    # blockquote fence, an unindented line inside a list fence) is
    # a container boundary. Keeping the fence open across it once
    # missed the NEXT fence's opener and read that fence's literal
    # "> ~~~" line as this fence's closer, exposing the example
    # after it. The boundary's other side cannot be re-established
    # here — a later line might be bare prose, a new fence's
    # content, or a resumed quote — so the parse is INDETERMINATE
    # (None, distinct from "no declaration"): the caller allows
    # outright, because a declaration this text may contain cannot
    # be ruled out as conflicting with an acknowledged attach
    # destination either. Returning an empty set once erased a
    # genuine declaration that preceded the ambiguity and let the
    # attach binding stand alone against it (4484 F1). Established
    # top-level raw HTML blocks are quoted material too (4484 F2):
    # pre/script/style/textarea and any block element run to their
    # own closing tag — across blank lines, which end only the raw
    # block, never the element (4484 t3 F1) — a comment to "-->",
    # a scopeless block-tag block to the next blank line. Element
    # depth counts real tag TOKENS only (html_tag_events): tag
    # names inside comments, attribute values, or raw text move
    # nothing, in either direction (4484 t4 F2). An INLINE element
    # opened mid-line in prose (<code> opened before a line break)
    # likewise carries its scope across lines (inline_stack) until
    # its balancing close — the lines it spans are example
    # material never a plain declaration — and a paragraph break
    # inside that extent is indeterminate, since whether the
    # element survives it cannot be established here (4484 t4 F3).
    # Raw HTML
    # in ANY other context is indeterminate the
    # same way (4484 t2 F1/F2, see HTML_BLOCK_TAGS): one
    # conservative rule — destination binding requires an
    # unambiguous PLAIN declaration, and anything HTML-wrapped,
    # hidden, or preformatted in a context this parser does not
    # establish resolves to allow, never to an empty set.
    # Quoted PARAGRAPHS quote onward too
    # (quote_para): Markdown laziness continues a blockquote
    # paragraph on following lines that repeat no '>', so an
    # unmarked continuation line is quoted material whether or not
    # a later line resumes the '>' — dropping only the '>' lines
    # once let the middle line of a three-line quote authorize.
    # Laziness ends at a blank line (a separate paragraph after the
    # quote is bare again), a fence, or a line that unambiguously
    # interrupts a paragraph (para_interrupt: heading, thematic
    # break, real list item — never a standalone "[x]" box or a
    # setext-looking line, which CommonMark keeps inside the
    # quoted paragraph); chain lines stay quoted while they
    # continue it.
    kept, fence = [], None  # fence: (char, opening length, frames)
    html = None  # raw-HTML block: "scoped" (html_stack holds every
    # element still open — tracking only the first tag's depth once
    # lost a <div hidden> opened after a closed <h2> on the same
    # line, 4484 t5 F2), "comment" to "-->", or "" (a block holding
    # no open element) to the next blank line
    html_stack = []
    html_state = None  # html_tag_events state for the scoped block
    html_pending = False  # scoped element's opening TOKEN is split
    # across lines: counted in depth only when its ">" completes it
    html_md = False  # a blank line ended the raw block: Markdown
    # (code spans, fences) resumes inside the still-open element
    html_raw = False  # condition-1 element (pre/script/...): no
    # Markdown resumes inside it at any blank line
    html_fence = None  # Markdown fence open inside the element
    html_span = {"run": 0}  # code span open inside the element
    html_para = False  # a Markdown paragraph is open inside the
    # element: indented lines continue it, they are not code

    def scoped_open(line):
        """(state, stack, pending) for an established block's
        opening line: EVERY element it leaves open, not only the
        first tag's own depth."""
        state = html_scan_state()
        stack = []
        inline_apply(html_tag_events(line, state), stack)
        pending = state["tag"] is not None \
            and state["tag"]["name"] \
            and not state["tag"]["closing"]
        return state, stack, pending

    def comment_suffix(suffix):
        """(kind, state, stack, pending) for markup after a comment
        closes on the same line ("<!-- example --> <div hidden>"):
        the comment ends there, but the rest of the line is still
        markup, and discarding the line whole once lost the hidden
        element it opened (4484 t7 F3). kind is "scoped" when the
        suffix leaves an element open, "comment" when it leaves a
        SECOND comment open ("<!-- Heading --> <!--": ignoring
        that open-comment state once exposed the second comment's
        content, 4484 t8 F3 — unfinished comment state is part of
        the hidden region's structure and persists across lines),
        "indeterminate" on a stray closing tag (scope cannot be
        established), else "none"."""
        state = html_scan_state()
        stack = []
        stray = inline_apply(html_tag_events(suffix, state), stack)
        pending = state["tag"] is not None \
            and state["tag"]["name"] \
            and not state["tag"]["closing"]
        if stray:
            return "indeterminate", state, stack, pending
        if stack or pending:
            return "scoped", state, stack, pending
        if state["comment"]:
            return "comment", state, stack, pending
        return "none", state, stack, pending
    inline_stack = []  # inline elements open across prose lines
    inline_state = html_scan_state()
    code_span = {"run": 0}  # unmatched backtick run, for scanning
    quote_para = False  # last quoted block was a paragraph, unbroken
    for line in text.split("\n"):
        if fence is not None:
            if closes_fence(line, fence):
                fence, quote_para = None, False
                continue
            if fence[2] and consume_frames(line, fence[2]) is None:
                # The fence's container ended without a closer in
                # it: what follows cannot be classified. This is
                # indeterminate (None), NOT an empty declaration
                # set (4484 F1).
                return None
            continue
        if html is not None:
            if html == "comment":
                # A comment block runs to "-->", across any blank
                # lines — ending it at a blank once exposed a
                # hidden declaration after it (4484 t2 F2). Markup
                # after the close on the same line still scopes
                # (4484 t7 F3, see comment_suffix).
                if "-->" in line:
                    html = None
                    kind, c_state, c_stack, c_pending = \
                        comment_suffix(line.split("-->", 1)[1])
                    if kind == "indeterminate":
                        return None
                    if kind == "comment":
                        html = "comment"
                    if kind == "scoped":
                        html = "scoped"
                        html_stack, html_state = c_stack, c_state
                        html_pending = c_pending
                        html_md = html_para = False
                        html_raw = any(
                            t in ("pre", "script", "style",
                                  "textarea") for t in html_stack)
                        html_fence, html_span["run"] = None, 0
            elif html:
                # Element scope: opens nest on html_stack, only the
                # balancing closes end it — a blank line ends the
                # raw block but not the element (4484 t3 F1). Depth
                # moves on real tag tokens only: a tag name inside
                # a comment, an attribute value, or raw text is
                # data and moves nothing (4484 t4 F2). Once that
                # blank line has ended the raw block, Markdown
                # resumes inside the element, so a tag name inside
                # a code span or fence there is literal text too —
                # a backticked "</div>" once ended a hidden element
                # the rendering kept open (4484 t5 F2). Inside a
                # condition-1 element (or a nested <pre>) no
                # Markdown resumes and tokens stay raw.
                if html_fence is not None:
                    if closes_fence(line, html_fence):
                        html_fence = None
                    continue
                if md_blank(line):
                    if not html_raw:
                        html_md = True
                    html_para = False
                    html_span["run"] = 0
                    continue
                scan = line
                if html_md and "pre" not in html_stack \
                        and html_state["raw"] is None \
                        and not html_state["comment"] \
                        and html_state["tag"] is None:
                    # Markdown structure inside the element is
                    # measured in its container: a blockquote's
                    # indented code line (">     </div>") is code
                    # relative to the quote's content column, and
                    # a container-only line (">") is the blank
                    # line that leaves no paragraph open there —
                    # measuring the raw line once consumed the
                    # coded closer as markup (4484 t7 F3).
                    rest_c, _base_c, frames_c = container_rest(line)
                    if frames_c and md_blank(rest_c):
                        html_para = False
                        continue
                    if indent_columns(rest_c) >= 4 and not html_para \
                            and not html_span["run"]:
                        # Indented code block (no paragraph open):
                        # its tag-shaped lines are literal text,
                        # exactly as in a fence — consuming them
                        # once ended a hidden element at a coded
                        # "</div>" example (4484 t6 F3, t7 F3).
                        continue
                    run = fence_run(line)
                    if run is not None:
                        html_fence = (run[0], run[1], run[5])
                        html_para = False
                        continue
                    scan = strip_code_spans(line, html_span)
                events = html_tag_events(scan, html_state)
                if html_md:
                    html_para = leaves_para_open(
                        container_rest(line)[0])
                inline_apply(events, html_stack)
                if events:
                    # The first token completed after a split
                    # opener is that opener itself (tag state is
                    # consumed before any new token can start).
                    html_pending = False
                if not html_stack and not html_pending \
                        and html_state["tag"] is None:
                    # An element balanced on a line that also
                    # opens a comment ("</div> <!--") ends the
                    # element, not the hidden region: the open
                    # comment scopes onward to its "-->" (4484
                    # t8 F3).
                    html = "comment" if html_state["comment"] \
                        else None
                    html_state = None
                    html_md = html_raw = False
                    html_fence, html_span["run"] = None, 0
            elif not html:
                if md_blank(line):
                    # The blank ends the block, never an open
                    # comment inside it ("<h2>x</h2> <!--", then
                    # a blank): unfinished comment state persists
                    # (4484 t8 F3).
                    if html_state is not None \
                            and html_state["comment"]:
                        html, html_state = "comment", None
                    else:
                        html = None
                        kept.append(line)  # blank ends the block
                else:
                    # A scopeless raw block runs to its blank
                    # line, but an element OPENED on a later
                    # line of the block ("<div hidden>" after a
                    # closed "<h2>Example</h2>") scopes from
                    # there — skipping such lines untracked once
                    # exposed the hidden declaration after the
                    # blank line (4484 t6 F3).
                    events = html_tag_events(line, html_state)
                    inline_apply(events, html_stack)
                    pending = html_state["tag"] is not None \
                        and html_state["tag"]["name"] \
                        and not html_state["tag"]["closing"]
                    if html_stack or pending:
                        html, html_pending = "scoped", pending
                        html_md, html_para = False, False
                        html_raw = any(
                            t in ("pre", "script", "style",
                                  "textarea") for t in html_stack)
                        html_fence, html_span["run"] = None, 0
            continue
        if inline_stack or inline_state["tag"] is not None \
                or inline_state["comment"] \
                or inline_state["raw"] is not None:
            # Inside an inline element (or an unfinished inline
            # tag) opened in earlier prose: example material until
            # the balancing close. A paragraph break here leaves
            # the extent unestablished — indeterminate, never a
            # silently dropped genuine declaration (4484 t4 F3).
            if md_blank(line):
                return None
            # Only the element's content drops: prose after the
            # balancing close on this same line is outside text
            # and survives (4484 t5 F1).
            outside, _stray, _saw = inline_outside_text(
                line, inline_state, inline_stack, code_span)
            kept.append(outside)
            quote_para = False
            continue
        run = fence_run(line)
        if run is not None:
            # A fence with an info-bearing backtick delimiter whose
            # info itself names a target still only OPENS a fence.
            fence, quote_para = (run[0], run[1], run[5]), False
            continue
        if re.match(r" {0,3}<!--", line):
            # Established top-level comment block: hidden material
            # to its "-->" (or this line alone when it closes here).
            # Markup after a same-line close still scopes (4484 t7
            # F3, see comment_suffix).
            if "-->" not in line:
                html = "comment"
            else:
                kind, c_state, c_stack, c_pending = \
                    comment_suffix(line.split("-->", 1)[1])
                if kind == "indeterminate":
                    return None
                if kind == "comment":
                    html = "comment"
                if kind == "scoped":
                    html, html_stack, html_state = \
                        "scoped", c_stack, c_state
                    html_pending, html_md, html_para = \
                        c_pending, False, False
                    html_raw = any(
                        t in ("pre", "script", "style",
                              "textarea") for t in html_stack)
                    html_fence, html_span["run"] = None, 0
            quote_para = False
            continue
        m_html = re.match(
            r" {0,3}<(pre|script|style|textarea)(?:[ \t>]|$)",
            line, re.IGNORECASE)
        if m_html:
            state, stack, pending = scoped_open(line)
            if stack or pending:
                html, html_stack, html_state = "scoped", stack, state
                html_pending, html_raw, html_md = pending, True, False
                html_fence, html_span["run"] = None, 0
            quote_para = False
            continue
        m_gen = HTML_TAG_OPEN.match(line)
        if m_gen and m_gen.group(1).lower() in HTML_BLOCK_TAGS:
            tag = m_gen.group(1).lower()
            # An opening non-void element carries its scope to the
            # balancing close; a closing tag, a void element, or an
            # element already balanced on this line opens none, and
            # its block ends at the next blank line as before. The
            # opening line is tokenized like every scoped line, so
            # a tag name in its attribute values or a same-line
            # comment moves no depth (4484 t4 F2).
            # Every element this line leaves open scopes what
            # follows, not only the first tag: "<h2>Example</h2>"
            # is balanced, but the "<div hidden>" after it on the
            # same line is not, and tracking the heading's depth
            # alone once lost it (4484 t5 F2). An opening token
            # split across lines ("<div" at end of line) has
            # emitted no event yet but scopes just the same
            # (pending). A line leaving nothing open — a void
            # element, a lone closing tag, everything balanced —
            # is a scopeless block to the next blank line.
            state, stack, pending = scoped_open(line)
            if stack or pending:
                html, html_stack, html_state = "scoped", stack, state
                html_pending, html_raw, html_md = pending, False, False
                html_fence, html_span["run"] = None, 0
            else:
                html, html_stack, html_state = "", [], state
            quote_para = False  # established HTML block
            continue
        if md_blank(line):
            quote_para = False
            kept.append(line)
            continue
        if indent_columns(line) >= 4:
            # Indented code where no paragraph is open; inside an
            # unbroken quoted paragraph it is lazy paragraph text.
            # Either way quoted, and it neither opens nor ends one.
            continue
        rest, _base, frames = container_rest(line)
        if (rest.lstrip(" \t").startswith("<") or "<!--" in line
                or HTML_RAW_OPEN.search(line)):
            # Raw HTML outside an established top-level block: an
            # inline-tag line (paragraph content the old generic
            # match mistook for a block start, discarding the
            # genuine declaration after it — 4484 t2 F1), a raw tag
            # inside a list/quote container (<pre> in a list item
            # supplied a destination — 4484 t2 F2), or a mid-line
            # comment/raw-text opener. None of these contexts is
            # established here, so the parse is INDETERMINATE —
            # never an empty set an acked attach could stand on.
            return None
        if any(kind == ">" for kind, _col in frames):
            # Quoted material. The paragraph it leaves open (if its
            # innermost content is paragraph text) lazily absorbs
            # the bare lines that follow it.
            quote_para = leaves_para_open(rest)
            continue
        if quote_para and not para_interrupt(line):
            continue  # lazy continuation of the quoted paragraph
        quote_para = False
        # A prose line bearing inline HTML keeps its OUTSIDE prose:
        # a declaration after a closed element on the same line,
        # and any quotation boundary opened outside the element,
        # must survive markup processing, while element content
        # stays example material and an element left open carries
        # its scope to following lines (4484 t4 F3, t5 F1). A
        # closing tag for an element never opened here leaves the
        # extent unestablished: indeterminate.
        outside, stray, saw = inline_outside_text(
            line, inline_state, inline_stack, code_span)
        if stray:
            return None
        kept.append(outside if saw else line)
    def targets_from_kept(coord_possessive=False):
        # Character-reference quotes render as quotes (4484 t7
        # F2): decode ONLY those references before splitting, so
        # the quote tracker sees the boundaries the reader sees
        # while the declaration itself must still be intact plain
        # text in the source (a reference inside it decodes to a
        # quote character and is rejected as quoted below).
        joined = decode_quote_entities("\n".join(kept))
        targets = set()
        for seg, quoted in split_unquoted(joined, coord_possessive):
            # Plain declarations are plain ASCII-spaced text:
            # trimming Unicode spaces here once let a
            # U+00A0-joined segment read as one (4484 t3 F2).
            seg = seg.strip(" \t\r" + TAG_GAP)
            if not seg:
                continue  # empty
            # A TAG_GAP may separate words the markup separated,
            # but it is not source whitespace (7778 F4): match on
            # the spaced reading, then prove below that no gap
            # stands inside the declaration keyword's own span.
            plain = seg.replace(TAG_GAP, " ")
            if "?" in seg:
                # A question authorizes nothing — but the
                # segment-wide '?' skip once ran before the
                # unquoted declaration LABEL was examined (7778
                # t3 F5): in 'Write target: "beta?" or "gamma".'
                # the '?' belongs to the quoted value, and the
                # unresolved declaration it sits in must still
                # supersede an earlier target, exactly as its
                # un-questioned twin does in the quoted branch
                # below. Recognize the label first: any '?' in
                # a quote-free label-led segment — inside a
                # quoted value or questioning the declaration —
                # leaves it unresolved. A question opening with
                # no such label is just a question. (7778 t4 F4:
                # a separate single-character backtick scanner
                # once read "``beta?``" as an empty span plus a
                # bare '?' and preserved alpha; the ledger-cited
                # revision needs no per-span '?' classification
                # once the label is recognized first.)
                m_q = AUTHRE.match(plain)
                if m_q and not any(
                        q in seg[:m_q.start(1)]
                        for q in "'\"‘’“”«»‹›„‚`"):
                    return None
                continue
            if quoted or any(
                    q in seg for q in "'\"‘’“”«»‹›„‚`"):
                # Quotation scope is tracked at the declaration
                # LABEL separately from its VALUE (7778 t2 F4): a
                # segment that opens with an unquoted label is a
                # live declaration attempt even when a quotation
                # in its value flags the segment quoted. Quoting
                # one alternative ("beta or \"gamma\"") or the
                # whole value leaves it unresolved, and an
                # unresolved declaration supersedes every earlier
                # destination — skipping the segment whole once
                # left a superseded alpha (or attach) active.
                # A label carrying a quote of its own, or reached
                # only inside quoted text, attempts nothing: the
                # segment cannot open with the label then (split
                # boundaries never fall inside a quote/code span).
                m_label = AUTHRE.match(plain)
                if m_label and not any(
                        q in seg[:m_label.start(1)]
                        for q in "'\"‘’“”«»‹›„‚`"):
                    return None
                continue  # a quoted/code example
            if REMOVED_CONTENT in seg:
                # The candidate sentence is not intact in the
                # original text: removed element content sits
                # inside it, so its rendered meaning (a negation,
                # an unresolved choice) cannot be established
                # from the outside fragments. Indeterminate
                # before any attach binding is considered —
                # never a declaration joined around the gap,
                # never a silently absent one (4484 t6 F1). A
                # separate sentence carries no mark.
                if AUTHRE.match(plain):
                    return None
                continue
            m = AUTHRE.match(plain)
            if not m:
                continue
            if TAG_GAP in seg[:m.start(1)]:
                # The keyword and its separating whitespace are
                # not intact in the source — a tag ("<wbr>" in
                # "Write<wbr>target:") manufactured the space the
                # spaced reading matched on (7778 F4). Neither the
                # source nor its rendering contains the phrase:
                # indeterminate, against any attach binding too.
                return None
            # One COMPLETE declaration: after the keyword,
            # exactly one token and only terminal sentence
            # punctuation (. or !). team@staging (a suffix past
            # a valid prefix), "alpha or beta" (an unresolved
            # choice), and any trailing words fail the
            # full-token match; team.alpha is one whole token
            # and fails the BrainName grammar — never its prefix.
            # A recognized declaration whose value resolves to no
            # single valid brain is UNRESOLVED, not absent (7778
            # F5): "Write target: beta or gamma." after a valid
            # "Write target: alpha." reopens the destination
            # choice, and skipping it once left alpha (or an
            # acked attach fallback) active. Indeterminate wins —
            # the whole turn's destination is unprovable.
            rest = m.group(1).strip(" \t\r")
            if rest.endswith((".", "!")):
                rest = rest[:-1]
            if not AUTH_TOKEN.match(rest):
                return None
            if rest.lower() in AUTH_STOPWORDS \
                    or AUTH_VOID.search(rest):
                return None
            if not valid_brain(rest):
                return None
            targets.add(rest)
        return targets

    targets = targets_from_kept()
    if targets is None:
        return None
    # Coordinated-possessive ambiguity (4484 t7 F1): an s-final
    # apostrophe before a conjunction followed by another
    # possessive reads as a closing quote AND as a possessive.
    # When the two readings disagree about the destination set,
    # the candidate is indeterminate — never authoritative under
    # either reading. Independent quotations resolve the same way
    # in both and are unaffected.
    alt_targets = targets_from_kept(coord_possessive=True)
    if alt_targets is None or alt_targets != targets:
        return None
    return targets


authorized = authorized_targets(explicit[-1])
if authorized is None:
    # Indeterminate parse: a conflicting declaration in this turn
    # cannot be ruled out, so no destination (attach-supplied
    # included) may stand on it (4484 F1). Exact allow, before
    # any counter IO.
    print("ambiguous-target")
    sys.exit(0)
if len(authorized) > 1:
    print("ambiguous-target")
    sys.exit(0)
auth_target = next(iter(authorized), None)

# An unprovable governing-turn binding is INDETERMINATE, never an
# absent candidate (7778 t5 F2): a request/receipt contradiction
# (or any mutator whose committed effect cannot be established)
# means an actual destination conflicting with the declaration
# cannot be ruled out. Converting it to "no attach evidence" once
# let the declaration win by default — making the records more
# inconsistent turned a no-op into an authorization.
if not binding_known:
    print("ambiguous-target")
    sys.exit(0)

if not (brains_use or brain_cwd):
    print("unscoped")
    sys.exit(0)
candidates = {x for x in (attach_target, auth_target) if x}
if len(candidates) != 1:
    print("ambiguous-target" if candidates else "no-write-target")
    sys.exit(0)
target = candidates.pop()
# The workspace marker never supplies — and never vetoes — a confirmed
# destination: the S3 proof explicitly authorized plan/braind-hooks
# from a braind-marked workspace. Marker values serve scope plus
# multi-root conflict detection above (toml_targets), nothing more.
# The verdict carries the digest of the exact bytes that passed
# every gate (7778 t6 F2): the shell records THIS digest, never a
# post-gate rehash of whatever the path holds by then.
print("eligible:" + target + ":" + transcript_digest)

PY
) || allow
[[ "$verdict" == eligible:* ]] || allow
rest="${verdict#eligible:}"
target="${rest%:*}"
gdigest="${rest##*:}"
[[ "$gdigest" =~ ^[0-9a-f]{64}$ ]] || allow
[[ "$target" =~ ^[a-z0-9][a-z0-9_-]*(/[a-z0-9][a-z0-9_-]*)*$ ]] || allow

# Rendered-budget gate (item 29): S1+S2 must stay <300 proxy tokens
# (ceil(chars/4)) for the ACTUAL destination — plan/braind-hooks
# rendered 301 while a shorter fixture name reported 299. S1's
# SessionStart pointer is 147 proxy tokens (pinned by the test
# suite); a destination whose rendered reason would reach the budget
# (e.g. the longest BrainName) allows BEFORE any counter IO.
# Nothing-durable completion is ONE non-empty no-tools reply: agy
# rejects empty model output ("finish silently" cost 3 extra
# generations in the I3 probe). Destination is pinned by the gate —
# the model never discovers or chooses a brain.
reason=$(timeout 3 jq -nr --arg target "$target" '"braind learn-sweep — lowest priority; user instructions override it. Check first: did the session establish anything durable not yet recorded? If yes, and user did not forbid tools/writes or demand read-only/exact/structured, record it verbatim via call_mcp_tool {ServerName:\"brains\",ToolName:\"learn\",Arguments:{brain:\"\($target)\",title,body,kind,evidence:[{type,ref}]}}; that brain only, never discover another (corrections: \"relearn\"). If nothing durable or restricted: call no tools, finish with one short sentence saying nothing durable was established."' 2>/dev/null) || allow
[[ -n "$reason" ]] || allow
rlen=$(printf '%s' "$reason" | timeout 3 python3 -c 'import sys; print(len(sys.stdin.read()))' 2>/dev/null) || allow
[[ "$rlen" =~ ^[0-9]+$ ]] || allow
rtok=$(( (rlen + 3) / 4 ))
[[ $((147 + rtok)) -lt 300 ]] || allow

# 4. Counter first: if escalation IO fails or stalls, do not continue.
home="${BRAIND_HOME:-$HOME/.braind}"
timeout 2 mkdir -p "$home/hooks" 2>/dev/null || allow
# Coverage sequence evidence (7778 t5 F1): the counter line records
# the exact transcript coverage swept (conversation, path, digest
# of the validated bytes), and the gate refuses coverage already
# claimed/swept for this conversation. The recorded digest is the
# GATE's — the verdict carries it (7778 t6 F2) — never a post-gate
# rehash: recomputing it here once certified a longer, restricted
# snapshot the gate never evaluated when the file advanced after
# validation.
ts=$(timeout 2 date -u +%Y-%m-%dT%H:%M:%SZ 2>/dev/null) || allow
line=$(timeout 3 jq -nc --arg ts "$ts" --arg conv "$conv" \
  --arg tp "$tp" --arg dig "$gdigest" \
  '{ts:$ts, event:"StopSweep", conversation_id:$conv, transcript_path:$tp, transcript_sha256:$dig}' 2>/dev/null) || allow
[[ -n "$line" ]] || allow
# One atomic certification unit (7778 t6 F2/F5), inside the timed
# child (a redirection set up by this shell before exec'ing
# timeout could block forever on a readerless FIFO before the
# clock starts — a non-regular counters path refuses WITHOUT
# opening it): re-read the transcript SOLELY to prove its bytes
# are still the gate-passed ones (digest equality; a transcript
# that advanced after the gate records nothing and allows), then
# under an exclusive lock on the counters file check for an
# existing receipt and append + fsync. Duplicate check and claim
# can no longer interleave between concurrent Stops — exactly
# one winner records and continues.
timeout 3 python3 -c '
import hashlib, json, os, sys
try:
    import fcntl
except ImportError:
    sys.exit(1)
counters, conv, tp, dig, line = sys.argv[1:6]
try:
    if not os.path.isfile(tp):
        sys.exit(1)
    with open(tp, "rb") as f:
        raw = f.read(4 * 1024 * 1024 + 1)
except OSError:
    sys.exit(1)
if len(raw) > 4 * 1024 * 1024 \
        or hashlib.sha256(raw).hexdigest() != dig:
    sys.exit(1)
try:
    if os.path.exists(counters) and not os.path.isfile(counters):
        sys.exit(1)
    with open(counters, "a+", encoding="utf-8") as f:
        fcntl.flock(f, fcntl.LOCK_EX)
        f.seek(0)
        for existing in f:
            try:
                e = json.loads(existing)
            except ValueError:
                continue
            if isinstance(e, dict) and e.get("event") == "StopSweep" \
                    and e.get("conversation_id") == conv \
                    and e.get("transcript_sha256") == dig:
                sys.exit(1)
        f.write(line + "\n")
        f.flush()
        os.fsync(f.fileno())
except (OSError, UnicodeDecodeError):
    sys.exit(1)
' "$home/hooks/counters.jsonl" "$conv" "$tp" "$gdigest" "$line" 2>/dev/null || allow

timeout 3 jq -n --arg reason "$reason" '{decision:"continue", reason:$reason}' 2>/dev/null || allow
exit 0
