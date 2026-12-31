#!/usr/bin/env bash
# smoke.sh — sanity check for the braind Codex client.
#
# Dialect is C1 (plan/braind-hooks item 20, fact 01M8E3WFMP36GXK3XGW9PQEBAC),
# proven on codex-cli 0.171.0 in scratch rollouts:
# - codex reads $CODEX_HOME/skills (+ $HOME/.agents/skills, repo .agents/skills);
# - frontmatter: description is REQUIRED (missing excludes the skill), name
#   wins over the dirname; allowed-tools / disable-model-invocation /
#   user-invocable / unknown keys are IGNORED — so stubs here carry only
#   name + description, never the Muse decorations;
# - MCP tools for server `brains` surface verbatim as mcp__brains__<verb>
#   (called tools.mcp__brains__<verb>({...}) in exec code-mode) — stubs name
#   those, never the Muse spelling mcp__brains.<verb>;
# - aliases: NO-SHIP. C1 proves no per-spelling dirs are needed (selection
#   keys are name+description) and the frontmatter user-only marker is
#   ignored; 30 extra model-visible listings would dilute selection (the
#   regression item 21 measures stage 1). The implicit-off knob
#   (agents/openai.yaml policy.allow_implicit_invocation:false) exists but
#   the "needs per-spelling dirs" half of the item-24 gate is unproven, so
#   there is no gen-aliases.sh and skills/ holds exactly the eleven.
#
# Exit nonzero on any failure.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
PASS=0 FAIL=0
SKILLS=(create-brain create-skill attach detach learn relearn forget discover scheme decide prove-rs)
# Skills over a standalone server name it and the tools of it they use.
SERVER_decide="braind-decide" LISTED_decide="decide"
SERVER_prove_rs="braind-prove-rs"
LISTED_prove_rs="status inspect_ir triage check_spec check replay freshness"

ok()  { printf '  ok  %s\n' "$*"; PASS=$((PASS + 1)); }
fail(){ printf ' FAIL %s\n' "$*" >&2; FAIL=$((FAIL + 1)); }

echo "=== braind Codex client smoke check (root: $ROOT) ==="

