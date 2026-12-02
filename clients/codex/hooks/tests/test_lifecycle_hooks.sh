#!/usr/bin/env bash
# Behavioral tests for the braind Codex SessionStart hook (hooks plan
# item 27 / C4). Pure stdin/stdout contract tests against codex-cli
# 0.171.0 shapes PROVEN by the C1 fired probe (item 20, fact
# plan/braind-hooks:01M8E3WFMP36GXK3XGW9PQEBAC):
#  - SessionStart payload: {session_id, transcript_path, cwd,
#    hook_event_name:"SessionStart", model, permission_mode, source}
#    (C1 hook-log; source=startup x18 and source=compact x3 fired
#    headless; source=resume is docs-only so far).
#  - Emitting {"hookSpecificOutput":{"hookEventName":"SessionStart",
#    "additionalContext":...}} is delivered to the model as a developer
#    response_item with content_item_kinds ["hooks.additional_context"]
#    (C1 rollouts 01a21c34-3bd9/49c2/59b2, salience 3/3 hook-only
#    codewords). NOTE: that IS the muse JSON shape — C1's fired output
#    (hook.py + rollouts) proves the shape transfers, whatever the
#    pre-C1 item text assumed.
#  - Codex MCP identifiers for server `brains` are verbatim
#    mcp__brains__<verb> (NOT the muse spelling mcp__brains.<verb>).
#  - HOOK TRUST: non-managed hooks are silently SKIPPED until the user
#    reviews trust hashes via /hooks. Shipped text must state this and
#    must never instruct --dangerously-bypass-hook-trust for live use.
#  - Token budget: no native tokenizer here, so counts use the pinned
#    proxy ceil(chars/4) (muse tests' documented rule); seam S1 caps
#    the pointer at <300 tokens.
#  - Bus seam (plan/braind-next item 47 / P4): the emitted context
#    appends SEAM_POINTER_TEXT copied VERBATIM from
#    crates/braind/src/bus.rs (P1, item 44) — extracted from bus.rs
#    below, never restated here — and names the codex bus tool
#    mcp__brains__bus. The script stays daemon-free (static text
#    only), and hooks.json still wires SessionStart ONLY: Codex S2
#    is the envelope-only floor (no Stop presentation ships).
set -uo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
SCRIPTS="$HERE/../scripts"
SS="$SCRIPTS/braind-session-start.sh"
HOOKS_JSON="$HERE/../hooks.json"
PASS=0; FAIL=0
ok(){ printf '  ok  %s\n' "$*"; PASS=$((PASS+1)); }
fail(){ printf ' FAIL %s\n' "$*" >&2; FAIL=$((FAIL+1)); }
check(){ if [[ $2 -eq 0 ]]; then ok "$1"; else fail "$1"; fi; }
run_hook(){ # payload -> OUT, EC
  OUT=$(printf '%s' "$1" | bash "$SS" 2>/dev/null); EC=$?
}
run_hook_raw(){ # payload -> OUT, EC, BYTES (raw stdout byte count via file, not $())
  RAWFILE="$TMPH/out.raw"
  printf '%s' "$1" | bash "$SS" >"$RAWFILE" 2>/dev/null; EC=$?
  BYTES=$(wc -c <"$RAWFILE" | tr -d '[:space:]')
  OUT=$(cat "$RAWFILE" 2>/dev/null)
}
ctx_of(){ printf '%s' "$1" | jq -r '.hookSpecificOutput.additionalContext // empty' 2>/dev/null; }
ptokens(){ python3 -c 'import sys,math; s=sys.stdin.read(); print(math.ceil(len(s)/4))'; }
n_ctx(){ # count additionalContext keys in the single emitted object
  printf '%s' "$1" | python3 -c 'import json,sys
try: d=json.loads(sys.stdin.read())
except Exception: print(-1); raise SystemExit
def walk(o):
    return (1 if isinstance(o,dict) and "additionalContext" in o else 0) + sum(walk(v) for v in (o.values() if isinstance(o,dict) else o if isinstance(o,list) else []))
print(walk(d))' 2>/dev/null
}
PAYLOAD(){ # source -> a C1-shaped SessionStart payload
  printf '{"session_id":"s-test","transcript_path":"/tmp/rollout.jsonl","cwd":"/tmp/work","hook_event_name":"SessionStart","model":"gpt-6.2-sol","permission_mode":"bypassPermissions","source":"%s"}' "$1"
}
TMPH=$(mktemp -d); trap 'rm -rf "$TMPH"' EXIT

