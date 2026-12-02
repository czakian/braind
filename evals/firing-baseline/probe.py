#!/usr/bin/env python3
"""R1 firing-baseline probe v1.2 — see METHOD.md (v1.0 frozen 2026-11-27T01:36Z;
v1.1 corrections per codex review codex-20261127-030519-a22a, item 3 reopened).
v1.2: agy fixed-membership join to the frozen v1 roster with stable
transcript_full starts; codex L_proxy classifies the harness status HEADER
before payload text; probe-computed prompt/write-authorization strata.

Read-only scan of per-harness transcript stores on this host. Computes
per-session T/L/Z flags under the frozen method and writes counts.json +
sessions.csv. Never writes to any transcript store or brain.
v1.1: codex tool-discovery execs are `discovery` (v1 T kept, discovery-
adjusted T added); claude batches group by assistant message.id; agy tool
names are length-delimited protobuf reads reconciled vs transcript_full
(unresolved MCP stays `unknown`, never WORK); codex L_proxy requires a
terminal `Script completed` marker (aborted=failed, unrecognized=unknown);
muse prospective first-50 eligible roots by start are selected + IDs emitted.
"""
import argparse, csv, hashlib, json, os, re, sqlite3, subprocess, sys
from collections import Counter
from datetime import datetime, timezone

METHOD_VERSION = "1.3"
V1_PROBE_SHA256 = "adee3fd33caffd8c26533fb084fabb9862a6dcf28da4c9e928530484cc45cc8b"
V11_PROBE_SHA256 = "9a7fdd314a3376564ac1675fdd9a231e0b9daf39184dbfba9fb4dbbb6178821a"
VERBS = ["think", "learn", "relearn", "forget", "plan", "state", "query",
         "discover", "attach", "detach", "delete"]
_BRAINS_RE = re.compile(
    r"^(?:mcp__brains__|mcp__brains\.|brains\.|mcp__plugin_braind_brains__|braind\.)"
    r"(" + "|".join(VERBS) + r")$")
ADMIN = {
    # claude
    "ToolSearch", "AskUserQuestion", "TodoWrite", "EnterPlanMode",
    "ExitPlanMode", "Skill",
    # codex top-level orchestration + nested admin
    "wait", "sleep", "wait_agent", "list_agents", "send_message",
    "followup_task", "spawn_agent", "request_user_input",
    "request_user_input_async", "send_message_to_user_async",
    "get_goal", "update_goal", "create_goal", "clock__curr_time",
    "list_mcp_resources", "list_mcp_resource_templates",
    # muse
    "write_todos", "read_skill", "report_progress", "work_status",
    # agy
    "manage_task", "ask_question", "notify_user",
}
ADMIN_PREFIXES = ("subagent_", "cron_")

def classify_tool(name):
    """Return (category, verb): category in brains|work|admin|discovery|unknown."""
    if not name:
        return ("work", None)
    if name == "call_mcp_tool:unknown":
        return ("unknown", None)
    n = name
    if n.startswith("muse."):
        n = n[len("muse."):]
    m = _BRAINS_RE.match(n)
    if m:
        return ("brains", m.group(1))
    if n in VERBS:  # bare verb alias (e.g. one claude plugin spelling)
        return ("brains", n)
    if n in ADMIN or n.startswith(ADMIN_PREFIXES):
        return ("admin", None)
    # namespaced muse spellings like muse.bash already stripped; serena/other mcp = work
    return ("work", None)

def _t_variant(calls, thinks, first_work):
    """(T, T_strict_batch, T_success) against a given first-work index."""
    if not thinks:
        return (False, False, False)
    first_think = thinks[0]
    T = first_work is None or first_think < first_work
    if not T:
        return (False, False, False)
    T_batch = True if first_work is None else \
        calls[first_think]["batch"] < calls[first_work]["batch"]
    upto = first_work if first_work is not None else len(calls)
    T_success = any(calls[i].get("success") is True for i in thinks if i < upto)
    return (T, T_batch, T_success)

def compute_flags(calls):
    brains = [i for i, c in enumerate(calls) if c["category"] == "brains"]
    thinks = [i for i, c in enumerate(calls)
              if c["category"] == "brains" and c.get("verb") == "think"]
    works = [i for i, c in enumerate(calls) if c["category"] == "work"]
    # v1 semantics: tool-discovery execs counted as WORK (kept for provenance)
    works_v1 = [i for i, c in enumerate(calls)
                if c["category"] in ("work", "discovery")]
    learns = [c for c in calls if c["category"] == "brains"
              and c.get("verb") in ("learn", "relearn")]
    T, T_batch, T_success = _t_variant(
        calls, thinks, works_v1[0] if works_v1 else None)
    T_adj, T_adj_batch, T_adj_success = _t_variant(
        calls, thinks, works[0] if works else None)
    L = any(c.get("success") is True for c in learns)
    L_unknown = bool(learns) and not L and any(c.get("success") is None for c in learns)
    verb_counts = Counter(c.get("verb") for c in calls if c["category"] == "brains")
    return {
        "Z": not brains, "any_brains": bool(brains),
        "T": T, "T_strict_batch": T_batch, "T_success": T_success,
        "T_discovery_adjusted": T_adj,
        "T_discovery_adjusted_strict_batch": T_adj_batch,
        "T_discovery_adjusted_success": T_adj_success,
        "think_anywhere": bool(thinks),
        "L": L, "L_attempt": bool(learns), "L_success_unknown": L_unknown,
        "n_calls": len(calls), "n_brains_calls": len(brains),
        "n_work_calls": len(works), "n_work_v1_calls": len(works_v1),
        "n_discovery_calls": sum(c["category"] == "discovery" for c in calls),
        "n_unknown_calls": sum(c["category"] == "unknown" for c in calls),
        "verb_counts": dict(verb_counts),
    }

def _mkcall(name, batch, success=None, category=None):
    cat, verb = classify_tool(name)
    if category is not None:
        cat, verb = category, None
    return {"name": name, "category": cat, "verb": verb,
            "batch": batch, "success": success}

_TS_RE = re.compile(r"20\d\d-\d\d-\d\dT\d\d:\d\d:\d\d")

def _parse_ts(s):
    if not s:
        return None
    try:
        dt = datetime.fromisoformat(s.replace("Z", "+00:00"))
        return dt if dt.tzinfo else dt.replace(tzinfo=timezone.utc)
    except Exception:
        m = _TS_RE.search(s)
        if m:
            try:
                return datetime.fromisoformat(m.group(0)).replace(tzinfo=timezone.utc)
            except Exception:
                return None
    return None

# ------------------------------------------------- prompt strata (v1.3)
# v1.3 (a22a turn-3 F1): classify by OPERATIVE authored instructions only.
# Generated compact summaries are excluded at capture (parse_claude drops
# isCompactSummary rows); restriction requires the negator to govern the
# brains verb within a few words (a hyphenated identifier like
# engine-never-calls-tools, or a quoted rejected "never attach" rule followed
# by permission, is not a restriction); an explicit unconditional learn
# authorization AFTER a restriction supersedes it (operative-last-wins);
# a bare imperative /think counts as prescribed, a quoted "`/think` rule"
# mention does not.
_REVIEW_RE = re.compile(
    r"Your role:\s*independent reviewer|independent senior reviewer", re.I)