for script in "$ROOT"/scripts/*.sh; do
  if bash -n "$script" 2>/dev/null; then ok "bash -n $script"; else fail "bash -n $script"; fi
done

frontmatter() {
  python3 - "$@" <<'PY'
import sys
try:
    import yaml
except ImportError:
    print("PyYAML is needed to validate frontmatter (pip install pyyaml)"); sys.exit()
path, name, server, listed = sys.argv[1], sys.argv[2], sys.argv[3], sys.argv[4].split()
text = open(path).read()
if not text.startswith("---\n") or "\n---\n" not in text[4:]:
    print("no frontmatter"); sys.exit()
try:
    keys = yaml.safe_load(text[4:].split("\n---\n", 1)[0])
except yaml.YAMLError as e:
    print("frontmatter is not valid YAML: " + str(e).replace("\n", " ")); sys.exit()
if not isinstance(keys, dict):
    print("frontmatter is not a mapping"); sys.exit()
out = []
if keys.get("name") != name:
    out.append("name != " + name)
if not isinstance(keys.get("description"), str) or not keys["description"].strip():
    out.append("description missing (codex excludes the skill without it)")
extra = sorted(set(keys) - {"name", "description"})
if extra:
    out.append("codex-ignored keys present: " + ",".join(extra))
if "skills/braind" not in text:
    out.append("does not point at the skills/braind procedure")
if 'kind: "skill"' not in text:
    out.append('missing filter {kind: "skill"}')
if 'view: "record"' not in text:
    out.append('missing think {ref, view: "record"} follow')
if "mcp__brains__think" not in text:
    out.append("missing codex tool identifier mcp__brains__think")
if "mcp__brains." in text:
    out.append("contains the Muse spelling mcp__brains.<verb>")
if server and "`%s`" % server not in text:
    out.append("does not name the " + server + " server")
unlisted = [t for t in listed if "`%s`" % t not in text]
if unlisted:
    out.append(server + " tools not listed: " + ",".join(unlisted))
print(", ".join(out))
PY
}
for s in "${SKILLS[@]}"; do
  f="$ROOT/skills/$s/SKILL.md"
  if [[ ! -f "$f" ]]; then fail "missing skills/$s/SKILL.md"; continue; fi
  server="SERVER_${s//-/_}" listed="LISTED_${s//-/_}"
  missing=$(frontmatter "$f" "$s" "${!server:-}" "${!listed:-}")
  if [[ -z "$missing" ]]; then ok "skills/$s"; else fail "skills/$s: $missing"; fi
done

dirs=("$ROOT"/skills/*/)
if [[ ${#dirs[@]} -eq ${#SKILLS[@]} ]]; then
  ok "skills/: exactly the eleven (alias no-ship disposition)"
else
  fail "skills/: ${#dirs[@]} dirs, expected ${#SKILLS[@]} (alias no-ship — see header)"
fi

if [[ ! -e "$ROOT/scripts/gen-aliases.sh" ]]; then
  ok "scripts/gen-aliases.sh absent (alias no-ship)"
else
  fail "scripts/gen-aliases.sh present but aliases are no-ship per C1"
fi

if grep -q 'codex mcp add brains' "$ROOT/skills/learn/SKILL.md" 2>/dev/null; then
  ok "skills/learn cites the codex mcp add registration"
else
  fail "skills/learn does not cite 'codex mcp add brains'"
fi

if grep -Rq 'disable-model-invocation\|allowed-tools' "$ROOT/skills" 2>/dev/null; then
  fail "a stub carries a codex-ignored frontmatter key"
else
  ok "no stub carries allowed-tools/disable-model-invocation"
fi

# Rust SessionStart hook snippet + runtime smoke (item 56; item 63 installed-passed).
if python3 -c "import json,sys; json.load(open(sys.argv[1]))" "$ROOT/hooks/hooks.json" 2>/dev/null; then
  ok "hooks/hooks.json valid JSON"
else
  fail "hooks/hooks.json invalid JSON"
fi

if python3 - "$ROOT/hooks/hooks.json" <<'PY'
import json, sys
doc = json.load(open(sys.argv[1]))
entries = doc["hooks"]["SessionStart"]
assert len(entries) == 1, entries
hooks = entries[0]["hooks"]
assert len(hooks) == 1, hooks
assert hooks[0]["type"] == "command", hooks
assert hooks[0]["command"] == '"$BRAIND_BIN" hook session-start --harness codex', hooks
PY
then
  ok "hooks/hooks.json SessionStart uses Rust form"
else
  fail "hooks/hooks.json SessionStart does not use Rust form"
fi

BRAIND_BIN_CMD="${BRAIND_BIN:-$(command -v braind || true)}"
if [[ -n "$BRAIND_BIN_CMD" && -x "$BRAIND_BIN_CMD" ]]; then
  if s1_out=$(printf '{"hook_event_name":"SessionStart","source":"startup","session_id":"smoke","cwd":"/tmp"}' | "$BRAIND_BIN_CMD" hook session-start --harness codex 2>&1) \
    && python3 - "$s1_out" <<'PY'
import json, sys
doc = json.loads(sys.argv[1])
out = doc["hookSpecificOutput"]
assert out["hookEventName"] == "SessionStart", out
ctx = out["additionalContext"]
assert isinstance(ctx, str) and ctx.strip(), out
PY
  then
    ok "braind hook session-start --harness codex returns non-empty additionalContext"
  else
    fail "braind hook session-start --harness codex unexpected output: ${s1_out:-<empty>}"
  fi
else
  fail "braind binary not found (set BRAIND_BIN or put braind on PATH)"
fi

# Agent (item 26, C3). C1 verdict (item 20, fact 01M8E3WFMP36GXK3XGW9PQEBAC):
# codex HAS a custom-agent format — standalone .toml per agent at
# $CODEX_HOME/agents/ (+ repo .codex/agents/), required name, description,
# developer_instructions (name = identity, selected via spawn_agent
# agent_type). So braind-agent ships as agents/braind-agent.toml, NOT as a
# dispatch-prompt template, and there is no overlay/JSON emission need
# (unlike muse), so no scripts/braind-agent-json.sh. The
# developer_instructions carry the item-7 canonical body VERBATIM from
# docs/braind-agent-canonical.draft.md (extracted below), wrapped only in a
# codex preamble naming the mcp__brains__<verb> tool spellings and the
# codex-correct absence wording (MCP unregistered / daemon down).
agent_check() {
  python3 - "$@" <<'PY'
import sys
try:
    import tomllib
except ImportError:
    print("tomllib (Python 3.11+) is needed to parse the agent TOML"); sys.exit()
try:
    import yaml
except ImportError:
    print("PyYAML is needed to read the canonical frontmatter"); sys.exit()
agent_path, canon_path = sys.argv[1], sys.argv[2]
out = []
try:
    agent = tomllib.load(open(agent_path, "rb"))
except Exception as e:
    print("not valid TOML: " + str(e).replace("\n", " ")); sys.exit()
if agent.get("name") != "braind-agent":
    out.append("name != braind-agent")
body = agent.get("developer_instructions")
if not isinstance(body, str) or not body.strip():
    out.append("developer_instructions missing/empty"); body = ""
if not isinstance(agent.get("description"), str) or not agent["description"].strip():
    out.append("description missing (codex requires it)")
extra = sorted(set(agent) - {"name", "description", "developer_instructions"})
if extra:
    out.append("unexpected TOML keys: " + ",".join(extra))
# Canonical body verbatim: extract the fenced text, strip its frontmatter,
# and require that exact body (not a rewording, not a fork) in the TOML.
try:
    canon = open(canon_path).read().split("```markdown\n", 1)[1].split("\n```", 1)[0]
    head, canon_body = canon[4:].split("\n---\n", 1)
    meta = yaml.safe_load(head)
    if agent.get("description") != meta.get("description"):
        out.append("description != canonical item-7 description")
    if canon_body.strip() not in body:
        out.append("canonical item-7 body not verbatim in developer_instructions")
except Exception as e:
    out.append("cannot extract canonical text: " + str(e).replace("\n", " "))
flat = " ".join(body.split())
for marker in ("First act", "plan get", "never attach", "brains: [...]",
               'brains: ["personas"]', 'kind: "persona"', "Pre-exit sweep",
               "nothing-durable", "expect_status"):
    if marker not in flat:
        out.append("missing stanza marker: " + marker)
for ident in ("mcp__brains__plan", "mcp__brains__think",
              "tools.mcp__brains__"):
    if ident not in body:
        out.append("missing codex tool identifier: " + ident)
if "codex mcp add brains" not in body or "braind connect" not in body:
    out.append("missing codex-correct absence wording (codex mcp add brains ... braind connect)")
if "daemon" not in body:
    out.append("missing daemon-down absence wording")
for foreign in ("mcp__brains.", "ToolSearch", "mcp__serena."):
    if foreign in body:
        out.append("contains foreign tool spelling: " + foreign)
print(", ".join(out))
PY
}
if [[ -f "$ROOT/agents/braind-agent.toml" ]]; then
  missing=$(agent_check "$ROOT/agents/braind-agent.toml" "$ROOT/../../docs/braind-agent-canonical.draft.md")
  if [[ -z "$missing" ]]; then ok "agents/braind-agent.toml (C1 format, item-7 stanza verbatim)"; else fail "agents/braind-agent.toml: $missing"; fi
else
  fail "missing agents/braind-agent.toml (C1-proven codex agent format)"
fi

if [[ ! -e "$ROOT/agents/braind-agent.md" ]]; then
  ok "agents/braind-agent.md absent (real .toml format proven, no template fallback)"
else
  fail "agents/braind-agent.md present but C1 proved a real .toml agent format"
fi

if [[ ! -e "$ROOT/scripts/braind-agent-json.sh" ]]; then
  ok "scripts/braind-agent-json.sh absent (codex .toml needs no JSON overlay)"
else
  fail "scripts/braind-agent-json.sh present but codex needs no overlay per C1"
fi

# Item-7 draft stanzas (docs/*.draft.md): canonical markers, scratch only.
if bash "$ROOT/../stanzas/test_stanzas.sh" >/dev/null 2>&1; then
  ok "stanzas/test_stanzas.sh (item-7 draft markers)"
else
  fail "stanzas/test_stanzas.sh (item-7 draft markers)"
fi

echo
echo "=== $PASS passed, $FAIL failed ==="
[[ $FAIL -eq 0 ]]