bash -n "$SS" 2>/dev/null; check "bash -n braind-session-start.sh" $?
[[ -x "$SS" ]]; check "braind-session-start.sh is executable" $?

# --- P1 seam pointer, extracted from its one daemon-owned source
#     (crates/braind/src/bus.rs SEAM_POINTER_TEXT). Extraction must
#     succeed and be non-trivial, or the verbatim checks below would
#     pass vacuously.
BUS_RS="$HERE/../../../../crates/braind/src/bus.rs"
SEAM=$(python3 - "$BUS_RS" <<'PY'
import re, sys
try:
    src = open(sys.argv[1]).read()
except Exception:
    print(""); raise SystemExit
m = re.search(r'pub const SEAM_POINTER_TEXT: &str = "(.*?)";', src, re.S)
print(m.group(1) if m else "", end="")
PY
)
[[ ${#SEAM} -gt 200 && "$SEAM" == *'queued durably'* ]]; check "SEAM_POINTER_TEXT extracted from bus.rs (${#SEAM} chars)" $?

# --- Valid payloads, each source: exactly one additionalContext, <300tok
CTX_BY_SOURCE=""
for SRC in startup resume compact; do
  run_hook "$(PAYLOAD "$SRC")"
  check "session-start($SRC) exits 0" $EC
  [[ $(n_ctx "$OUT") -eq 1 ]]; check "session-start($SRC) exactly one additionalContext" $?
  [[ $(printf '%s' "$OUT" | jq -r '.hookSpecificOutput.hookEventName // empty' 2>/dev/null) == "SessionStart" ]]; check "session-start($SRC) hookEventName" $?
  CTX=$(ctx_of "$OUT")
  TOK=$(printf '%s' "$CTX" | ptokens)
  [[ $TOK -gt 0 && $TOK -lt 300 ]]; check "session-start($SRC) pointer <300 proxy tokens ($TOK)" $?
  # C1 codex identifiers + registered server name, in codex spelling only
  [[ "$CTX" == *'`brains`'* && "$CTX" == *'mcp__brains__think'* && "$CTX" == *'mcp__brains__learn'* ]]; check "session-start($SRC) names brains server + codex mcp__brains__think/__learn" $?
  [[ "$CTX" != *'mcp__brains.'* ]]; check "session-start($SRC) no muse-spelling mcp__brains.<verb>" $?
  # Explicit subordination: no-tools / read-only / exact-output switch it off
  [[ "$CTX" == *'subordinate'* && "$CTX" == *'forbids tools'* && "$CTX" == *'read-only'* && "$CTX" == *'structured'* && "$CTX" == *'ignore this pointer'* ]]; check "session-start($SRC) pointer subordinate to user instructions" $?
  [[ "$CTX" != *'bypass-hook-trust'* ]]; check "session-start($SRC) pointer never mentions hook-trust bypass" $?
  # Item 47 (P4): P1 seam text verbatim in the emitted context, and
  # the codex-spelled bus tool that makes its pull ops actionable.
  [[ -n "$SEAM" && "$CTX" == *"$SEAM"* ]]; check "session-start($SRC) contains SEAM_POINTER_TEXT verbatim from bus.rs" $?
  [[ "$CTX" == *'mcp__brains__bus'* ]]; check "session-start($SRC) names mcp__brains__bus" $?
  CTX_BY_SOURCE="$CTX_BY_SOURCE
$SRC=$CTX"
done

# --- startup and resume behave identically; compact (S3, C1-proven
#     firing) gets distinct re-injection text that names compaction
get_ctx(){ printf '%s\n' "$CTX_BY_SOURCE" | sed -n "s/^$1=//p"; }
[[ "$(get_ctx startup)" == "$(get_ctx resume)" && -n "$(get_ctx startup)" ]]; check "startup and resume pointers identical" $?
[[ "$(get_ctx compact)" != "$(get_ctx startup)" && "$(get_ctx compact)" == *'compact'* ]]; check "compact pointer distinct, names compaction (S3, C1-fired)" $?
[[ "$(get_ctx startup)" == *"in a brain's scope"* ]]; check "startup pointer has brain-scope condition" $?
[[ "$(get_ctx compact)" == *"in a brain's scope"* ]]; check "compact pointer has same brain-scope condition as startup" $?

# --- Missing / unknown source still gets the generic pointer (harmless)
run_hook '{"hook_event_name":"SessionStart","cwd":"/tmp","session_id":"s1"}'
[[ $(n_ctx "$OUT") -eq 1 && $EC -eq 0 ]]; check "session-start(no source) generic pointer" $?
run_hook "$(PAYLOAD "some-future-source")"
[[ $(n_ctx "$OUT") -eq 1 && $EC -eq 0 ]]; check "session-start(unknown source) generic pointer" $?

# --- Fail-open: malformed / empty / wrong-shape stdin => exit 0, NO output
for BAD in '' 'not json at all' 'null' '[]' '"SessionStart"' '{}' \
           '{"hook_event_name":"Stop","source":"startup"}' \
           '{"hook_event_name":"sessionstart","source":"startup"}' \
           '{"hook_event_name":"SessionStart","source":"startup"} {"hook_event_name":"SessionStart","source":"startup"}' \
           '{"hook_event_name":"SessionStart","source":"startup"} trailing-garbage' \
           '{"hook_event_name":"SessionStart","source":"startup"'; do
  run_hook "$BAD"
  [[ -z "$OUT" && $EC -eq 0 ]]; check "session-start malformed silent stdout+exit0: ${BAD:0:40}" $?
done

# --- Review codex-20261127-102807-44bf (item 27): malformed source TYPES
#     must emit 0 raw bytes exit 0. Present source must be a string;
#     classification is exact (done in jq, fixed label to bash).
for SRCJSON in 'false' 'null' '7' '[]' '{}'; do
  run_hook_raw "{\"hook_event_name\":\"SessionStart\",\"source\":$SRCJSON}"
  [[ "$BYTES" -eq 0 && $EC -eq 0 ]]; check "session-start malformed source type $SRCJSON raw 0 bytes exit0 (got $BYTES)" $?
done
# Also prove raw helper can detect bytes on a valid emit (non-vacuous).
run_hook_raw "$(PAYLOAD startup)"
[[ "$BYTES" -gt 0 && $EC -eq 0 && $(n_ctx "$OUT") -eq 1 ]]; check "session-start(startup) raw >0 bytes (got $BYTES)" $?
# String with newline around compact cannot select compact (exact match
# only); as ordinary unknown strings they retain the generic pointer.
for NL in '{"hook_event_name":"SessionStart","source":"compact\n"}' \
          '{"hook_event_name":"SessionStart","source":"\ncompact"}' \
          '{"hook_event_name":"SessionStart","source":"compact\nstartup"}'; do
  run_hook_raw "$NL"
  CTXNL=$(ctx_of "$OUT")
  [[ $EC -eq 0 && "$BYTES" -gt 0 && "$CTXNL" == "$(get_ctx startup)" && "$CTXNL" != "$(get_ctx compact)" ]]; check "newline-around-compact source gets generic not compact: ${NL:0:55}" $?
done
# Exact literal compact still selects compact via raw path.
run_hook_raw "$(PAYLOAD compact)"
[[ $EC -eq 0 && "$(ctx_of "$OUT")" == "$(get_ctx compact)" ]]; check "exact source=compact selects compact pointer" $?
# Raw byte-count (not only $()) for ordinary malformed inputs too.
for BAD in '' 'not json at all' '{"hook_event_name":"SessionStart","source":"startup"} trailing-garbage'; do
  run_hook_raw "$BAD"
  [[ "$BYTES" -eq 0 && $EC -eq 0 ]]; check "session-start malformed raw 0 bytes exit0: ${BAD:0:40} (got $BYTES)" $?
done

# --- Daemon-free (item 47): no network/daemon invocation anywhere
#     outside comments; static pointer text only, so a down daemon
#     cannot affect session start (fail-open by construction).
if grep -v '^[[:space:]]*#' "$SS" | grep -Eq '(^|[^[:alnum:]_])(curl|wget|nc)([^[:alnum:]_]|$)|braind (connect|serve|shim)'; then
  fail "session-start script invokes network/daemon tooling"
else
  ok "session-start script daemon-free (no curl/wget/nc, no braind subcommand)"
fi

# --- jq absent (PATH-shim: everything the script needs except jq)
STUB="$TMPH/nojq"; mkdir -p "$STUB"
for tool in cat timeout; do ln -s "$(command -v "$tool")" "$STUB/$tool"; done
OUT=$(printf '%s' "$(PAYLOAD startup)" | PATH="$STUB" /bin/bash "$SS" 2>/dev/null); EC=$?
[[ -z "$OUT" && $EC -eq 0 ]]; check "session-start jq-absent silent exit 0 (PATH-shim)" $?

# --- hooks.json: ONE canonical form wiring SessionStart only (C1: hooks.json
#     XOR [hooks] TOML — both present fires twice; no Pre/PostCompact, no Stop)
WIRED=$(python3 - "$HOOKS_JSON" <<'PY'
import json,sys
try: d=json.load(open(sys.argv[1]))
except Exception as e: print("BADJSON:"+str(e)); raise SystemExit
h=d.get("hooks",{})
cmds=[x.get("command","") for g in h.get("SessionStart",[]) for x in g.get("hooks",[])]
extra=[ev for ev in h if ev!="SessionStart"]
types=[x.get("type","") for g in h.get("SessionStart",[]) for x in g.get("hooks",[])]
ok = (len(cmds)==1 and "clients/codex/hooks/scripts/braind-session-start.sh" in cmds[0]
      and not extra and types==["command"])
print("WIRED" if ok else f"MISMATCH cmds={cmds} extra={extra} types={types}")
PY
)
[[ "$WIRED" == "WIRED" ]]; check "hooks.json wires SessionStart only, one command hook ($WIRED)" $?
# S2 floor (item 47): SessionStart-only wiring IS the disposition —
# no Stop presentation for Codex; WIRED already proves no second
# event is wired (its `extra` list must be empty), so gate this on it.
[[ "$WIRED" == "WIRED" ]]; check "hooks.json: no Stop hook — Codex S2 envelope-only floor" $?

# --- Hook-trust caveat ships in snippet + script comments, and the bypass
#     flag is never recommended for live use
DESC=$(jq -r '.description // empty' "$HOOKS_JSON" 2>/dev/null)
[[ "$DESC" == *'/hooks'* && "$DESC" == *'trust'* && "$DESC" == *'SKIPPED'* ]]; check "hooks.json description states /hooks trust requirement (hooks SKIPPED until reviewed)" $?
[[ "$DESC" == *'NEVER'*'bypass'* || "$DESC" == *'never'*'bypass'* ]]; check "hooks.json description forbids bypass for live use" $?
# Review low: resume is documented/handled, not fired-proven. Only
# startup+compact fired in scratch; wording must distinguish that.
[[ "$DESC" == *'startup and compact fired in scratch'* ]]; check "hooks.json says startup and compact fired in scratch" $?
[[ "$DESC" == *'resume'*'documented'* && "$DESC" == *'resume'*'identically to startup'* ]]; check "hooks.json says resume documented and handled identically to startup" $?
[[ "$DESC" != *'fires for source=startup/resume/compact'* && "$DESC" != *'SessionStart fires for startup, resume and compact'* && "$DESC" != *'fires for startup, resume'* ]]; check "hooks.json does not present resume firing as established" $?
grep -q '/hooks' "$SS" && grep -qi 'skipped until' "$SS"; check "script comments state hooks skipped until /hooks trust review" $?
# no shipped file may present the bypass flag as an instruction to run live:
# every mention must sit on a line that forbids it
BYPASS_OK=0
while IFS= read -r line; do
  case "$line" in *NEVER*|*never*|*Do\ not*|*do\ not*) ;; *) BYPASS_OK=1;; esac
done < <(grep -h 'dangerously-bypass-hook-trust' "$SS" "$HOOKS_JSON" 2>/dev/null)
[[ $BYPASS_OK -eq 0 ]]; check "bypass flag mentioned only under a never/do-not prohibition" $?

echo "=== $PASS passed, $FAIL failed ==="
[[ $FAIL -eq 0 ]]