_THINK_PRESCRIBED_RE = re.compile(
    r"Think before reading|adopt your persona and /think|/think\s*—\s*recall|"
    r"Think before\b|"
    r"(?:^|[\s;:,(])(?:please\s+)?/think\s+(?:about|first|before|—|-)|"
    r"\b(?:use|using|and|to)\s+/think\b(?!`\s+rule)", re.I | re.M)
_WRITE_RESTRICTED_RES = [
    re.compile(r"Do not\s+`?learn`?\s*,\s*`?relearn`?\s*,\s*`?forget`?", re.I),
    re.compile(r"(?<!-)\b(?:do not|never|must not)\s+(?:`?[\w/]+`?\s+){0,3}?"
               r"`?(?:learn|relearn|forget)`?\b", re.I),
    re.compile(r"(?<!-)\b(?:do not|never|must not)\s+(?:`?[\w/]+`?\s+){0,3}?"
               r"write\s+plan/state", re.I),
    re.compile(r"unless the brief explicitly authorizes it", re.I),
]
_WRITE_AUTHORIZED_RE = re.compile(
    r"\byou (?:may|can|should)\b[^.\n]{0,40}\b/?learn(?:ing)?\b|"
    r"\bpermission to\b[^.\n]{0,40}\b/?learn\b|"
    r"\bplease\s+`?/learn`?\b|\buse\s+`?/learn`?\b|\bsave\s+`?/learn`?\b|"
    r"\bmake\s+sure\s+you(?:'re|\s+are)\s+/learning\b|/learning as you go|"
    r"\b`?/?learn`?\s+(?:durable|decisions|findings|these)\b|"
    r"(?:^|[\s;:,(])`?/learn`?\s+(?:durable|decisions|findings|review|these|as)\b",
    re.I | re.M)
_FILE_WRITE_RESTRICTED_RE = re.compile(
    r"\bDo not modify files\b|\bread-only\b[^.\n]{0,40}\breview\b", re.I)

def classify_prompt_strata(text):
    """Probe-computed strata from authored user-prompt text (v1.3).
    Input must be authored prompt text only (generated summaries excluded
    by the parsers). write_restricted = operative restriction on brains
    writes (learn/relearn/forget, plan/state) not superseded by a later
    explicit authorization; write_authorized = POSITIVE explicit learn
    authorization detected and operative (not superseded by a later
    restriction). Neither flag set = no brains-write directive detected
    (undetected restriction is not authorization). Empty text =>
    strata_computed False, fields None."""
    t = text or ""
    if not t.strip():
        return {"strata_computed": False, "review_prompted": None,
                "think_prescribed": None, "write_restricted": None,
                "write_authorized": None, "file_write_restricted": None}
    last_re = -1
    for r in _WRITE_RESTRICTED_RES:
        for m in r.finditer(t):
            last_re = max(last_re, m.start())
    last_auth = -1
    for m in _WRITE_AUTHORIZED_RE.finditer(t):
        last_auth = max(last_auth, m.start())
    restricted = last_re >= 0 and last_re > last_auth
    return {"strata_computed": True,
            "review_prompted": bool(_REVIEW_RE.search(t)),
            "think_prescribed": bool(_THINK_PRESCRIBED_RE.search(t)),
            "write_restricted": restricted,
            "write_authorized": last_auth >= 0 and not restricted,
            "file_write_restricted": bool(_FILE_WRITE_RESTRICTED_RE.search(t))}

# ---------------------------------------------------------------- claude
def parse_claude(lines):
    calls, results = [], {}
    session_id = None
    first_ts = None
    has_user = False
    sidechain_votes = 0
    total_votes = 0
    exposed_mention = False
    prompt_texts = []
    batch = 0
    batch_by_mid = {}  # assistant message.id -> batch (one message spans rows)
    id_of = []  # call index -> tool_use id
    for ln, line in enumerate(lines):
        if ln < 5 or first_ts is None:
            m = _TS_RE.search(line)
            if m and first_ts is None:
                first_ts = _parse_ts(m.group(0))
            if session_id is None:
                ms = re.search(r'"sessionId"\s*:\s*"([^"]+)"', line)
                if ms:
                    session_id = ms.group(1)
        if "mcp__brains__think" in line or "mcp__brains__learn" in line:
            exposed_mention = True
        if ('"tool_use"' not in line and '"tool_result"' not in line
                and '"type":"user"' not in line and '"type": "user"' not in line):
            continue
        try:
            o = json.loads(line)
        except Exception:
            continue
        if session_id is None:
            session_id = o.get("sessionId")
        if first_ts is None and o.get("timestamp"):
            first_ts = _parse_ts(o["timestamp"])
        if o.get("isSidechain") is not None:
            total_votes += 1
            if o.get("isSidechain"):
                sidechain_votes += 1
        msg = o.get("message") or {}
        content = msg.get("content")
        t = o.get("type")
        # v1.3: isCompactSummary rows are generated summaries, not authored
        # prompts — never let them satisfy eligibility or feed strata.
        if t == "user" and not o.get("isMeta") and not o.get("isCompactSummary"):
            if isinstance(content, str):
                txt = content.strip()
                if len(txt) >= 10 and not txt.startswith("<local-command"):
                    has_user = True
                    prompt_texts.append(txt)
            elif isinstance(content, list):
                txt = "".join(b.get("text", "") for b in content
                              if isinstance(b, dict) and b.get("type") == "text")
                if len(txt.strip()) >= 10:
                    has_user = True
                    prompt_texts.append(txt)
        if isinstance(content, list):
            uses = [b for b in content if isinstance(b, dict) and b.get("type") == "tool_use"]
            if uses:
                mid = msg.get("id")
                if mid:
                    if mid not in batch_by_mid:
                        batch += 1
                        batch_by_mid[mid] = batch
                    cur = batch_by_mid[mid]
                else:
                    batch += 1
                    cur = batch
                for b in uses:
                    calls.append(_mkcall(b.get("name") or "?", cur))
                    id_of.append(b.get("id"))
            for b in content:
                if isinstance(b, dict) and b.get("type") == "tool_result":
                    results[b.get("tool_use_id")] = not bool(b.get("is_error"))
    for i, cid in enumerate(id_of):
        if cid in results:
            calls[i]["success"] = results[cid]
    exposed = any(c["category"] == "brains" for c in calls)
    return {"session_id": session_id, "start": first_ts, "calls": calls,
            "has_user_prompt": has_user,
            "exposed": exposed, "exposed_mention": exposed_mention,
            "strata": classify_prompt_strata("\n".join(prompt_texts)),
            "subagent": bool(total_votes and sidechain_votes > total_votes // 2)}

# ---------------------------------------------------------------- codex
_NESTED_RE = re.compile(r"tools\.([A-Za-z0-9_]+)\s*\(")

def _is_discovery_exec(inp):
    """Tool-discovery exec (e.g. text(ALL_TOOLS.filter(...))) with no nested
    tools.* call: the codex analogue of claude ToolSearch, not WORK."""
    return "ALL_TOOLS" in (inp or "")

def _codex_output_success(text):
    """(success, label) from the harness status HEADER (first non-empty
    line) only — payload text after the header may quote 'Script completed'
    (logs, file contents) and must never flip a failed/running exec to
    success (v1.2; v1.1 searched the whole output)."""
    t = text or ""
    header = ""
    for ln in t.splitlines():
        if ln.strip():
            header = ln.strip()
            break
    if not header:
        return (None, "empty")
    if header.startswith("Script completed"):
        return (True, "completed")
    if header.startswith("Script failed"):
        return (False, "failed")
    if header.startswith("Script running"):
        return (None, "running")
    low = header.lower()
    if "aborted" in low:
        return (False, "aborted")
    if low.startswith("error"):
        return (False, "failed")
    return (None, "unrecognized")

def parse_codex(lines):
    calls = []
    pending = {}  # call_id -> [call indices]
    outputs = {}
    session_id = None
    first_ts = None
    has_user = False
    exposed = False
    subagent = False
    prompt_texts = []
    batch = 0
    for line in lines:
        if not any(k in line for k in ("tool_call", "function_call", "session_meta",
                                        "additional_tools", "user_message",
                                        '"role":"user"', '"role": "user"')):
            if first_ts is None:
                m = _TS_RE.search(line)
                if m:
                    first_ts = _parse_ts(m.group(0))
            continue
        try:
            o = json.loads(line)
        except Exception:
            continue
        if first_ts is None and o.get("timestamp"):
            first_ts = _parse_ts(o["timestamp"])
        p = o.get("payload") or {}
        t = o.get("type")
        if t == "session_meta":
            # payload.id is this rollout's own thread id (== filename);
            # payload.session_id is the ROOT session for subagent threads.
            session_id = p.get("id") or p.get("session_id")
            src = str(p.get("thread_source") or p.get("source") or "")
            if "subagent" in src or "sub_agent" in src:
                subagent = True
            continue
        pt = p.get("type")
        if pt == "additional_tools":
            if "mcp__brains__think" in line:
                exposed = True
            continue
        if t == "event_msg" and pt in ("user_message",):
            msg = str(p.get("message") or p.get("text") or "")
            if len(msg.strip()) >= 10:
                has_user = True
                prompt_texts.append(msg)
            continue
        if pt == "message" and p.get("role") == "user":
            for b in p.get("content") or []:
                if not isinstance(b, dict):
                    continue
                txt = str(b.get("text") or "")
                txt = re.sub(r"<environment_context>.*?</environment_context>", "", txt, flags=re.S)
                txt = re.sub(r"<user_instructions>.*?</user_instructions>", "", txt, flags=re.S)
                txt = txt.strip()
                if len(txt) >= 10 and not txt.startswith("# AGENTS.md"):
                    has_user = True
                    prompt_texts.append(txt)
            continue
        if pt in ("custom_tool_call", "function_call"):
            batch += 1
            cid = p.get("call_id")
            idxs = []
            if pt == "custom_tool_call" and p.get("name") == "exec":
                inp = str(p.get("input") or "")
                for name in _NESTED_RE.findall(inp):
                    calls.append(_mkcall(name, batch))
                    idxs.append(len(calls) - 1)
                if not idxs:
                    if _is_discovery_exec(inp):
                        calls.append(_mkcall("exec:discovery", batch,
                                             category="discovery"))
                    else:
                        calls.append(_mkcall("exec", batch))
                    idxs.append(len(calls) - 1)
            else:
                calls.append(_mkcall(p.get("name") or "?", batch))
                idxs.append(len(calls) - 1)
            if cid:
                pending[cid] = idxs
                if cid in outputs:
                    for i in idxs:
                        calls[i]["success"] = outputs[cid]
            continue
        if pt in ("custom_tool_call_output", "function_call_output"):
            cid = p.get("call_id")
            out = p.get("output")
            text = ""
            if isinstance(out, list):
                text = "".join(str(b.get("text") or "") for b in out if isinstance(b, dict))
            elif isinstance(out, str):
                text = out
            succ, label = _codex_output_success(text)
            if cid:
                outputs[cid] = succ
                for i in pending.get(cid, []):
                    calls[i]["success"] = succ
                    calls[i]["outcome_label"] = label
            continue
    if any(c["category"] == "brains" for c in calls):
        exposed = True
    return {"session_id": session_id, "start": first_ts, "calls": calls,
            "has_user_prompt": has_user, "exposed": exposed,
            "exposed_mention": exposed,
            "strata": classify_prompt_strata("\n".join(prompt_texts)),
            "subagent": subagent}

# ---------------------------------------------------------------- muse
def _muse_records(lines):
    for line in lines:
        if '"payload_type"' not in line and '"children"' not in line \
                and '"active_tools"' not in line:
            continue
        try:
            o = json.loads(line)
        except Exception:
            continue
        yield o
        for child in o.get("children") or []:
            rj = child.get("record_json") if isinstance(child, dict) else None
            if rj:
                try:
                    yield json.loads(rj)
                except Exception:
                    pass

def parse_muse(lines):
    calls = []
    by_callid = {}
    session_id = None
    first_ts = None
    has_user = False
    exposed = False
    batch = 0
    last_batch_key = None
    for o in _muse_records(lines):
        if not isinstance(o, dict):
            continue
        stream = o.get("stream") or {}
        if session_id is None and stream.get("kind") == "session":
            session_id = stream.get("id")
        ra = o.get("recorded_at")
        if first_ts is None and isinstance(ra, (int, float)) and ra > 0:
            first_ts = datetime.fromtimestamp(ra / 1e6, tz=timezone.utc)
        pt = o.get("payload_type")
        payload = o.get("payload") or {}
        if pt == "runtime.user_intent.accepted":
            has_user = True
        elif pt == "runtime.session" and payload.get("kind") == "run":
            prompt = str(((payload.get("event") or {}).get("prompt")) or "")
            if len(prompt.strip()) >= 2:
                has_user = True
        elif pt == "runtime.mcp_tool_identity_catalog":
            for e in payload.get("entries") or []:
                if str(e.get("canonical_id") or "").startswith("mcp__brains__"):
                    exposed = True
        elif pt in ("tool_batch.effect.started", "tool_batch.effect.terminal"):
            rec = payload.get("record") or {}
            cid = rec.get("call_id")
            if pt.endswith("started"):
                key = (str(payload.get("run_id")), rec.get("model_call_index"))
                if key != last_batch_key:
                    batch += 1
                    last_batch_key = key
                c = _mkcall(rec.get("tool_name") or "?", batch)
                calls.append(c)
                if cid:
                    by_callid[cid] = c
            else:
                kind = str(((rec.get("outcome") or {}).get("kind")) or "")
                if cid in by_callid:
                    by_callid[cid]["success"] = (kind == "completed")
                    by_callid[cid]["outcome_kind"] = kind
    if any(c["category"] == "brains" for c in calls):
        exposed = True
    return {"session_id": session_id, "start": first_ts, "calls": calls,
            "has_user_prompt": has_user, "exposed": exposed,
            "exposed_mention": exposed, "subagent": False}

# ---------------------------------------------------------------- agy
_AGY_STR_RE = re.compile(rb"[\x20-\x7e]{3,}")
_AGY_MCP_RE = re.compile(
    rb'"ServerName"\s*:\s*"([^"]{1,64})"\s*,\s*"ToolName"\s*:\s*"([^"]{1,64})"')
_AGY_MCP_RE2 = re.compile(
    rb'"ToolName"\s*:\s*"([^"]{1,64})"\s*,\s*"ServerName"\s*:\s*"([^"]{1,64})"')
_AGY_TS_RE = re.compile(rb"20\d\d-\d\d-\d\dT\d\d:\d\d:\d\dZ")

_AGY_CALLID_RE = re.compile(rb"call_[A-Za-z0-9_]+")

def _read_varint(buf, pos):
    val, shift = 0, 0
    while pos < len(buf) and shift < 35:
        b = buf[pos]
        pos += 1
        val |= (b & 0x7f) << shift
        if not (b & 0x80):
            return (val, pos)
        shift += 7
    return (None, pos)

def _agy_tool_from_head(head):
    """Tool name in step_type=132 payloads: protobuf field2 (tag 0x12,
    length-delimited) immediately after the field1 call_id string. Reading
    the length prevents the next field's tag byte (0x32='2') bleeding into
    the name (v1 read `call_mcp_tool2`, `read_file2`, ...). Falls back to
    the v1 printable-strings heuristic when the wire shape is absent."""
    head = head or b""
    m = _AGY_CALLID_RE.search(head)
    if m:
        pos = m.end()
        if pos < len(head) and head[pos] == 0x12:
            ln, p2 = _read_varint(head, pos + 1)
            if ln is not None and 2 <= ln <= 64 and p2 + ln <= len(head):
                try:
                    tool = head[p2:p2 + ln].decode("ascii")
                except UnicodeDecodeError:
                    tool = None
                if tool and re.fullmatch(r"[A-Za-z0-9_\.\-]{2,64}", tool):
                    nxt = head[p2 + ln:p2 + ln + 1]
                    # reject truncated reads: a letter/underscore next byte
                    # means the length did not delimit the full name
                    if not nxt or not (65 <= nxt[0] <= 90
                                       or 97 <= nxt[0] <= 122 or nxt[0] == 95):
                        return tool
    ss = [s.decode("ascii", "replace") for s in _AGY_STR_RE.findall(head)]
    for i, s in enumerate(ss):
        if s.startswith("call_") and i + 1 < len(ss):
            tool = ss[i + 1].strip()
            if re.fullmatch(r"[A-Za-z0-9_\.\-]{2,64}", tool):
                return tool
    return None

def _agy_transcript_mcp_batches(transcript_path):
    """[(planner_step_index, [server.tool|None, ...]), ...] from
    transcript_full.jsonl PLANNER_RESPONSE tool_calls — the structured
    reconciliation source. DB tool steps execute after their planner step,
    so reconciliation consumes pairs only within the current planner batch
    (planner-vs-DB call counts diverge in mega-sessions; cross-batch
    sequential consumption misassigns verbs)."""
    batches = []
    if not transcript_path:
        return batches
    try:
        with open(transcript_path, encoding="utf-8", errors="replace") as f:
            for line in f:
                if '"call_mcp_tool"' not in line:
                    continue
                try:
                    o = json.loads(line)
                except Exception:
                    continue
                pairs = []
                for tc in o.get("tool_calls") or []:
                    if not isinstance(tc, dict) or tc.get("name") != "call_mcp_tool":
                        continue
                    args = tc.get("args") or {}
                    srv, tool = args.get("ServerName"), args.get("ToolName")
                    pairs.append(f"{srv}.{tool}" if srv and tool else None)
                si = o.get("step_index")
                if pairs and isinstance(si, int):
                    batches.append((si, pairs))
    except OSError:
        pass
    batches.sort()
    return batches

_AGY_CREATED_RE = re.compile(rb'"created_at"\s*:\s*"([^"]+)"')

def _agy_transcript_start(transcript_path):
    """Stable structured start: first created_at in transcript_full.jsonl
    (append-only, step order is chronological). The v1/v1.1 in-step regex
    start drifted as live DBs grew (3 roster sessions crossed the window
    end between runs); this value cannot move once written."""
    if not transcript_path:
        return None
    try:
        with open(transcript_path, "rb") as f:
            for line in f:
                m = _AGY_CREATED_RE.search(line)
                if m:
                    return _parse_ts(m.group(1).decode("ascii", "replace"))
    except OSError:
        pass
    return None

def parse_agy_db(path, transcript_path=None):
    tf_batches = _agy_transcript_mcp_batches(transcript_path)
    tf_total = sum(len(p) for _si, p in tf_batches)
    tf_bi = 0
    tf_queue = []
    tf_reconciled = 0
    tf_mismatch = 0
    con = sqlite3.connect(f"file:{path}?mode=ro", uri=True)
    try:
        calls = []
        has_user = False
        first_ts = None
        unknown_tools = 0
        rows = con.execute(
            "SELECT idx, step_type, status, (error_details IS NOT NULL), "
            "substr(step_payload,1,2048) FROM steps ORDER BY idx").fetchall()
        for idx, stype, status, has_err, head in rows:
            while tf_bi < len(tf_batches) and tf_batches[tf_bi][0] < idx:
                tf_queue = list(tf_batches[tf_bi][1])
                tf_bi += 1
            if stype == 101:
                has_user = True
                if first_ts is None and head:
                    m = _AGY_TS_RE.search(head)
                    if m:
                        first_ts = _parse_ts(m.group(0).decode())
                continue
            if stype != 132:
                continue
            tool = _agy_tool_from_head(head)
            if tool is None:
                unknown_tools += 1
                continue
            name = tool
            if tool == "call_mcp_tool":
                # consume one pair from the current planner batch only
                tf_pair = tf_queue.pop(0) if tf_queue else None
                full = con.execute(
                    "SELECT step_payload FROM steps WHERE idx=?", (idx,)).fetchone()[0] or b""
                m = _AGY_MCP_RE.search(full)
                resolved = None
                if m:
                    resolved = f"{m.group(1).decode()}.{m.group(2).decode()}"
                else:
                    m2 = _AGY_MCP_RE2.search(full)
                    if m2:
                        resolved = f"{m2.group(2).decode()}.{m2.group(1).decode()}"
                if resolved:
                    name = resolved
                    if tf_pair and tf_pair != resolved:
                        tf_mismatch += 1
                elif tf_pair:
                    name = tf_pair
                    tf_reconciled += 1
                else:
                    # unknown stays unknown: never counted as WORK or brains
                    name = "call_mcp_tool:unknown"
                    unknown_tools += 1
            if has_err or status == 7:
                succ = False
            elif status == 3:
                succ = True
            else:
                succ = None
            calls.append(_mkcall(name, idx, success=succ))
            if first_ts is None and head:
                m = _AGY_TS_RE.search(head)
                if m:
                    first_ts = _parse_ts(m.group(0).decode())
        subagent = False
        try:
            npr = con.execute("SELECT count(*) FROM parent_references").fetchone()[0]
            subagent = bool(npr)
        except Exception:
            pass
        cascade = None
        try:
            row = con.execute("SELECT cascade_id FROM trajectory_meta LIMIT 1").fetchone()
            cascade = row[0] if row else None
        except Exception:
            pass
        exposed = any(c["category"] == "brains" for c in calls)
        return {"session_id": cascade, "start": first_ts, "calls": calls,
                "has_user_prompt": has_user, "exposed": exposed,
                "exposed_mention": exposed, "subagent": subagent,
                "tf_start": _agy_transcript_start(transcript_path),
                "unknown_tools": unknown_tools,
                "tf_mcp_total": tf_total,
                "tf_reconciled": tf_reconciled, "tf_mismatch": tf_mismatch}
    finally:
        con.close()


# ---------------------------------------------------------------- drivers
HOME = os.path.expanduser("~")

def _iter_file_lines(path):
    if path.endswith(".zst"):
        proc = subprocess.Popen(["zstd", "-dc", path], stdout=subprocess.PIPE,
                                stderr=subprocess.DEVNULL)
        try:
            for raw in proc.stdout:
                yield raw.decode("utf-8", "replace")
        finally:
            proc.wait()
    else:
        with open(path, "r", encoding="utf-8", errors="replace") as f:
            yield from f

def _session_row(harness, path, parsed, decode_status, start_src, extra=None):
    calls = parsed.get("calls", []) if parsed else []
    flags = compute_flags(calls) if parsed else compute_flags([])
    row = {"harness": harness, "path": path,
           "session_id": parsed.get("session_id") if parsed else None,
           "start": parsed.get("start") if parsed else None,
           "start_src": start_src, "decode_status": decode_status,
           "has_user_prompt": parsed.get("has_user_prompt", False) if parsed else False,
           "exposed": parsed.get("exposed", False) if parsed else False,
           "exposed_mention": parsed.get("exposed_mention", False) if parsed else False,
           "subagent": parsed.get("subagent", False) if parsed else False}
    strata = (parsed.get("strata") if parsed else None) or classify_prompt_strata("")
    for k in ("strata_computed", "review_prompted", "think_prescribed",
              "write_restricted", "write_authorized", "file_write_restricted"):
        row[k] = strata.get(k)
    row.update(flags)
    for k in ("unknown_tools", "tf_mcp_total", "tf_reconciled", "tf_mismatch"):
        if parsed and k in parsed:
            row[k] = parsed[k]
    # v1 eligibility denominator kept: discovery counted toward the >=1
    # non-brains call bar in v1.0, so v1.1 uses work+discovery (n_work_v1)
    row["eligible"] = bool(parsed and decode_status.startswith("decoded")
                            and row["has_user_prompt"]
                            and row.get("n_work_v1_calls", row["n_work_calls"]) >= 1)
    if extra:
        row.update(extra)
    return row

def scan_claude(start, end, limit=0):
    rows, toolnames = [], Counter()
    base = os.path.join(HOME, ".claude", "projects")
    files = []
    for dp, _ds, fs in os.walk(base):
        for f in fs:
            if f.endswith(".jsonl"):
                p = os.path.join(dp, f)
                try:
                    if os.path.getmtime(p) < start.timestamp():
                        continue
                except OSError:
                    continue
                files.append(p)
    files.sort()
    if limit:
        files = files[:limit]
    for p in files:
        try:
            parsed = parse_claude(_iter_file_lines(p))
            status = "decoded" if parsed["calls"] or parsed["has_user_prompt"] else "unknown"
        except Exception as e:
            parsed, status = None, f"unknown:{type(e).__name__}"
        start_src = "stream"
        if parsed and parsed.get("start") is None:
            parsed["start"] = datetime.fromtimestamp(os.path.getmtime(p), tz=timezone.utc)
            start_src = "mtime"
        if "/subagents/" in p and parsed:
            parsed["subagent"] = True
        if parsed:
            for c in parsed["calls"]:
                toolnames[c["name"]] += 1
        rows.append(_session_row("claude", p, parsed, status, start_src))
    return rows, toolnames

_CODEX_FN_RE = re.compile(r"rollout-(\d{4}-\d{2}-\d{2})T(\d{2})-(\d{2})-(\d{2})-([0-9a-f\-]+)\.jsonl")

def scan_codex(start, end, limit=0):
    rows, toolnames = [], Counter()
    seen, dupes = set(), 0
    cand = []
    for base in (os.path.join(HOME, ".codex", "sessions"),
                 os.path.join(HOME, ".codex", "archived_sessions")):
        for dp, _ds, fs in os.walk(base):
            for f in fs:
                if not (f.endswith(".jsonl") or f.endswith(".jsonl.zst")):
                    continue
                m = _CODEX_FN_RE.search(f)
                fts = None
                if m:
                    fts = _parse_ts(f"{m.group(1)}T{m.group(2)}:{m.group(3)}:{m.group(4)}Z")
                    if fts and not (start <= fts < end):
                        continue
                cand.append((os.path.join(dp, f), fts))
    cand.sort()
    if limit:
        cand = cand[:limit]
    for p, fts in cand:
        try:
            parsed = parse_codex(_iter_file_lines(p))
            status = "decoded" if parsed["calls"] or parsed["has_user_prompt"] else "unknown"
        except Exception as e:
            parsed, status = None, f"unknown:{type(e).__name__}"
        sid = parsed.get("session_id") if parsed else None
        if sid and sid in seen:
            dupes += 1
            continue
        if sid:
            seen.add(sid)
        start_src = "stream"
        if parsed and parsed.get("start") is None:
            parsed["start"] = fts or datetime.fromtimestamp(os.path.getmtime(p), tz=timezone.utc)
            start_src = "filename" if fts else "mtime"
        if parsed:
            for c in parsed["calls"]:
                toolnames[c["name"]] += 1
        rows.append(_session_row("codex", p, parsed, status, start_src))
    return rows, toolnames, dupes

def scan_muse(start, end, limit=0):
    rows, toolnames = [], Counter()
    base = os.path.join(HOME, ".local", "share", "muse", "sessions", "2026")
    files = []
    for dp, _ds, fs in os.walk(base):
        for f in fs:
            if f == "session.jsonl":
                files.append(os.path.join(dp, f))
    files.sort()
    if limit:
        files = files[:limit]
    for p in files:
        try:
            parsed = parse_muse(_iter_file_lines(p))
            status = "decoded" if parsed["calls"] or parsed["has_user_prompt"] else "unknown"
        except Exception as e:
            parsed, status = None, f"unknown:{type(e).__name__}"
        start_src = "stream"
        if parsed and parsed.get("start") is None:
            parsed["start"] = datetime.fromtimestamp(os.path.getmtime(p), tz=timezone.utc)
            start_src = "mtime"
        if parsed and "/subagent/" in p:
            parsed["subagent"] = True
        if parsed:
            for c in parsed["calls"]:
                toolnames[c["name"]] += 1
        rows.append(_session_row("muse", p, parsed, status, start_src))
    return rows, toolnames

def _agy_history():
    hist = {}
    p = os.path.join(HOME, ".gemini", "antigravity-cli", "history.jsonl")
    try:
        with open(p, encoding="utf-8", errors="replace") as f:
            for line in f:
                try:
                    o = json.loads(line)
                except Exception:
                    continue
                cid = o.get("conversationId")
                ts = o.get("timestamp")
                if cid and isinstance(ts, (int, float)):
                    dt = datetime.fromtimestamp(ts / 1000.0, tz=timezone.utc)
                    cur = hist.get(cid)
                    hist[cid] = dt if cur is None or dt < cur else cur
    except OSError:
        pass
    return hist

def scan_agy(start, end, limit=0):
    rows, toolnames = [], Counter()
    hist = _agy_history()
    base = os.path.join(HOME, ".gemini", "antigravity-cli", "conversations")
    by_uuid = {}
    for f in sorted(os.listdir(base)):
        if f.endswith(".db"):
            by_uuid.setdefault(f[:-3], []).append(os.path.join(base, f))
        elif f.endswith(".pb"):
            by_uuid.setdefault(f[:-3], []).append(os.path.join(base, f))
    dupes = 0
    items = sorted(by_uuid.items())
    if limit:
        items = items[:limit]
    for uuid, paths in items:
        db = next((x for x in paths if x.endswith(".db")), None)
        if len(paths) > 1:
            dupes += len(paths) - 1
        chosen = db or paths[0]
        hts = hist.get(uuid)
        try:
            mtime = datetime.fromtimestamp(os.path.getmtime(chosen), tz=timezone.utc)
        except OSError:
            mtime = None
        # cheap window pre-filter: skip only if both signals end before window
        if hts is not None and hts >= end:
            parsed, status = None, "out_of_window"
            row = _session_row("agy", chosen, None, status, "history")
            row["start"] = hts
            rows.append(row)
            continue
        if db is None:
            row = _session_row("agy", chosen, None, "unknown:pb_opaque",
                               "history" if hts else "mtime")
            row["start"] = hts or mtime
            row["session_id"] = uuid
            if hts:
                row["has_user_prompt"] = True
            rows.append(row)
            continue
        tf_path = os.path.join(HOME, ".gemini", "antigravity-cli", "brain",
                               uuid, ".system_generated", "logs",
                               "transcript_full.jsonl")
        try:
            parsed = parse_agy_db(db, tf_path if os.path.exists(tf_path) else None)
            status = "decoded_heuristic" if parsed["calls"] or parsed["has_user_prompt"] else "unknown"
        except Exception as e:
            parsed, status = None, f"unknown:{type(e).__name__}"
        start_src = "stream"
        if parsed is not None:
            if parsed.get("tf_start") is not None:
                # v1.2: stable structured start wins over drift-prone signals
                parsed["start"] = parsed["tf_start"]
                start_src = "transcript_full"
                if hts is not None:
                    parsed["has_user_prompt"] = True
            elif hts is not None:
                parsed["has_user_prompt"] = True
                if parsed.get("start") is None or hts < parsed["start"]:
                    parsed["start"] = hts
                    start_src = "history"
            if parsed.get("start") is None:
                parsed["start"] = mtime
                start_src = "mtime"
            if not parsed.get("session_id"):
                parsed["session_id"] = uuid
            for c in parsed["calls"]:
                toolnames[c["name"]] += 1
        row = _session_row("agy", chosen, parsed, status, start_src)
        if parsed is None:
            row["start"] = hts or mtime
            row["session_id"] = uuid
        rows.append(row)
    return rows, toolnames, dupes

# ---------------------------------------------------------------- summary
def _rate(n, d):
    return None if d == 0 else round(n / d, 4)

def prospective_select(rows, harness, start, end, limit=50):
    """First `limit` eligible decoded ROOT sessions in window, ordered by
    start (deterministic tie-break: session_id, then path)."""
    cand = [r for r in rows if r["harness"] == harness
            and not r.get("subagent") and r.get("eligible")
            and r.get("start") is not None and start <= r["start"] < end]
    cand.sort(key=lambda r: (r["start"], str(r.get("session_id") or ""),
                             str(r.get("path") or "")))
    return cand[:limit]

def agy_fixed_membership(rows, roster_ids):
    """Join current decoder flags to the FROZEN v1 roster by session_id,
    regardless of the current run's window/eligibility (live-store drift
    moved 3 roster sessions across the window end between v1 and v1.1).
    Denominator is always the roster size; missing ids are named, never
    silently dropped."""
    by_id = {}
    for r in rows:
        if r["harness"] == "agy" and r.get("session_id"):
            by_id[r["session_id"]] = r
    joined = [by_id[i] for i in roster_ids if i in by_id]
    missing = [i for i in roster_ids if i not in by_id]
    d = len(roster_ids)
    out = {"denominator": d, "joined": len(joined),
           "missing_session_ids": missing}
    for k in ("Z", "T", "T_strict_batch", "T_discovery_adjusted", "L",
              "L_attempt", "L_success_unknown", "think_anywhere"):
        n = sum(bool(r.get(k)) for r in joined)
        out[k] = n
        out[k + "_rate_over_roster"] = _rate(n, d)
        out[k + "_rate_over_joined"] = _rate(n, len(joined))
    out["joined_eligible_now"] = sum(bool(r.get("eligible")) for r in joined)
    out["joined_subagent_now"] = sum(bool(r.get("subagent")) for r in joined)
    return out

def _load_agy_roster(path):
    try:
        with open(path) as f:
            d = json.load(f)
        return [x["session_id"] for x in d["ids"]], d
    except Exception:
        return [], None

def summarize(rows, start, end, prospective_limit=50, agy_roster_ids=None):
    out = {}
    for harness in ("claude", "codex", "muse", "agy"):
        hr = [r for r in rows if r["harness"] == harness]
        inwin = [r for r in hr if r["start"] is not None and start <= r["start"] < end]
        def block(subset, label):
            elig = [r for r in subset if r["eligible"]]
            d = len(elig)
            exposed_elig = [r for r in elig if r["exposed"]]
            de = len(exposed_elig)
            vc = Counter()
            for r in elig:
                for k, v in r["verb_counts"].items():
                    if k:
                        vc[k] += v
            return {
                "stratum": label,
                "eligible_decoded": d,
                "Z": sum(r["Z"] for r in elig), "Z_rate": _rate(sum(r["Z"] for r in elig), d),
                "T": sum(r["T"] for r in elig), "T_rate": _rate(sum(r["T"] for r in elig), d),
                "T_strict_batch": sum(r["T_strict_batch"] for r in elig),
                "T_strict_batch_rate": _rate(sum(r["T_strict_batch"] for r in elig), d),
                "T_discovery_adjusted": sum(r.get("T_discovery_adjusted", False) for r in elig),
                "T_discovery_adjusted_rate": _rate(sum(r.get("T_discovery_adjusted", False) for r in elig), d),
                "T_discovery_adjusted_strict_batch": sum(r.get("T_discovery_adjusted_strict_batch", False) for r in elig),
                "T_discovery_adjusted_strict_batch_rate": _rate(sum(r.get("T_discovery_adjusted_strict_batch", False) for r in elig), d),
                "discovery_sessions": sum(1 for r in elig if r.get("n_discovery_calls", 0) > 0),
                "unknown_call_sessions": sum(1 for r in elig if r.get("n_unknown_calls", 0) > 0),
                "unknown_calls": sum(r.get("n_unknown_calls", 0) for r in elig),
                "T_success": sum(r["T_success"] for r in elig),
                "T_success_rate": _rate(sum(r["T_success"] for r in elig), d),
                "L": sum(r["L"] for r in elig), "L_rate": _rate(sum(r["L"] for r in elig), d),
                "L_attempt": sum(r["L_attempt"] for r in elig),
                "L_attempt_rate": _rate(sum(r["L_attempt"] for r in elig), d),
                "L_success_unknown": sum(r["L_success_unknown"] for r in elig),
                "think_anywhere": sum(r["think_anywhere"] for r in elig),
                "think_anywhere_rate": _rate(sum(r["think_anywhere"] for r in elig), d),
                "any_brains_rate": _rate(sum(r["any_brains"] for r in elig), d),
                "exposed_eligible": de,
                "Z_exposed": sum(r["Z"] for r in exposed_elig),
                "Z_rate_exposed": _rate(sum(r["Z"] for r in exposed_elig), de),
                "verb_totals_eligible": dict(vc.most_common()),
            }
        decoded = [r for r in inwin if r["decode_status"].startswith("decoded")]
        out[harness] = {
            "files_seen_in_window": len(inwin),
            "decoded": len(decoded),
            "decoded_exact": sum(r["decode_status"] == "decoded" for r in inwin),
            "decoded_heuristic": sum(r["decode_status"] == "decoded_heuristic" for r in inwin),
            "unknown": sum(r["decode_status"].startswith("unknown") for r in inwin),
            "unknown_reasons": dict(Counter(r["decode_status"] for r in inwin
                                            if r["decode_status"].startswith("unknown"))),
            "ineligible_decoded": sum(1 for r in decoded if not r["eligible"]),
            "start_src_counts": dict(Counter(r["start_src"] for r in inwin)),
            "primary_root": block([r for r in inwin if not r["subagent"]], "root"),
            "secondary_all": block(inwin, "all"),
            "subagent_only": block([r for r in inwin if r["subagent"]], "subagent"),
            "subagent_eligible": sum(r["eligible"] for r in inwin if r["subagent"]),
            "agy_transcript_reconciliation": {
                "tf_mcp_total": sum(r.get("tf_mcp_total", 0) for r in inwin),
                "tf_reconciled": sum(r.get("tf_reconciled", 0) for r in inwin),
                "tf_mismatch": sum(r.get("tf_mismatch", 0) for r in inwin),
            },
        }
        if harness in ("claude", "codex"):
            roots = [r for r in inwin if not r["subagent"]]
            def sfilter(key, val):
                return [r for r in roots if r.get("strata_computed")
                        and r.get(key) is val]
            out[harness]["prompt_strata_root"] = {
                "computed": sum(1 for r in roots if r.get("strata_computed")),
                "review_prompted": block(sfilter("review_prompted", True), "review_prompted"),
                "not_review_prompted": block(sfilter("review_prompted", False), "not_review_prompted"),
                "write_restricted": block(sfilter("write_restricted", True), "write_restricted"),
                "write_authorized": block(sfilter("write_authorized", True), "write_authorized"),
                "write_no_directive": block(
                    [r for r in roots if r.get("strata_computed")
                     and not r.get("write_restricted")
                     and not r.get("write_authorized")],
                    "write_no_directive"),
                "think_prescribed": block(sfilter("think_prescribed", True), "think_prescribed"),
                "cross": {
                    "review_and_restricted": block(
                        [r for r in roots if r.get("strata_computed")
                         and r.get("review_prompted") and r.get("write_restricted")],
                        "review_and_restricted"),
                    "review_and_authorized": block(
                        [r for r in roots if r.get("strata_computed")
                         and r.get("review_prompted") and r.get("write_authorized")],
                        "review_and_authorized"),
                    "not_review_and_restricted": block(
                        [r for r in roots if r.get("strata_computed")
                         and not r.get("review_prompted") and r.get("write_restricted")],
                        "not_review_and_restricted"),
                    "not_review_and_authorized": block(
                        [r for r in roots if r.get("strata_computed")
                         and not r.get("review_prompted") and r.get("write_authorized")],
                        "not_review_and_authorized"),
                    "not_review_and_no_directive": block(
                        [r for r in roots if r.get("strata_computed")
                         and not r.get("review_prompted")
                         and not r.get("write_restricted")
                         and not r.get("write_authorized")],
                        "not_review_and_no_directive"),
                },
            }
        if harness == "agy" and agy_roster_ids:
            out[harness]["fixed_membership_v1"] = agy_fixed_membership(
                rows, agy_roster_ids)
        if harness == "muse":
            sel = prospective_select(rows, harness, start, end,
                                     limit=prospective_limit)
            out[harness]["prospective_first50"] = {
                "limit": prospective_limit,
                "selected_session_ids": [r.get("session_id") for r in sel],
                "selected_paths": [r.get("path") for r in sel],
                "block": block(sel, "prospective_first50"),
            }
        pr = out[harness]["primary_root"]
        elig_root = [r for r in inwin if not r["subagent"] and r["eligible"]]
        exp_share = _rate(sum(r["exposed"] for r in elig_root), len(elig_root))
        out[harness]["adequacy"] = {
            "eligible_root_n": len(elig_root),
            "exposure_provable_share": exp_share,
            "adequate": bool(len(elig_root) >= 30 and (exp_share or 0) >= 0.5),
        }
    return out

def empty_brain_audit():
    res = {"brains": [], "catalog_last_full_scan": None, "error": None}
    cat = os.path.join(HOME, ".braind", "catalog.sqlite")
    try:
        con = sqlite3.connect(f"file:{cat}?mode=ro", uri=True)
        try:
            row = con.execute("SELECT value FROM meta WHERE key='last_full_scan'").fetchone()
            res["catalog_last_full_scan"] = row[0] if row else None
            cols = [c[1] for c in con.execute("PRAGMA table_info(brains)")]
            sel = ", ".join(cols)
            for r in con.execute(f"SELECT {sel} FROM brains ORDER BY name"):
                res["brains"].append(dict(zip(cols, r)))
        finally:
            con.close()
    except Exception as e:
        res["error"] = f"{type(e).__name__}: {e}"
    base = os.path.join(HOME, ".braind", "brains")
    on_disk = []
    for dp, ds, fs in os.walk(base):
        if "state.sqlite" in fs:
            rel = os.path.relpath(dp, base)
            sp = os.path.join(dp, "state.sqlite")
            birth = None
            try:
                out = subprocess.run(["stat", "-c", "%w", sp], capture_output=True,
                                     text=True, timeout=10).stdout.strip()
                birth = out if out and out != "-" else None
            except Exception:
                pass
            on_disk.append({"name": rel, "state_sqlite_birth": birth,
                            "state_sqlite_mtime": datetime.fromtimestamp(
                                os.path.getmtime(sp), tz=timezone.utc).isoformat()})
            ds[:] = [d for d in ds if d != "knowledge.lance"]
    res["on_disk"] = sorted(on_disk, key=lambda x: x["name"])
    res["summary"] = {
        "catalog_brains": len(res["brains"]),
        "on_disk_stores": len(on_disk),
        "record_count_0_at_scan": [b["name"] for b in res["brains"]
                                   if (b.get("record_count") or 0) == 0],
        "record_count_1_at_scan": [b["name"] for b in res["brains"]
                                   if (b.get("record_count") or 0) == 1],
        "record_count_le1_at_scan": sum(1 for b in res["brains"]
                                        if (b.get("record_count") or 0) <= 1),
    }
    return res

def main(argv=None):
    ap = argparse.ArgumentParser()
    ap.add_argument("--start", required=True)
    ap.add_argument("--end", required=True)
    ap.add_argument("--out", required=True)
    ap.add_argument("--harness", action="append", default=[])
    ap.add_argument("--limit", type=int, default=0)
    ap.add_argument("--prospective-limit", type=int, default=50)
    ap.add_argument("--agy-fixed-roster", default=os.path.join(
        os.path.dirname(os.path.abspath(__file__)), "agy_v1_roster.json"))
    args = ap.parse_args(argv)
    start, end = _parse_ts(args.start), _parse_ts(args.end)
    want = set(args.harness) or {"claude", "codex", "muse", "agy"}
    rows, tools, dupes = [], {}, {}
    if "claude" in want:
        r, t = scan_claude(start, end, args.limit); rows += r; tools["claude"] = t
        print(f"claude: {len(r)} files", file=sys.stderr, flush=True)
    if "codex" in want:
        r, t, d = scan_codex(start, end, args.limit); rows += r; tools["codex"] = t; dupes["codex"] = d
        print(f"codex: {len(r)} sessions, {d} dupes skipped", file=sys.stderr, flush=True)
    if "muse" in want:
        r, t = scan_muse(start, end, args.limit); rows += r; tools["muse"] = t
        print(f"muse: {len(r)} sessions", file=sys.stderr, flush=True)
    if "agy" in want:
        r, t, d = scan_agy(start, end, args.limit); rows += r; tools["agy"] = t; dupes["agy"] = d
        print(f"agy: {len(r)} conversations, {d} dupes skipped", file=sys.stderr, flush=True)
    roster_ids, roster_meta = _load_agy_roster(args.agy_fixed_roster)
    summary = summarize(rows, start, end,
                        prospective_limit=args.prospective_limit,
                        agy_roster_ids=roster_ids)
    probe_bytes = open(os.path.abspath(__file__), "rb").read()
    out = {
        "method_version": METHOD_VERSION,
        "supersedes": {"method_version": "1.1",
                       "probe_sha256": V11_PROBE_SHA256,
                       "probe_path": "/tmp/firing-baseline-v11/probe.py",
                       "prior_v1_sha256": V1_PROBE_SHA256,
                       "review": "codex-20261127-030519-a22a"},
        "agy_fixed_roster": {"path": os.path.abspath(args.agy_fixed_roster),
                             "n": len(roster_ids),
                             "source": (roster_meta or {}).get("source")},
        "generated_at": datetime.now(timezone.utc).isoformat(),
        "window_start": start.isoformat(), "window_end": end.isoformat(),
        "probe_path": os.path.abspath(__file__),
        "probe_sha256": hashlib.sha256(probe_bytes).hexdigest(),
        "dupes_skipped": dupes,
        "harnesses": summary,
        "top_tool_names": {k: dict(v.most_common(25)) for k, v in tools.items()},
        "empty_brain_audit": empty_brain_audit(),
    }
    os.makedirs(args.out, mode=0o700, exist_ok=True)
    try:
        os.chmod(args.out, 0o700)
    except OSError:
        pass
    with open(os.path.join(args.out, "counts.json"), "w") as f:
        json.dump(out, f, indent=1, default=str)
    muse_sel_keys = {(r.get("session_id"), r.get("path")) for r in
                     prospective_select(rows, "muse", start, end,
                                        limit=args.prospective_limit)}
    for r in rows:
        r["in_prospective_first50"] = (r["harness"] == "muse"
            and (r.get("session_id"), r.get("path")) in muse_sel_keys)
    fields = ["harness", "session_id", "path", "start", "start_src", "decode_status",
              "subagent", "has_user_prompt", "exposed", "exposed_mention", "eligible",
              "strata_computed", "review_prompted", "think_prescribed",
              "write_restricted", "write_authorized", "file_write_restricted",
              "in_prospective_first50",
              "n_calls", "n_brains_calls", "n_work_calls", "n_work_v1_calls",
              "n_discovery_calls", "n_unknown_calls",
              "Z", "T", "T_strict_batch", "T_success",
              "T_discovery_adjusted", "T_discovery_adjusted_strict_batch",
              "T_discovery_adjusted_success",
              "think_anywhere", "L", "L_attempt", "L_success_unknown",
              "tf_reconciled", "tf_mismatch"]
    with open(os.path.join(args.out, "sessions.csv"), "w", newline="") as f:
        w = csv.DictWriter(f, fieldnames=fields, extrasaction="ignore")
        w.writeheader()
        for r in sorted(rows, key=lambda x: (x["harness"], str(x["start"]))):
            rr = dict(r)
            rr["start"] = r["start"].isoformat() if r["start"] else ""
            w.writerow(rr)
    print(json.dumps({k: v["primary_root"] for k, v in summary.items()}, indent=1, default=str))
    return 0

if __name__ == "__main__":
    raise SystemExit(main())
